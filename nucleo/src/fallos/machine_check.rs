//! Machine check (#MC, vector 18): AMD con MCA y SMCA, e Intel con y sin
//! recuperación por software.
//!
//! El manejador corre en la pila IST de machine check, sin candados ni
//! memoria dinámica. Lee los bancos de error (con los MSR de SMCA, que además
//! dan `MCA_IPID` para saber qué bloque del procesador informa), y decide:
//!
//! - **Fatal** si algún banco tiene `UC` (error no corregido) con `EN`, o
//!   `PCC` (contexto del procesador dañado), o si `MCG_STATUS.RIPV` es 0 (no se
//!   puede reanudar en `rip`): se muestra la pantalla de fallo con los bancos
//!   decodificados.
//! - **Recuperable** si solo hay errores corregidos: se limpian los bancos, se
//!   cuenta y se avisa después por el registro (`informar_pendientes`, desde el
//!   temporizador del vigilante), porque aquí no se puede tomar el candado del
//!   registro.
//!
//! En Intel el #MC suele llegar a todas las CPU a la vez, casi todas sin error
//! propio. Cada una mira en su turno: si no tiene nada, vuelve. Con recuperación
//! (`errores::bancos`), un error que no tocó a nadie solo aparta su página, y uno
//! que tocó a un programa le llega como excepción 18 (la Linux la vuelve
//! `SIGBUS`), desde la IPI `VECTOR_REVISAR` que se envía al salir de aquí.
//!
//! Bits y registros según el manual de arquitectura AMD64 vol. 2 y el PPR de
//! la familia 19h (por confirmar en la máquina real, ver I-014, "Por
//! investigar"): la decodificación imprime siempre los valores crudos junto al
//! nombre, para poder comprobarla.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::texto;
use crate::avisos::{self, Excepcion};
use crate::errores::bancos::{self, Gravedad};
use crate::cpu::entradas::MarcoInterrupcion;
use crate::cpu::registros::{self, cpuid};
use crate::cpu::percpu::{MAX_CPUS, PorCpu};
use crate::cpu::{ipi, percpu};

const MSR_MCG_CAP: u32 = 0x179;
const MSR_MCG_STATUS: u32 = 0x17A;
/// Bancos que se leen como máximo.
const MAX_BANCOS: usize = 32;
/// Bancos con error que se guardan para mostrar.
const BANCOS_GUARDADOS: usize = 8;

const MCG_STATUS_RIPV: u64 = 1 << 0;
const MCG_STATUS_EIPV: u64 = 1 << 1;
const MCG_STATUS_MCIP: u64 = 1 << 2;

const ST_VAL: u64 = 1 << 63;
const ST_OVER: u64 = 1 << 62;
const ST_UC: u64 = 1 << 61;
const ST_EN: u64 = 1 << 60;
const ST_MISCV: u64 = 1 << 59;
const ST_ADDRV: u64 = 1 << 58;
const ST_PCC: u64 = 1 << 57;
const ST_ERRCOREIDVAL: u64 = 1 << 56;
const ST_TCC: u64 = 1 << 55;
const ST_SYNDV: u64 = 1 << 53;
const ST_CECC: u64 = 1 << 46;
const ST_UECC: u64 = 1 << 45;
const ST_DIFERIDO: u64 = 1 << 44;
const ST_ENVENENADO: u64 = 1 << 43;
const ST_SCRUB: u64 = 1 << 40;

const BITS_STATUS: [(u64, &str); 15] = [
    (ST_VAL, "VAL"),
    (ST_OVER, "OVER"),
    (ST_UC, "UC"),
    (ST_EN, "EN"),
    (ST_MISCV, "MISCV"),
    (ST_ADDRV, "ADDRV"),
    (ST_PCC, "PCC"),
    (ST_ERRCOREIDVAL, "ERRCOREIDVAL"),
    (ST_TCC, "TCC"),
    (ST_SYNDV, "SYNDV"),
    (ST_CECC, "CECC"),
    (ST_UECC, "UECC"),
    (ST_DIFERIDO, "DIFERIDO"),
    (ST_ENVENENADO, "ENVENENADO"),
    (ST_SCRUB, "SCRUB"),
];

