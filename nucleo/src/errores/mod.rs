//! Errores de hardware de la memoria y del procesador (machine check), fuera
//! de la excepción #MC: lo que el hardware corrigió o difirió y avisa por
//! sondeo o por interrupción.
//!
//! - `mca`: en cada CPU configura los bancos (y CR4.MCE), sondea cada 5 s y
//!   atiende el vector `VECTOR_ERRORES_MCA` (umbral de corregidos y errores
//!   diferidos). Deja copias crudas en una cola fija.
//! - Hilo «errores»: decodifica cada copia (bloque por `MCA_IPID`; si es un
//!   controlador de memoria, canal, selector de chip, DIMM, síndrome y
//!   dirección), cuenta, registra el error completo y avisa a los suscritos
//!   con `paquete::ERROR_MEMORIA`.
//! - `bancos`: lo que cambia entre fabricantes (gravedad, nombres y códigos).
//! - `apei`: errores que atiende primero el firmware (HEST y BERT).
//! - `memoria`: ECC de cada canal y traducción de direcciones.
//!
//! Los errores no corregidos que disparan #MC los sigue atendiendo
//! `fallos::machine_check` (pantalla de fallo si son fatales).
//!
//! # Orden de candados
//! `SUSCRIPCIONES` → candados internos de cada puerto. `mca::COLA` no se toma
//! con ningún otro.

mod apei;
pub(crate) mod bancos;
mod mca;
mod memoria;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

use comun::llamadas::{
    ContadorCanal, ContadoresErrores, Error, PLAZO_INFINITO, Paquete, error_memoria, paquete,
};

use crate::objetos::Puerto;
use crate::sinc::Candado;
use crate::tareas::espera::{ColaEspera, Interrumpible};

use mca::Registro;

/// Suscripciones como mucho.
const MAX_SUSCRIPCIONES: usize = 64;
/// HardwareID y tipos de `MCA_IPID` de un controlador de memoria (UMC).
const HARDWARE_UMC: u64 = 0x96;
/// Errores registrados por segundo como mucho (los demás solo se cuentan).
const REGISTROS_POR_SEGUNDO: u32 = 20;

struct Suscripcion {
    puerto: Arc<Puerto>,
    clave: u64,
}

static SUSCRIPCIONES: Candado<Vec<Suscripcion>> = Candado::new(Vec::new());
static GENERACION: AtomicU64 = AtomicU64::new(0);
static PENDIENTE: AtomicBool = AtomicBool::new(false);
static TRABAJO: ColaEspera = ColaEspera::nueva();
static INICIADO: AtomicBool = AtomicBool::new(false);

/// Contadores por canal: [corregidos ×2, diferidos ×2, no corregidos ×2, sin DIMM].
struct Canal {
    cuentas: [AtomicU64; 7],
    ultima_direccion: AtomicU64,
    ultima_normalizada: AtomicU64,
    /// 0 no visto, 1 visto sin uso, 2 en uso sin ECC, 3 en uso con ECC.
    estado: AtomicU8,
}

impl Canal {
    const NUEVO: Canal = Canal {
        cuentas: [const { AtomicU64::new(0) }; 7],
        ultima_direccion: AtomicU64::new(error_memoria::SIN_DIRECCION),
        ultima_normalizada: AtomicU64::new(0),
        estado: AtomicU8::new(0),
    };
}

static CANALES: [Canal; error_memoria::MAX_CANALES] = [const { Canal::NUEVO }; error_memoria::MAX_CANALES];
static ECC: AtomicU32 = AtomicU32::new(error_memoria::ECC_DESCONOCIDO);
static OTROS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// Ventana de registros: segundo << 32 | cantidad; y los callados.
static VENTANA_REGISTRO: AtomicU64 = AtomicU64::new(0);
static CALLADOS: AtomicU64 = AtomicU64::new(0);

static PARTICIPANTE: crate::energia::Participante = crate::energia::Participante {
    nombre: "errores (machine check)",
    antes_de_suspender: || Ok(()),
    al_despertar: || {
        mca::al_despertar();
        Ok(())
    },
};

/// Despierta al hilo «errores» (desde cualquier contexto).
fn despertar() {
    PENDIENTE.store(true, Ordering::Release);
    TRABAJO.despertar_todos();
}