/// Los mismos bits en Intel: 56 y 55 son otra cosa, y no hay más.
const BITS_STATUS_INTEL: [(u64, &str); 9] = [
    (ST_VAL, "VAL"),
    (ST_OVER, "OVER"),
    (ST_UC, "UC"),
    (ST_EN, "EN"),
    (ST_MISCV, "MISCV"),
    (ST_ADDRV, "ADDRV"),
    (ST_PCC, "PCC"),
    (ST_ERRCOREIDVAL, "S"),
    (ST_TCC, "AR"),
];

/// Un banco de error con error válido.
#[derive(Clone, Copy)]
pub(super) struct BancoMc {
    banco: u8,
    status: u64,
    addr: u64,
    misc: u64,
    ipid: u64,
    synd: u64,
}

impl BancoMc {
    const VACIO: BancoMc = BancoMc { banco: 0, status: 0, addr: 0, misc: 0, ipid: 0, synd: 0 };
}

/// Lo que dejó un machine check fatal, para la pantalla de fallo.
pub(super) struct InfoMc {
    mcg_cap: u64,
    mcg_status: u64,
    smca: bool,
    total_validos: usize,
    n: usize,
    motivo: &'static str,
    bancos: [BancoMc; BANCOS_GUARDADOS],
}

impl InfoMc {
    const VACIA: InfoMc = InfoMc {
        mcg_cap: 0,
        mcg_status: 0,
        smca: false,
        total_validos: 0,
        n: 0,
        motivo: "",
        bancos: [BancoMc::VACIO; BANCOS_GUARDADOS],
    };
}

/// Datos del último machine check fatal. Solo la CPU que tiene `TOMADO` los escribe.
pub(super) static INFO: super::SoloDuena<InfoMc> = super::SoloDuena::new(InfoMc::VACIA);

/// Una CPU a la vez lee los bancos y usa `INFO`.
static TOMADO: AtomicBool = AtomicBool::new(false);

static CORREGIDOS: AtomicU64 = AtomicU64::new(0);
static INFORMADOS: AtomicU64 = AtomicU64::new(0);
static ULTIMO_BANCO: AtomicU64 = AtomicU64::new(0);
static ULTIMO_STATUS: AtomicU64 = AtomicU64::new(0);
static ULTIMO_ADDR: AtomicU64 = AtomicU64::new(0);
static ULTIMO_IPID: AtomicU64 = AtomicU64::new(0);

/// Ninguna página.
const NINGUNA: u64 = u64::MAX;
/// Página dañada que leyó el programa que corre en cada CPU.
static LEIDA: PorCpu<AtomicU64> = PorCpu([const { AtomicU64::new(NINGUNA) }; MAX_CPUS]);
/// Páginas dañadas que nadie leyó, para el hilo «errores».
static POR_APARTAR: [AtomicU64; 8] = [const { AtomicU64::new(NINGUNA) }; 8];

/// Hay páginas que `sacar_paginas_por_apartar` daría.
pub fn hay_paginas_por_apartar() -> bool {
    POR_APARTAR.iter().any(|p| p.load(Ordering::Relaxed) != NINGUNA)
}

/// Pasa a `destino` las páginas dañadas que dejó un machine check.
pub fn sacar_paginas_por_apartar(destino: &mut alloc::vec::Vec<u64>) {
    for lugar in &POR_APARTAR {
        if lugar.load(Ordering::Relaxed) != NINGUNA && destino.try_reserve(1).is_ok() {
            destino.push(lugar.swap(NINGUNA, Ordering::AcqRel));
        }
    }
}

fn apartar_despues(pagina: u64) {
    for lugar in &POR_APARTAR {
        if lugar.compare_exchange(NINGUNA, pagina, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            return;
        }
    }
}

/// Si el programa interrumpido leyó memoria dañada, la aparta y se lo dice con
/// la excepción 18. En la pila normal del hilo, sin nada tomado.
pub fn memoria_danada(marco: &mut MarcoInterrupcion) {
    let pagina = LEIDA.actual().swap(NINGUNA, Ordering::AcqRel);
    if pagina == NINGUNA {
        return;
    }
    crate::error!("fallos: un programa leyó memoria dañada en {:#x} (rip {:#x}); se le avisa", pagina, marco.rip);
    crate::memoria::apartar_danada(pagina);
    avisos::excepcion_de_usuario(marco, Excepcion { vector: 18, codigo: 0, direccion: marco.rip, motivo_fallo: 0 });
}

/// Qué hacer con un banco de un Intel: el motivo si es fatal (vacío si no) y si
/// se limpia.
fn atender_intel(b: &BancoMc, mcg_cap: u64, mcg_status: u64, marco: &MarcoInterrupcion) -> (&'static str, bool) {
    if b.status & ST_EN == 0 {
        // No dispara #MC: lo recoge el sondeo.
        return ("", false);
    }
    let pagina = bancos::pagina_intel(b.status, b.addr, b.misc);
    match bancos::gravedad_intel(b.status, mcg_cap & bancos::CAP_SER != 0) {
        Gravedad::Fatal(motivo) => (motivo, false),
        // No dispararon esto: los recoge el sondeo, que los registra enteros.
        Gravedad::Corregido | Gravedad::SinUsar => ("", false),
        Gravedad::Seguible => {
            if let Some(pagina) = pagina {
                apartar_despues(pagina);
            }
            ("", true)
        }
        // El banco se comparte y el error es de otra CPU: es suyo.
        Gravedad::DatoPerdido if mcg_status & MCG_STATUS_EIPV == 0 => ("", false),
        Gravedad::DatoPerdido if !marco.es_usuario() => ("el núcleo leyó memoria dañada", false),
        Gravedad::DatoPerdido => match pagina {
            Some(pagina) => {
                LEIDA.actual().store(pagina, Ordering::Release);
                ("", true)
            }
            None => ("un programa leyó memoria dañada y el procesador no dice cuál", false),
        },
    }
}

/// MSR de un registro del banco `banco`. `desplazamiento`: 1 STATUS, 2 ADDR,
/// 3 MISC (MISC0 en SMCA), 5 IPID, 6 SYND (los dos últimos solo existen en SMCA).
fn msr_banco(banco: usize, desplazamiento: u32, smca: bool) -> u32 {
    let banco = banco as u32;
    if smca { 0xC000_2000 + 0x10 * banco + desplazamiento } else { 0x400 + 4 * banco + desplazamiento }
}

/// La CPU tiene SMCA (CPUID 0x80000007 EBX bit 3).
fn tiene_smca() -> bool {
    let maximo = cpuid(0x8000_0000, 0).eax;
    maximo >= 0x8000_0007 && cpuid(0x8000_0007, 0).ebx & (1 << 3) != 0
}