/// Interrupción del vector `VECTOR_ERRORES_MCA` (la llama la IDT; el EOI lo
/// hace el despacho).
pub fn interrupcion() {
    mca::interrupcion();
}

/// Inicia la vigilancia: configura el machine check en todas las CPU en línea
/// (llamada remota), mira qué canales de memoria hay y si tienen ECC, y
/// arranca el hilo «errores». Va en un hilo del núcleo, después de
/// `aparatos::iniciar` (usa la configuración PCI) y de `energia::iniciar`.
pub fn iniciar() -> Result<(), Error> {
    if INICIADO.swap(true, Ordering::AcqRel) {
        return Err(Error::EstadoIncorrecto);
    }
    apei::leer_hest();
    crate::cpu::ipi::llamar_en_todas(mca::configurar_esta_cpu, 0, true);
    if let Err(e) = crate::energia::registrar_participante(&PARTICIPANTE) {
        crate::aviso!("errores: no se registró para S3 ({:?}); tras despertar se reconfigura en el primer sondeo", e);
    }
    informar_configuracion();
    detectar_canales();
    crate::tareas::hilo_del_nucleo("errores", hilo, 0)?;
    // Lo que quedó de antes del arranque ya está en la cola.
    despertar();
    apei::informar_bert();
    apei::vigilar();
    Ok(())
}

fn informar_configuracion() {
    let bancos = mca::BANCOS.load(Ordering::Relaxed);
    if bancos == 0 {
        crate::aviso!("errores: el procesador no tiene machine check; solo se vigilan los errores de PCIe");
        return;
    }
    let cpus = crate::cpu::percpu::cantidad();
    let mut fallos = 0u32;
    for cpu in 0..cpus {
        fallos |= mca::FALLO_CONFIG.de(cpu).map_or(0, |f| f.load(Ordering::Relaxed));
    }
    crate::info!(
        "errores: machine check configurado en {} CPU ({} bancos por CPU, SMCA {}); sondeo cada {} s; interrupción de umbral y diferidos en {} CPU (vector {:#04x})",
        mca::CONFIGURADAS.load(Ordering::Relaxed),
        bancos,
        if mca::SMCA.load(Ordering::Relaxed) { "sí" } else { "no" },
        mca::PERIODO_SONDEO_NS / 1_000_000_000,
        mca::CON_INTERRUPCION.load(Ordering::Relaxed),
        crate::cpu::idt::VECTOR_ERRORES_MCA
    );
    if fallos & mca::fallo_config::SIN_SMCA != 0 {
        crate::aviso!("errores: sin SMCA: solo sondeo, sin umbral ni interrupción");
    }
    if fallos & mca::fallo_config::SIN_CMCI != 0 {
        crate::aviso!("errores: sin interrupción de errores corregidos (CMCI): solo se ven por sondeo");
    }
    if fallos & mca::fallo_config::PRIMERO_FIRMWARE != 0 {
        crate::info!("errores: los corregidos del procesador los cuenta el firmware (HEST); los demás, el núcleo");
    }
    if fallos & mca::fallo_config::SIN_LVT != 0 {
        crate::aviso!("errores: sin SUCCOR o sin LVT extendidas del APIC: los errores corregidos y diferidos solo se ven por sondeo");
    }
    if fallos & mca::fallo_config::LVT_UMBRAL_OCUPADA != 0 {
        crate::aviso!("errores: la LVT extendida del umbral ya la usa otra fuente con otro vector; el umbral solo cuenta");
    }
    if fallos & mca::fallo_config::LVT_DIFERIDOS_OCUPADA != 0 {
        crate::aviso!("errores: la LVT extendida de los diferidos ya la usa otra fuente con otro vector; los diferidos solo se ven por sondeo");
    }
}