/// Manejador del vector 18. Si el error es fatal no vuelve.
pub fn machine_check(marco: &mut MarcoInterrupcion) {
    while TOMADO.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        if ipi::parada_solicitada() {
            ipi::detener_esta_cpu();
        }
        registros::pausa();
    }

    let mcg_cap = registros::leer_msr(MSR_MCG_CAP);
    let mcg_status = registros::leer_msr(MSR_MCG_STATUS);
    let smca = tiene_smca();
    let intel = crate::cpu::caracteristicas().es_intel();
    let cantidad = ((mcg_cap & 0xFF) as usize).min(MAX_BANCOS);

    let mut guardados = [BancoMc::VACIO; BANCOS_GUARDADOS];
    let mut total_validos = 0usize;
    let mut motivo: &'static str = "";
    for banco in 0..cantidad {
        let status = registros::leer_msr(msr_banco(banco, 1, smca));
        if status & ST_VAL == 0 {
            continue;
        }
        let addr = if status & ST_ADDRV != 0 { registros::leer_msr(msr_banco(banco, 2, smca)) } else { 0 };
        let misc = if status & ST_MISCV != 0 { registros::leer_msr(msr_banco(banco, 3, smca)) } else { 0 };
        let (ipid, synd) = if smca {
            let ipid = registros::leer_msr(msr_banco(banco, 5, smca));
            let synd = if status & ST_SYNDV != 0 { registros::leer_msr(msr_banco(banco, 6, smca)) } else { 0 };
            (ipid, synd)
        } else {
            (0, 0)
        };
        let leido = BancoMc { banco: banco as u8, status, addr, misc, ipid, synd };
        if intel {
            let (fatal, limpiar) = atender_intel(&leido, mcg_cap, mcg_status, marco);
            if !fatal.is_empty() {
                motivo = fatal;
            } else if !limpiar {
                continue;
            }
        }
        if total_validos < BANCOS_GUARDADOS {
            guardados[total_validos] = leido;
        }
        total_validos += 1;
        if intel {
            continue;
        }
        if status & ST_PCC != 0 {
            motivo = "PCC: el contexto del procesador está dañado y no se puede seguir";
        } else if status & ST_UC != 0 && status & ST_EN != 0 && motivo.is_empty() {
            motivo = "UC: error no corregido";
        }
    }
    if motivo.is_empty() && mcg_status & MCG_STATUS_RIPV == 0 {
        motivo = "MCG_STATUS.RIPV es 0: no se puede reanudar en la instrucción interrumpida";
    }

    if !motivo.is_empty() {
        {
            // SEGURIDAD: esta CPU tiene `TOMADO` (nadie más escribe `INFO`) y
            // aún no hay pantalla de fallo que lo lea.
            let info = unsafe { INFO.tomar() };
            info.mcg_cap = mcg_cap;
            info.mcg_status = mcg_status;
            info.smca = smca;
            info.total_validos = total_validos;
            info.n = total_validos.min(BANCOS_GUARDADOS);
            info.motivo = motivo;
            info.bancos = guardados;
        }
        super::contaminar(super::contaminacion::MACHINE_CHECK_ANTERIOR);
        // `TOMADO` queda tomado: nadie más debe tocar `INFO` hasta el final.
        let contexto = super::contexto_de_marco(marco);
        super::fallo(contexto, super::Tipo::MachineCheck, format_args!("{}", motivo), None);
    }

    // Solo errores corregidos: se limpian los bancos y se sigue.
    for banco in guardados.iter().take(total_validos.min(BANCOS_GUARDADOS)) {
        // SEGURIDAD: el banco existe (se leyó su STATUS arriba) y limpiar su
        // STATUS es el procedimiento normal para reconocer un error corregido.
        unsafe { registros::escribir_msr(msr_banco(usize::from(banco.banco), 1, smca), 0) };
    }
    if let Some(primero) = guardados.first().filter(|_| total_validos > 0) {
        ULTIMO_BANCO.store(u64::from(primero.banco), Ordering::Relaxed);
        ULTIMO_STATUS.store(primero.status, Ordering::Relaxed);
        ULTIMO_ADDR.store(primero.addr, Ordering::Relaxed);
        ULTIMO_IPID.store(primero.ipid, Ordering::Relaxed);
    }
    if !intel || total_validos > 0 {
        CORREGIDOS.fetch_add(total_validos.max(1) as u64, Ordering::Relaxed);
        super::contaminar(super::contaminacion::MACHINE_CHECK_ANTERIOR);
    }
    // SEGURIDAD: poner MCG_STATUS en 0 limpia MCIP y deja al procesador listo
    // para otro machine check; es lo que exige el manejador al terminar.
    unsafe { registros::escribir_msr(MSR_MCG_STATUS, 0) };
    TOMADO.store(false, Ordering::Release);
}

/// Informa por el registro los machine checks recuperados desde el último
/// informe. Lo llama el temporizador del vigilante.
pub(super) fn informar_pendientes() {
    let total = CORREGIDOS.load(Ordering::Relaxed);
    let anterior = INFORMADOS.swap(total, Ordering::Relaxed);
    if total > anterior {
        crate::aviso!(
            "fallos: {} errores de hardware corregidos o recuperados en un machine check (en total {}); último: banco {}, STATUS {:#018x}, ADDR {:#x}, IPID {:#x}",
            total - anterior,
            total,
            ULTIMO_BANCO.load(Ordering::Relaxed),
            ULTIMO_STATUS.load(Ordering::Relaxed),
            ULTIMO_ADDR.load(Ordering::Relaxed),
            ULTIMO_IPID.load(Ordering::Relaxed)
        );
    }
}

/// Nombre del bloque del procesador que informa, según `MCA_IPID`
/// (`HardwareID` bits 43:32, `McaType` bits 63:48). También la usa `errores`.
pub(crate) fn nombre_bloque(ipid: u64) -> &'static str {
    let hardware = ((ipid >> 32) & 0xFFF) as u32;
    let tipo = ((ipid >> 48) & 0xFFFF) as u32;
    match (hardware, tipo) {
        (0xB0, 0x0) => "unidad de carga y almacenamiento (LS)",
        (0xB0, 0x10) => "unidad de carga y almacenamiento (LS, v2)",
        (0xB0, 0x1) => "búsqueda de instrucciones (IF)",
        (0xB0, 0x2) => "caché L2",
        (0xB0, 0x3) => "decodificación (DE)",
        (0xB0, 0x5) => "ejecución (EX)",
        (0xB0, 0x6) => "unidad de punto flotante (FP)",
        (0xB0, 0x7) => "caché L3",
        (0x2E, 0x0) => "esclavo coherente (CS)",
        (0x2E, 0x1) => "potencia, interrupciones y eventos (PIE)",
        (0x2E, 0x2) => "esclavo coherente (CS, v2)",
        (0x2E, 0x4) => "caché de último nivel del agente de memoria (MA_LLC)",
        (0x96, 0x0) => "controlador de memoria (UMC)",
        (0x96, 0x1) => "controlador de memoria (UMC, v2)",
        (0x05, 0x0) => "bloque de parámetros (PB)",
        (0xFF, 0x0) | (0xFF, 0x1) => "procesador de seguridad (PSP)",
        (0x01, 0x0) | (0x01, 0x1) => "unidad de gestión del sistema (SMU)",
        (0x01, 0x2) => "microcontrolador MP5",
        (0x01, 0x3) => "DMA del microcontrolador (MPDMA)",
        (0x18, 0x0) => "NBIO",
        (0x46, 0x0) | (0x46, 0x1) => "PCIe",
        (0x50, 0x0) => "xGMI",
        (0x6C, 0x0) => "NBIF",
        (0x80, 0x0) => "SHUB",
        _ => "bloque desconocido",
    }
}

/// Tipo de error según el código arquitectónico de 16 bits de `STATUS`.
pub(crate) fn escribir_codigo_error(w: &mut dyn Write, codigo: u16) -> fmt::Result {
    const NIVELES: [&str; 4] = ["L0", "L1", "L2", "genérico"];
    const TRANSACCIONES: [&str; 4] = ["instrucción", "datos", "genérica", "genérica"];
    const PETICIONES: [&str; 9] =
        ["genérica", "lectura", "escritura", "lectura de datos", "escritura de datos", "lectura de instrucción", "precaptura", "expulsión", "espionaje"];
    let nivel = NIVELES[usize::from(codigo & 3)];
    let transaccion = TRANSACCIONES[usize::from((codigo >> 2) & 3)];
    if codigo == 0 {
        w.write_str("sin código de error")
    } else if codigo & 0xFFF0 == 0x0010 {
        write!(w, "TLB de {transaccion}, nivel {nivel}")
    } else if codigo & 0xFF00 == 0x0100 {
        let peticion = PETICIONES.get(usize::from((codigo >> 4) & 0xF)).copied().unwrap_or("desconocida");
        write!(w, "jerarquía de memoria: {peticion} de {transaccion}, nivel {nivel}")
    } else if codigo & 0xF800 == 0x0800 {
        let participante = ["origen", "respondedor", "observador", "genérico"][usize::from((codigo >> 9) & 3)];
        let destino = match (codigo >> 2) & 3 {
            0 => "memoria",
            2 => "E/S",
            _ => "genérico",
        };
        write!(
            w,
            "bus o interconexión: participante {participante}, {}, hacia {destino}, nivel {nivel}",
            if codigo & 0x0100 != 0 { "agotó el tiempo" } else { "sin agotar el tiempo" }
        )
    } else {
        w.write_str(match codigo {
            1 => "error sin clasificar",
            2 => "paridad de la ROM de microcódigo",
            3 => "error externo",
            4 => "error del contador de reintentos",
            _ => "tipo de error no reconocido",
        })
    }
}