/// Canales de memoria por los bancos del controlador de memoria (instancia de
/// `MCA_IPID` >> 20), y si cada uno está en uso y tiene ECC.
fn detectar_canales() {
    let mut ipids = [0u64; mca::MAX_BANCOS];
    let n = crate::cpu::registros::sin_interrupciones(|| mca::ipids(&mut ipids));
    let mut vistos = 0u32;
    for &ipid in &ipids[..n] {
        if (ipid >> 32) & 0xFFF == HARDWARE_UMC && (ipid >> 48) & 0xFFFF <= 1 {
            let canal = ((ipid & 0xFFFF_FFFF) >> 20) as u32;
            if (canal as usize) < error_memoria::MAX_CANALES {
                vistos |= 1 << canal;
            }
        }
    }
    if vistos == 0 {
        crate::aviso!("errores: no se vieron bancos de controlador de memoria; no se sabe si la memoria tiene ECC");
        return;
    }
    let (mut en_uso, mut con_ecc, mut leidos) = (0u32, 0u32, 0u32);
    let mut detalle = String::new();
    for canal in 0..error_memoria::MAX_CANALES as u32 {
        if vistos & (1 << canal) == 0 {
            continue;
        }
        match memoria::estado_canal(canal) {
            Some((uso, ecc, dimm_ecc)) => {
                leidos |= 1 << canal;
                let estado = match (uso, ecc) {
                    (false, _) => 1,
                    (true, false) => 2,
                    (true, true) => 3,
                };
                CANALES[canal as usize].estado.store(estado, Ordering::Relaxed);
                if uso {
                    en_uso |= 1 << canal;
                }
                if ecc {
                    con_ecc |= 1 << canal;
                }
                let _ = write!(
                    detalle,
                    " canal {}: {}{}{};",
                    canal,
                    if uso { "en uso" } else { "sin uso" },
                    if ecc { ", ECC habilitado" } else if uso { ", sin ECC" } else { "" },
                    if dimm_ecc { ", DIMM con ECC" } else { "" }
                );
            }
            None => {
                CANALES[canal as usize].estado.store(1, Ordering::Relaxed);
                let _ = write!(detalle, " canal {}: no se pudo leer;", canal);
            }
        }
    }
    let ecc = if leidos == 0 || en_uso == 0 {
        error_memoria::ECC_DESCONOCIDO
    } else if con_ecc == 0 {
        error_memoria::ECC_NO
    } else if con_ecc == en_uso {
        error_memoria::ECC_SI
    } else {
        error_memoria::ECC_PARCIAL
    };
    ECC.store(ecc, Ordering::Relaxed);
    match ecc {
        error_memoria::ECC_NO => crate::aviso!(
            "errores: la memoria NO tiene ECC:{} sus errores no se detectan ni se corrigen; se siguen vigilando los demás bancos del procesador y PCIe",
            detalle
        ),
        error_memoria::ECC_SI => crate::info!("errores: memoria con ECC en todos los canales en uso:{}", detalle),
        error_memoria::ECC_PARCIAL => crate::aviso!(
            "errores: solo parte de la memoria tiene ECC:{} los errores de los canales sin ECC no se detectan",
            detalle
        ),
        _ => crate::aviso!("errores: no se pudo saber si la memoria tiene ECC:{}", detalle),
    }
}

fn hilo(_dato: usize) {
    let mut lote: Vec<Registro> = Vec::new();
    let mut paginas: Vec<u64> = Vec::new();
    loop {
        let _ = TRABAJO.esperar_mientras(|| !PENDIENTE.load(Ordering::Acquire), PLAZO_INFINITO, Interrumpible::No);
        PENDIENTE.store(false, Ordering::Release);
        loop {
            lote.clear();
            if lote.try_reserve(16).is_err() {
                crate::aviso!("errores: sin memoria para sacar los errores de la cola; se reintenta en el próximo aviso");
                break;
            }
            mca::sacar(&mut lote);
            if lote.is_empty() {
                break;
            }
            for r in &lote {
                procesar(r);
            }
        }
        apei::mirar(&mut paginas);
        crate::fallos::sacar_paginas_por_apartar(&mut paginas);
        for pagina in paginas.drain(..) {
            crate::memoria::apartar_danada(pagina);
        }
        let perdidos = mca::PERDIDOS.swap(0, Ordering::Relaxed);
        if perdidos > 0 {
            PERDIDOS_TOTAL.fetch_add(perdidos, Ordering::Relaxed);
            crate::error!(
                "errores: {} errores de machine check no cupieron en la cola: se perdieron sus detalles",
                perdidos
            );
        }
    }
}