/// Escribe el detalle del machine check fatal guardado en `INFO`, para la
/// pantalla de fallo.
pub(super) fn escribir_detalle(w: &mut dyn Write) -> fmt::Result {
    // SEGURIDAD: la CPU dueña del fallo es la que escribió `INFO` y nadie más lo toca.
    let info = unsafe { INFO.leer() };
    let intel = crate::cpu::caracteristicas().es_intel();
    writeln!(w, "  motivo de fatalidad: {}", info.motivo)?;
    writeln!(
        w,
        "  MCG_CAP {:#x} ({} bancos, SMCA {}) · MCG_STATUS {:#x}: RIPV={} (reanudable en rip) EIPV={} (rip es del error) MCIP={}",
        info.mcg_cap,
        info.mcg_cap & 0xFF,
        if info.smca { "sí" } else { "no" },
        info.mcg_status,
        u8::from(info.mcg_status & MCG_STATUS_RIPV != 0),
        u8::from(info.mcg_status & MCG_STATUS_EIPV != 0),
        u8::from(info.mcg_status & MCG_STATUS_MCIP != 0)
    )?;
    writeln!(w, "  bancos con error: {} (se muestran {})", info.total_validos, info.n)?;
    for banco in &info.bancos[..info.n] {
        write!(w, "  banco {}", banco.banco)?;
        if !info.smca {
            write!(w, ": {}", bancos::nombre_banco(banco.banco, 0))?;
        } else {
            write!(
                w,
                ": {} (IPID {:#018x}: HardwareID {:#x}, McaType {:#x}, instancia {:#x})",
                nombre_bloque(banco.ipid),
                banco.ipid,
                (banco.ipid >> 32) & 0xFFF,
                (banco.ipid >> 48) & 0xFFFF,
                banco.ipid & 0xFFFF_FFFF
            )?;
        }
        w.write_str("\n")?;
        w.write_str("    STATUS ")?;
        write!(w, "{:#018x} [", banco.status)?;
        texto::escribir_bits(w, banco.status, if intel { &BITS_STATUS_INTEL } else { &BITS_STATUS })?;
        w.write_str("]\n    error: ")?;
        bancos::escribir_codigo(w, (banco.status & 0xFFFF) as u16)?;
        write!(w, " (código {:#06x}, extendido {:#x}", banco.status & 0xFFFF, (banco.status >> 16) & if intel { 0xFFFF } else { 0x3F })?;
        if !intel && banco.status & ST_ERRCOREIDVAL != 0 {
            write!(w, ", núcleo {}", (banco.status >> 32) & 0x3F)?;
        }
        w.write_str(")\n")?;
        if banco.status & ST_ADDRV != 0 {
            writeln!(w, "    ADDR {:#018x} (dirección del error)", banco.addr)?;
        }
        if banco.status & ST_MISCV != 0 {
            writeln!(w, "    MISC {:#018x}", banco.misc)?;
        }
        if info.smca && banco.status & ST_SYNDV != 0 {
            writeln!(w, "    SYND {:#018x} (síndrome: qué bits fallaron)", banco.synd)?;
        }
    }
    writeln!(w, "  CPU que lo recibió: {}", percpu::id_para_candado())
}