static PERDIDOS_TOTAL: AtomicU64 = AtomicU64::new(0);

/// Lo decodificado de un registro.
struct Decodificado {
    clase: u32,
    umc: bool,
    canal: u8,
    selector: Option<u8>,
    dimm: u8,
    sindrome: Option<u64>,
    normalizada: Option<u64>,
    sistema: Result<u64, &'static str>,
}

fn decodificar(r: &Registro) -> Decodificado {
    let status = r.status;
    let intel = crate::cpu::caracteristicas().es_intel();
    // En Intel el bit 44 es parte de la cuenta de corregidos.
    let sin_usar = if intel {
        matches!(bancos::gravedad_intel(status, true), bancos::Gravedad::SinUsar | bancos::Gravedad::Seguible)
    } else {
        status & mca::ST_DIFERIDO != 0
    };
    let clase = if r.de_destat || sin_usar {
        error_memoria::DIFERIDO
    } else if status & mca::ST_UC != 0 {
        error_memoria::NO_CORREGIDO
    } else {
        error_memoria::CORREGIDO
    };
    let hardware = (r.ipid >> 32) & 0xFFF;
    let tipo = (r.ipid >> 48) & 0xFFFF;
    let umc = hardware == HARDWARE_UMC && tipo <= 1;
    // MCA_ADDR: bits 55:0 la dirección y bits 61:56 su bit menos significativo válido.
    let direccion = (status & mca::ST_ADDRV != 0).then(|| {
        if r.ipid == 0 {
            // Sin SMCA la dirección viene sola; en Intel, sus bits válidos en MISC.
            let lsb = if intel && status & mca::ST_MISCV != 0 { r.misc & 0x3F } else { 0 };
            return r.addr & !((1u64 << lsb) - 1);
        }
        let lsb = ((r.addr >> 56) & 0x3F) as u32;
        let mascara = if lsb >= 56 { 0 } else { ((1u64 << 56) - 1) & !((1u64 << lsb) - 1) };
        r.addr & mascara
    });
    if !umc {
        return Decodificado {
            clase,
            umc,
            canal: error_memoria::DESCONOCIDO,
            selector: None,
            dimm: error_memoria::DESCONOCIDO,
            sindrome: None,
            normalizada: None,
            sistema: direccion.ok_or("el banco no informó dirección"),
        };
    }
    let canal = ((r.ipid & 0xFFFF_FFFF) >> 20) as u8;
    let (selector, sindrome) = if status & mca::ST_SYNDV != 0 {
        let largo = ((r.synd >> 18) & 0x3F) as u32;
        let sindrome = (clase == error_memoria::CORREGIDO && largo > 0)
            .then(|| (r.synd >> 32) & if largo >= 32 { u64::from(u32::MAX) } else { (1u64 << largo) - 1 });
        (Some((r.synd & 0x3) as u8), sindrome)
    } else {
        (None, None)
    };
    let dimm = selector.map_or(error_memoria::DESCONOCIDO, |s| s >> 1);
    let sistema = match direccion {
        Some(n) => memoria::traducir(n, u32::from(canal)),
        None => Err("el controlador no informó dirección"),
    };
    Decodificado { clase, umc, canal, selector, dimm, sindrome, normalizada: direccion, sistema }
}

fn procesar(r: &Registro) {
    let d = decodificar(r);
    if d.clase == error_memoria::DIFERIDO
        && crate::cpu::caracteristicas().es_intel()
        && let Some(pagina) = bancos::pagina_intel(r.status, r.addr, r.misc)
    {
        crate::memoria::apartar_danada(pagina);
    }
    contar(&d);
    registrar(r, &d);
    avisar(r, &d);
}

fn contar(d: &Decodificado) {
    let indice_clase = match d.clase {
        error_memoria::CORREGIDO => 0,
        error_memoria::DIFERIDO => 1,
        _ => 2,
    };
    if d.umc && usize::from(d.canal) < error_memoria::MAX_CANALES {
        let c = &CANALES[usize::from(d.canal)];
        let i = if usize::from(d.dimm) < error_memoria::DIMM_POR_CANAL {
            indice_clase * 2 + usize::from(d.dimm)
        } else {
            6
        };
        c.cuentas[i].fetch_add(1, Ordering::Relaxed);
        c.ultima_direccion.store(*d.sistema.as_ref().unwrap_or(&error_memoria::SIN_DIRECCION), Ordering::Relaxed);
        c.ultima_normalizada.store(d.normalizada.unwrap_or(0), Ordering::Relaxed);
    } else {
        OTROS[indice_clase].fetch_add(1, Ordering::Relaxed);
    }
}

fn registrar(r: &Registro, d: &Decodificado) {
    // Una tormenta de corregidos no llena el registro: se cuentan los callados.
    let segundo = (crate::reloj::monotonico() / 1_000_000_000) as u64;
    let anterior = VENTANA_REGISTRO.load(Ordering::Relaxed);
    let cuenta = if anterior >> 32 == segundo { (anterior & 0xFFFF_FFFF) as u32 + 1 } else { 1 };
    VENTANA_REGISTRO.store((segundo << 32) | u64::from(cuenta), Ordering::Relaxed);
    if cuenta > REGISTROS_POR_SEGUNDO && d.clase == error_memoria::CORREGIDO {
        CALLADOS.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let callados = CALLADOS.swap(0, Ordering::Relaxed);
    let mut texto = String::new();
    let clase = match d.clase {
        error_memoria::CORREGIDO => "corregido",
        error_memoria::DIFERIDO => "diferido (no corregible, todavía sin usar)",
        _ => "NO corregido",
    };
    if d.umc {
        let _ = write!(texto, "error de memoria {} en el canal {}", clase, d.canal);
        match d.selector {
            Some(s) => {
                let _ = write!(texto, " (DIMM {}, selector de chip {})", d.dimm, s);
            }
            None => texto.push_str(" (DIMM desconocido: sin síndrome válido)"),
        }
        match &d.sistema {
            Ok(a) => {
                let _ = write!(texto, ", dirección del sistema {:#x}", a);
            }
            Err(m) => {
                let _ = write!(texto, ", dirección no traducida ({})", m);
            }
        }
        if let Some(n) = d.normalizada {
            let _ = write!(texto, ", normalizada {:#x}", n);
        }
        if let Some(s) = d.sindrome {
            let _ = write!(texto, ", síndrome {:#x}", s);
        }
    } else {
        let _ = write!(texto, "error {} en {}", clase, bancos::nombre_banco(r.banco, r.ipid));
        if let Ok(a) = &d.sistema {
            let _ = write!(texto, ", dirección {:#x}", a);
        }
    }
    texto.push_str(": ");
    let _ = bancos::escribir_codigo(&mut texto, (r.status & 0xFFFF) as u16);
    let _ = write!(
        texto,
        " (código {:#06x}, extendido {:#x}); CPU {}, banco {}{}, {}; STATUS {:#018x} ADDR {:#x} MISC {:#x} SYND {:#x} IPID {:#018x}",
        r.status & 0xFFFF,
        (r.status >> 16) & 0x3F,
        r.cpu,
        r.banco,
        if r.de_destat { " (DESTAT/DEADDR)" } else { "" },
        r.origen.nombre(),
        r.status,
        r.addr,
        r.misc,
        r.synd,
        r.ipid
    );
    if r.status & mca::ST_OVER != 0 {
        texto.push_str("; hubo más errores en el banco que se perdieron (OVER)");
    }
    if r.status & mca::ST_PCC != 0 {
        texto.push_str("; PCC: contexto del procesador dañado");
    }
    if mca::en_tormenta(usize::from(r.cpu)) {
        texto.push_str("; la CPU está en umbral máximo por tormenta de interrupciones");
    }
    if callados > 0 {
        let _ = write!(texto, "; {} errores corregidos anteriores se contaron sin registrarse", callados);
    }
    if d.clase == error_memoria::CORREGIDO {
        crate::aviso!("errores: {}", texto);
    } else {
        crate::error!("errores: {}", texto);
    }
}

fn avisar(r: &Registro, d: &Decodificado) {
    let mut lista = SUSCRIPCIONES.lock();
    let generacion = GENERACION.fetch_add(1, Ordering::AcqRel) + 1;
    let canal = if d.umc { d.canal } else { error_memoria::DESCONOCIDO };
    let datos = [
        u64::from(d.clase)
            | (u64::from(r.banco) << 8)
            | (u64::from(canal) << 16)
            | (u64::from(d.dimm) << 24)
            | (u64::from(r.cpu) << 32)
            | (((r.ipid >> 32) & 0xFFF) << 48),
        generacion,
        *d.sistema.as_ref().unwrap_or(&error_memoria::SIN_DIRECCION),
        r.status,
    ];
    lista.retain(|s| {
        // Desde el hilo «errores»: la cola del puerto puede crecer (E-023).
        match s.puerto.encolar_usuario(Paquete { clave: s.clave, tipo: paquete::ERROR_MEMORIA, estado: 0, datos }) {
            Ok(()) => true,
            Err(Error::EstadoIncorrecto) => false,
            Err(_) => true,
        }
    });
}

/// `ErroresSuscribir`: suscribe `puerto` a los avisos `ERROR_MEMORIA`.
/// Devuelve la generación actual.
pub fn suscribir(puerto: Arc<Puerto>, clave: u64) -> Result<u64, Error> {
    let mut lista = SUSCRIPCIONES.lock();
    lista.retain(|s| !s.puerto.esta_cerrado());
    if lista.len() >= MAX_SUSCRIPCIONES {
        return Err(Error::SinRecursos);
    }
    lista.try_reserve(1).map_err(|_| Error::SinMemoria)?;
    lista.push(Suscripcion { puerto, clave });
    Ok(GENERACION.load(Ordering::Acquire))
}

/// `ErroresContadores`: todos los contadores (memoria, otros bancos y PCIe).
pub fn contadores() -> ContadoresErrores {
    let mut c = ContadoresErrores {
        ecc: ECC.load(Ordering::Relaxed),
        bancos: mca::BANCOS.load(Ordering::Relaxed),
        smca: u32::from(mca::SMCA.load(Ordering::Relaxed)),
        cpus_configuradas: mca::CONFIGURADAS.load(Ordering::Relaxed),
        interrupcion_mca: u32::from(mca::CON_INTERRUPCION.load(Ordering::Relaxed) > 0),
        otros_corregidos: OTROS[0].load(Ordering::Relaxed),
        otros_diferidos: OTROS[1].load(Ordering::Relaxed),
        otros_no_corregidos: OTROS[2].load(Ordering::Relaxed),
        sondeos: mca::SONDEOS.load(Ordering::Relaxed),
        interrupciones: mca::INTERRUPCIONES.load(Ordering::Relaxed),
        perdidos: PERDIDOS_TOTAL.load(Ordering::Relaxed) + mca::PERDIDOS.load(Ordering::Relaxed),
        generacion: GENERACION.load(Ordering::Acquire),
        ..ContadoresErrores::default()
    };
    let mut canales = 0u32;
    for (i, canal) in CANALES.iter().enumerate() {
        let estado = canal.estado.load(Ordering::Relaxed);
        if estado != 0 {
            canales |= 1 << i;
        }
        let cuenta = |k: usize| canal.cuentas[k].load(Ordering::Relaxed);
        c.canal[i] = ContadorCanal {
            corregidos: [cuenta(0), cuenta(1)],
            diferidos: [cuenta(2), cuenta(3)],
            no_corregidos: [cuenta(4), cuenta(5)],
            sin_dimm: cuenta(6),
            ultima_direccion: canal.ultima_direccion.load(Ordering::Relaxed),
            ultima_normalizada: canal.ultima_normalizada.load(Ordering::Relaxed),
            en_uso: u8::from(estado >= 2),
            ecc: u8::from(estado == 3),
            _relleno: [0; 6],
        };
    }
    c.canales = canales;
    let aer = crate::aparatos::errores_pcie::totales();
    c.puertos_aer = aer.puertos;
    c.aer_nativo = u32::from(aer.nativo);
    c.aer_corregibles = aer.corregibles;
    c.aer_no_fatales = aer.no_fatales;
    c.aer_fatales = aer.fatales;
    c.aer_recuperados = aer.recuperados;
    c.aer_perdidos = aer.perdidos;
    c
}
