//! Frecuencia por ACPI: CPPC con los registros de `_CPC` (memoria, puertos,
//! MSR o el canal de comunicación de la plataforma, PCC) y estados P de `_PSS`.
//!
//! [I-062](../../../../docs/investigacion/externa/I-062.md), sección 2.
//!
//! # PCC
//! Un canal PCC es una zona de memoria compartida con el firmware y un timbre.
//! Un pedido son tres pasos: escribir los registros de la zona, el comando, y
//! tocar el timbre; el firmware marca cuándo terminó y puede exigir una pausa
//! entre comandos. Eso no cabe en la interrupción del gobernador: ahí solo se
//! anota lo que se quiere, y el hilo «frecuencia» lo manda, junto para todas
//! las CPU del canal.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use comun::llamadas::{Cache, Error, PLAZO_INFINITO};

use super::Capacidades;
use crate::acpi::aml::procesador::{self, Coordinacion};
use crate::acpi::aml::{Cpc, EntradaCpc};
use crate::acpi::fadt::{DireccionGenerica, ESPACIO_MEMORIA, ESPACIO_PUERTOS};
use crate::acpi::tablas::{leer_u8, leer_u16, leer_u32, leer_u64, mapear, tabla};
use crate::cpu::caracteristicas;
use crate::cpu::msr;
use crate::cpu::percpu::{self, MAX_CPUS, PorCpu};
use crate::sinc::{Cerrojo, Una};
use crate::tareas::espera::{ColaEspera, Interrumpible, dormir_ns};

const ESPACIO_PCC: u8 = 0x0A;
const ESPACIO_FFH: u8 = 0x7F;

/// Lo que el hilo «frecuencia» espera entre dos tandas de pedidos.
const PAUSA_TANDA_NS: u64 = 10_000_000;

// ---------------------------------------------------------------------------
// Canales PCC
// ---------------------------------------------------------------------------

/// Zona compartida: firma, comando y estado; los registros empiezan en el 8.
const PCC_COMANDO: usize = 4;
const PCC_ESTADO: usize = 6;
const PCC_REGISTROS: u64 = 8;
const COMANDO_LEER: u16 = 0;
const COMANDO_ESCRIBIR: u16 = 1;
const ESTADO_TERMINADO: u16 = 1 << 0;
const ESTADO_ERROR: u16 = 1 << 2;
/// Veces la latencia nominal que se espera un comando, y lo menos en total.
const LATENCIAS_DE_ESPERA: u64 = 500;
const ESPERA_MINIMA_US: u64 = 10_000;
const ESPERA_MAXIMA_US: u64 = 1_000_000;

struct Canal {
    /// Dirección virtual y largo de la zona compartida.
    base: usize,
    largo: u64,
    timbre: DireccionGenerica,
    conservar: u64,
    escribir: u64,
    plazo_us: u64,
    /// Pausa mínima entre comandos y máximo de comandos por minuto (0: sin límite).
    pausa_us: u64,
    por_minuto: u32,
    uso: Uso,
}

struct Uso {
    ultimo_ns: i64,
    minuto_ns: i64,
    en_el_minuto: u32,
    /// Un comando no terminó: el canal no se usa más.
    roto: bool,
}

/// Canales abiertos: (subespacio, canal).
static CANALES: Cerrojo<Vec<(u8, Canal)>> = Cerrojo::new(Vec::new());

/// Lee el subespacio `id` de la PCCT.
fn abrir(id: u8) -> Result<Canal, Error> {
    /// Cabecera de ACPI (36), banderas (4) y reservado (8).
    const PRIMERO: usize = 48;
    let pcct = tabla(*b"PCCT", 0).ok_or(Error::NoEncontrado)?;
    let mut p = PRIMERO;
    for _ in 0..id {
        let largo = usize::from(leer_u8(pcct, p + 1));
        if largo < 2 {
            return Err(Error::FormatoInvalido);
        }
        p += largo;
    }
    let e = pcct.get(p..).ok_or(Error::NoEncontrado)?;
    let (tipo, largo) = (leer_u8(e, 0), usize::from(leer_u8(e, 1)));
    // 0: genérico; 1 y 2: plataformas de hardware reducido (misma disposición).
    if tipo > 2 {
        crate::aviso!("energía: el canal PCC {id} es de tipo {tipo}, que CPPC no usa");
        return Err(Error::NoSoportado);
    }
    if largo < 62 || e.len() < largo {
        return Err(Error::FormatoInvalido);
    }
    let (base, bytes) = (leer_u64(e, 8), leer_u64(e, 16));
    let largo_zona = usize::try_from(bytes).map_err(|_| Error::FueraDeRango)?;
    if base == 0 || base % 8 != 0 || !(16..=1 << 20).contains(&bytes) {
        crate::aviso!("energía: el canal PCC {id} dice una zona de {bytes} bytes en {base:#x}");
        return Err(Error::FormatoInvalido);
    }
    let timbre = DireccionGenerica::desde_bytes(&e[24..36]).ok_or(Error::FormatoInvalido)?;
    let latencia = u64::from(leer_u32(e, 52));
    Ok(Canal {
        base: mapear(base, largo_zona, Cache::SinCache)?,
        largo: bytes,
        timbre,
        conservar: leer_u64(e, 36),
        escribir: leer_u64(e, 44),
        plazo_us: latencia.saturating_mul(LATENCIAS_DE_ESPERA).clamp(ESPERA_MINIMA_US, ESPERA_MAXIMA_US),
        pausa_us: u64::from(leer_u16(e, 60)),
        por_minuto: leer_u32(e, 56),
        uso: Uso { ultimo_ns: 0, minuto_ns: 0, en_el_minuto: 0, roto: false },
    })
}

impl Canal {
    fn estado(&self) -> u16 {
        // SEGURIDAD: la zona compartida está mapeada sin caché, mide al menos
        // 16 bytes y está alineada a 8.
        unsafe { core::ptr::read_volatile((self.base + PCC_ESTADO) as *const u16) }
    }

    /// Dirección virtual de un registro de `_CPC` dentro de la zona, y sus bytes.
    fn lugar(&self, r: &DireccionGenerica) -> Result<(usize, u64), Error> {
        if r.ancho_bits == 0 {
            return Err(Error::FormatoInvalido);
        }
        let bytes = match u16::from(r.ancho_bits) + u16::from(r.desplazamiento_bits) {
            1..=8 => 1,
            9..=16 => 2,
            17..=32 => 4,
            33..=64 => 8,
            _ => return Err(Error::FormatoInvalido),
        };
        let desde = r.direccion.checked_add(PCC_REGISTROS).ok_or(Error::FueraDeRango)?;
        let fin = desde.checked_add(bytes).ok_or(Error::FueraDeRango)?;
        if fin > self.largo || desde % bytes != 0 {
            return Err(Error::FueraDeRango);
        }
        Ok((self.base + desde as usize, bytes))
    }

    fn crudo(&self, r: &DireccionGenerica) -> Result<u64, Error> {
        let (dir, bytes) = self.lugar(r)?;
        // SEGURIDAD: `lugar` comprobó que cabe en la zona mapeada y que está
        // alineado a su tamaño.
        Ok(unsafe {
            match bytes {
                1 => u64::from(core::ptr::read_volatile(dir as *const u8)),
                2 => u64::from(core::ptr::read_volatile(dir as *const u16)),
                4 => u64::from(core::ptr::read_volatile(dir as *const u32)),
                _ => core::ptr::read_volatile(dir as *const u64),
            }
        })
    }

    fn leer(&self, r: &DireccionGenerica) -> Result<u64, Error> {
        Ok((self.crudo(r)? >> r.desplazamiento_bits) & mascara(r))
    }

    fn poner(&self, r: &DireccionGenerica, valor: u64) -> Result<(), Error> {
        let (dir, bytes) = self.lugar(r)?;
        let campo = mascara(r) << r.desplazamiento_bits;
        let nuevo = self.crudo(r)? & !campo | (valor << r.desplazamiento_bits) & campo;
        // SEGURIDAD: igual que en `crudo`; el registro es de la zona compartida.
        unsafe {
            match bytes {
                1 => core::ptr::write_volatile(dir as *mut u8, nuevo as u8),
                2 => core::ptr::write_volatile(dir as *mut u16, nuevo as u16),
                4 => core::ptr::write_volatile(dir as *mut u32, nuevo as u32),
                _ => core::ptr::write_volatile(dir as *mut u64, nuevo),
            }
        }
        Ok(())
    }

    /// Manda un comando y espera a que el firmware lo termine. Desde un hilo.
    fn mandar(&mut self, comando: u16) -> Result<(), Error> {
        const MINUTO_NS: i64 = 60_000_000_000;
        if self.uso.roto {
            // Ya se dijo al romperse.
            return Err(Error::EstadoIncorrecto);
        }
        let ahora = crate::reloj::monotonico();
        let pausa_ns = self.pausa_us as i64 * 1000;
        let desde_el_ultimo = ahora.saturating_sub(self.uso.ultimo_ns);
        if self.uso.ultimo_ns != 0 && desde_el_ultimo < pausa_ns {
            dormir_ns((pausa_ns - desde_el_ultimo) as u64);
        }
        if self.por_minuto != 0 {
            if ahora.saturating_sub(self.uso.minuto_ns) >= MINUTO_NS || self.uso.minuto_ns == 0 {
                self.uso.minuto_ns = ahora;
                self.uso.en_el_minuto = 0;
            }
            if self.uso.en_el_minuto >= self.por_minuto {
                return Err(Error::DebeEsperar);
            }
            self.uso.en_el_minuto += 1;
        }
        // SEGURIDAD: comando y estado son dos palabras de la zona compartida
        // mapeada; el canal es de quien tiene `CANALES` hasta tocar el timbre.
        unsafe {
            core::ptr::write_volatile((self.base + PCC_COMANDO) as *mut u16, comando);
            core::ptr::write_volatile((self.base + PCC_ESTADO) as *mut u16, 0);
        }
        core::sync::atomic::fence(Ordering::SeqCst);
        let previo = if self.conservar != 0 { self.timbre.leer()? & self.conservar } else { 0 };
        self.timbre.escribir(previo | self.escribir)?;
        let limite = crate::reloj::monotonico().saturating_add(self.plazo_us as i64 * 1000);
        let mut vueltas = 0u32;
        loop {
            let estado = self.estado();
            if estado & ESTADO_TERMINADO != 0 {
                self.uso.ultimo_ns = crate::reloj::monotonico();
                if estado & ESTADO_ERROR != 0 {
                    crate::aviso!("energía: el firmware rechazó el comando PCC {comando} (estado {estado:#x})");
                    return Err(Error::Hardware);
                }
                return Ok(());
            }
            if crate::reloj::monotonico() >= limite {
                self.uso.roto = true;
                crate::error!(
                    "energía: el firmware no terminó el comando PCC {comando} en {} µs (estado {estado:#x}); el canal no se usa más",
                    self.plazo_us
                );
                return Err(Error::PlazoVencido);
            }
            // Casi siempre termina en microsegundos; después se deja la CPU.
            vueltas += 1;
            if vueltas < 1000 {
                core::hint::spin_loop();
            } else {
                dormir_ns(50_000);
            }
        }
    }
}

fn mascara(r: &DireccionGenerica) -> u64 {
    if r.ancho_bits == 0 || r.ancho_bits >= 64 { u64::MAX } else { (1 << r.ancho_bits) - 1 }
}

/// Corre `f` con el canal `id`, abriéndolo la primera vez.
fn con_canal<R>(id: u8, f: impl FnOnce(&mut Canal) -> Result<R, Error>) -> Result<R, Error> {
    let mut canales = CANALES.lock();
    let i = match canales.iter().position(|(n, _)| *n == id) {
        Some(i) => i,
        None => {
            canales.push((id, abrir(id)?));
            canales.len() - 1
        }
    };
    f(&mut canales[i].1)
}

// ---------------------------------------------------------------------------
// CPPC
// ---------------------------------------------------------------------------

/// Los registros de `_CPC` de una CPU con que se pide rendimiento.
struct Cppc {
    deseado: DireccionGenerica,
    minimo: Option<DireccionGenerica>,
    maximo: Option<DireccionGenerica>,
    preferencia: Option<DireccionGenerica>,
    habilitar: Option<DireccionGenerica>,
    autonoma: Option<DireccionGenerica>,
    /// Canal PCC de los registros que pasan por él.
    canal: Option<u8>,
}

static CPPC: PorCpu<Una<Cppc>> = PorCpu([const { Una::new() }; MAX_CPUS]);
/// Lo que se quiere en cada CPU por PCC: máximo, mínimo, deseado (16 bits cada
/// uno) y preferencia (8), con el bit 63 puesto mientras no se mandó.
static QUERIDO: PorCpu<AtomicU64> = PorCpu([const { AtomicU64::new(0) }; MAX_CPUS]);
const SIN_MANDAR: u64 = 1 << 63;
static HAY_PEDIDOS: AtomicBool = AtomicBool::new(false);
static PEDIDOS: ColaEspera = ColaEspera::nueva();
static HILO: AtomicBool = AtomicBool::new(false);

fn registro_de(e: &EntradaCpc) -> Option<DireccionGenerica> {
    match e {
        EntradaCpc::Registro(r) => Some(r.clone()),
        _ => None,
    }
}

/// Lee un registro que no es de PCC. Los de hardware fijo son MSR de la CPU
/// `cpu` (espera: solo desde un hilo).
fn leer_directo(cpu: usize, r: &DireccionGenerica) -> Result<u64, Error> {
    match r.espacio {
        ESPACIO_FFH => {
            let registro = u32::try_from(r.direccion).map_err(|_| Error::FueraDeRango)?;
            Ok((msr::leer(cpu, registro)? >> r.desplazamiento_bits.min(63)) & mascara(r))
        }
        ESPACIO_MEMORIA | ESPACIO_PUERTOS => r.leer(),
        _ => Err(Error::NoSoportado),
    }
}

/// Escribe un registro que no es de PCC, en la CPU que ejecuta.
fn escribir_directo(r: &DireccionGenerica, valor: u64) -> Result<(), Error> {
    if r.espacio != ESPACIO_FFH {
        return r.escribir(valor);
    }
    let registro = u32::try_from(r.direccion).map_err(|_| Error::FueraDeRango)?;
    let bit = r.desplazamiento_bits.min(63);
    let campo = mascara(r) << bit;
    let actual = msr::leer_aqui(registro).ok_or(Error::Hardware)?;
    let nuevo = actual & !campo | (valor << bit) & campo;
    // SEGURIDAD: el firmware declaró este MSR en `_CPC` como registro de
    // control de rendimiento; solo cambia su campo y un #GP se repara.
    if nuevo == actual || unsafe { msr::escribir_aqui(registro, nuevo) } { Ok(()) } else { Err(Error::Hardware) }
}

fn leer_entrada(cpu: usize, e: &EntradaCpc) -> Result<u32, Error> {
    let valor = match e {
        EntradaCpc::Entero(v) => *v,
        EntradaCpc::Registro(r) if r.espacio == ESPACIO_PCC => con_canal(r.acceso, |c| c.leer(r))?,
        EntradaCpc::Registro(r) => leer_directo(cpu, r)?,
        EntradaCpc::Ausente => return Ok(0),
    };
    // Los campos de capacidad que se guardan son de 16 bits.
    u32::try_from(valor).ok().filter(|v| *v <= 0xFFFF).ok_or(Error::FormatoInvalido)
}

/// Prepara el CPPC por ACPI de la CPU `cpu` y devuelve sus capacidades.
/// Desde un hilo.
pub(super) fn preparar_cppc(cpu: usize, cpc: &Cpc) -> Result<Capacidades, Error> {
    let deseado = registro_de(&cpc.rendimiento_deseado).ok_or(Error::NoSoportado)?;
    let todas = [
        &cpc.rendimiento_maximo,
        &cpc.rendimiento_nominal,
        &cpc.rendimiento_minimo_no_lineal,
        &cpc.rendimiento_minimo,
        &cpc.rendimiento_deseado,
        &cpc.minimo,
        &cpc.maximo,
        &cpc.preferencia_energia,
        &cpc.habilitar,
        &cpc.seleccion_autonoma,
    ];
    let mut canal = None;
    for e in todas {
        let EntradaCpc::Registro(r) = e else { continue };
        if r.espacio != ESPACIO_PCC {
            continue;
        }
        // El número de subespacio viaja en el tamaño de acceso.
        if canal.is_some_and(|c| c != r.acceso) {
            crate::aviso!("energía: el _CPC de la CPU {cpu} usa dos canales PCC; no se maneja");
            return Err(Error::NoSoportado);
        }
        canal = Some(r.acceso);
    }
    if let Some(id) = canal {
        con_canal(id, |c| c.mandar(COMANDO_LEER))?;
    }
    let mas_alto = leer_entrada(cpu, &cpc.rendimiento_maximo)?;
    let nominal = leer_entrada(cpu, &cpc.rendimiento_nominal)?;
    let mas_bajo = leer_entrada(cpu, &cpc.rendimiento_minimo)?;
    let no_lineal = leer_entrada(cpu, &cpc.rendimiento_minimo_no_lineal)?.max(mas_bajo);
    if mas_alto == 0 || nominal == 0 || mas_bajo > nominal || nominal > mas_alto || no_lineal > mas_alto {
        crate::aviso!(
            "energía: capacidades de _CPC sin sentido en la CPU {cpu}: {mas_bajo}, {no_lineal}, {nominal}, {mas_alto}"
        );
        return Err(Error::FormatoInvalido);
    }
    let cppc = Cppc {
        deseado,
        minimo: registro_de(&cpc.minimo),
        maximo: registro_de(&cpc.maximo),
        preferencia: registro_de(&cpc.preferencia_energia),
        habilitar: registro_de(&cpc.habilitar),
        autonoma: registro_de(&cpc.seleccion_autonoma),
        canal,
    };
    // Los de memoria se mapean ahora: desde una interrupción no se puede.
    for r in [Some(&cppc.deseado), cppc.minimo.as_ref(), cppc.maximo.as_ref(), cppc.preferencia.as_ref()]
        .into_iter()
        .chain([cppc.habilitar.as_ref(), cppc.autonoma.as_ref()])
        .flatten()
    {
        if r.espacio == ESPACIO_MEMORIA {
            r.leer()?;
        }
    }
    if canal.is_some() && !HILO.swap(true, Ordering::AcqRel) {
        crate::tareas::hilo_del_nucleo("frecuencia", hilo_de_pedidos, 0)?;
    }
    CPPC.0[cpu].iniciar(cppc).map_err(|_| Error::YaExiste)?;
    Ok(Capacidades { mas_bajo, no_lineal, nominal, mas_alto })
}

/// Escribe con `poner` lo que se quiere en los registros de `c`.
fn aplicar(c: &Cppc, querido: u64, mut poner: impl FnMut(&DireccionGenerica, u64) -> Result<(), Error>) -> Result<(), Error> {
    // El sistema elige: sin selección autónoma y con CPPC habilitado.
    if let Some(r) = &c.habilitar {
        poner(r, 1)?;
    }
    if let Some(r) = &c.autonoma {
        poner(r, 0)?;
    }
    if let Some(r) = &c.maximo {
        poner(r, querido & 0xFFFF)?;
    }
    if let Some(r) = &c.minimo {
        poner(r, querido >> 16 & 0xFFFF)?;
    }
    if let Some(r) = &c.preferencia {
        poner(r, querido >> 48 & 0xFF)?;
    }
    poner(&c.deseado, querido >> 32 & 0xFFFF)
}

/// Pide rendimiento para la CPU que ejecuta. Sirve desde una interrupción.
pub(super) fn pedir_cppc(minimo: u32, maximo: u32, deseado: u32, preferencia: u32) {
    let cpu = percpu::indice();
    let Some(c) = CPPC.0[cpu].intentar_obtener() else { return };
    let querido = u64::from(maximo & 0xFFFF)
        | u64::from(minimo & 0xFFFF) << 16
        | u64::from(deseado & 0xFFFF) << 32
        | u64::from(preferencia.min(255)) << 48;
    if QUERIDO.0[cpu].load(Ordering::Relaxed) & !SIN_MANDAR == querido {
        return;
    }
    if c.canal.is_some() {
        QUERIDO.0[cpu].store(querido | SIN_MANDAR, Ordering::Release);
        if !HAY_PEDIDOS.swap(true, Ordering::AcqRel) {
            PEDIDOS.despertar_todos();
        }
        return;
    }
    QUERIDO.0[cpu].store(querido, Ordering::Relaxed);
    if let Err(e) = aplicar(c, querido, escribir_directo) {
        crate::aviso!("energía: la CPU {cpu} no pudo escribir sus registros de _CPC: {e:?}");
    }
}

/// Olvida lo ya pedido por la CPU que ejecuta, para volver a escribirlo (S3).
pub(super) fn olvidar_pedido() {
    QUERIDO.0[percpu::indice()].store(0, Ordering::Relaxed);
}

/// El hilo que manda los pedidos por PCC.
fn hilo_de_pedidos(_: usize) {
    loop {
        let _ = PEDIDOS.esperar_mientras(|| !HAY_PEDIDOS.load(Ordering::Acquire), PLAZO_INFINITO, Interrumpible::No);
        HAY_PEDIDOS.store(false, Ordering::Release);
        let mut ids: Vec<u8> = Vec::new();
        for cpu in 0..percpu::cantidad() {
            let canal = CPPC.0[cpu].intentar_obtener().and_then(|c| c.canal);
            if let Some(id) = canal.filter(|id| !ids.contains(id)) {
                ids.push(id);
            }
        }
        for id in ids {
            match mandar_pedidos(id) {
                Ok(()) | Err(Error::EstadoIncorrecto) => {}
                // El firmware no admite más comandos en este minuto.
                Err(Error::DebeEsperar) => HAY_PEDIDOS.store(true, Ordering::Release),
                Err(e) => crate::aviso!("energía: no se pudo pedir frecuencia por el canal PCC {id}: {e:?}"),
            }
        }
        dormir_ns(PAUSA_TANDA_NS);
    }
}

/// Pasa al canal lo que quieren sus CPU y manda un solo comando.
fn mandar_pedidos(id: u8) -> Result<(), Error> {
    con_canal(id, |canal| {
        let mut mandados: Vec<(usize, u64)> = Vec::new();
        for cpu in 0..percpu::cantidad() {
            let Some(c) = CPPC.0[cpu].intentar_obtener().filter(|c| c.canal == Some(id)) else { continue };
            let querido = QUERIDO.0[cpu].load(Ordering::Acquire);
            if querido & SIN_MANDAR == 0 {
                continue;
            }
            aplicar(c, querido & !SIN_MANDAR, |r, v| {
                // Los que no van por el canal son de memoria o puertos: los MSR
                // solo los puede escribir su CPU, y nadie los mezcla con PCC.
                if r.espacio == ESPACIO_PCC { canal.poner(r, v) } else { r.escribir(v) }
            })?;
            mandados.push((cpu, querido));
        }
        if mandados.is_empty() {
            return Ok(());
        }
        canal.mandar(COMANDO_ESCRIBIR)?;
        for (cpu, querido) in mandados {
            // Si entretanto quiso otra cosa, queda sin mandar para la próxima.
            let _ = QUERIDO.0[cpu].compare_exchange(querido, querido & !SIN_MANDAR, Ordering::AcqRel, Ordering::Relaxed);
        }
        Ok(())
    })
}

// ---------------------------------------------------------------------------
// Estados P de `_PSS`
// ---------------------------------------------------------------------------

/// Estados que se guardan como mucho.
const MAX_ESTADOS: usize = 32;
/// Registro con que Intel y AMD entienden el `_PCT` de hardware fijo.
const PERF_CTL_INTEL: u32 = 0x199;
const PERF_CTL_AMD: u32 = 0xC001_0062;

struct EstadosP {
    control: DireccionGenerica,
    mhz: [u32; MAX_ESTADOS],
    valores: [u64; MAX_ESTADOS],
    cantidad: usize,
    /// Dominio con el que comparte frecuencia, si hay que coordinarla aquí.
    dominio: Option<u32>,
}

static ESTADOS: PorCpu<Una<EstadosP>> = PorCpu([const { Una::new() }; MAX_CPUS]);
/// Lo que pidió cada CPU y el estado más rápido que el firmware permite.
static PEDIDO_P: PorCpu<AtomicU32> = PorCpu([const { AtomicU32::new(0) }; MAX_CPUS]);
static LIMITE_P: PorCpu<AtomicU32> = PorCpu([const { AtomicU32::new(0) }; MAX_CPUS]);

/// Prepara los estados P de ACPI de la CPU `cpu`. `true` si los tiene.
pub(super) fn preparar_estados(cpu: usize, uid: u32) -> bool {
    let Some(r) = procesador::rendimiento(uid) else { return false };
    if !matches!(r.control.espacio, ESPACIO_FFH | ESPACIO_MEMORIA | ESPACIO_PUERTOS) {
        crate::aviso!("energía: el _PCT de la CPU {cpu} usa el espacio {:#x}, no soportado", r.control.espacio);
        return false;
    }
    let c = caracteristicas::caracteristicas();
    // Intel desde el modelo 0Eh lleva el TSC a ritmo fijo aunque no lo anuncie
    // como invariante. En los demás (K8 entre ellos) el TSC cambia de ritmo con
    // el estado P, y con él se torcería el reloj del sistema.
    let tsc_fijo = c.tsc_invariante || (&c.fabricante == b"GenuineIntel" && c.familia == 6 && c.modelo >= 0x0E);
    if !tsc_fijo {
        if cpu == 0 {
            crate::aviso!("energía: el TSC de este procesador cambia con la frecuencia, así que no se toca: queda la que dejó el firmware");
        }
        return false;
    }
    if r.control.espacio == ESPACIO_MEMORIA
        && let Err(e) = r.control.leer()
    {
        crate::aviso!("energía: no se pudo mapear el _PCT de la CPU {cpu}: {e:?}");
        return false;
    }
    let mut e =
        EstadosP { control: r.control, mhz: [0; MAX_ESTADOS], valores: [0; MAX_ESTADOS], cantidad: 0, dominio: None };
    for (i, p) in r.estados.iter().take(MAX_ESTADOS).enumerate() {
        (e.mhz[i], e.valores[i]) = (p.mhz, p.control);
        e.cantidad = i + 1;
    }
    e.dominio = procesador::dominio_de_rendimiento(uid)
        .filter(|(_, coordinacion)| *coordinacion != Coordinacion::Hardware)
        .map(|(dominio, _)| dominio);
    LIMITE_P.0[cpu].store(r.limite, Ordering::Relaxed);
    if cpu == 0 {
        for i in 0..e.cantidad {
            crate::info!("energía: estado P{i} de _PSS: {} MHz, control {:#x}", e.mhz[i], e.valores[i]);
        }
    }
    ESTADOS.0[cpu].iniciar(e).is_ok()
}

/// Frecuencias (MHz) de los estados P de la CPU `cpu`, del más rápido al más lento.
pub(super) fn frecuencias(cpu: usize) -> &'static [u32] {
    ESTADOS.de(cpu).and_then(Una::intentar_obtener).map_or(&[], |e| &e.mhz[..e.cantidad])
}

/// Pide el estado `indice` en la CPU que ejecuta. Sirve desde una interrupción.
/// Sin `impulso` se queda fuera el estado de Turbo de Intel, que el firmware
/// anuncia primero con 1 MHz más que el nominal.
pub(super) fn pedir_estado(indice: u32, impulso: bool) {
    let cpu = percpu::indice();
    let Some(e) = ESTADOS.0[cpu].intentar_obtener() else { return };
    PEDIDO_P.0[cpu].store(indice, Ordering::Relaxed);
    // Los que comparten reloj van todos al más rápido que alguno necesita.
    let mut elegido = indice;
    if !impulso && e.cantidad > 1 && e.mhz[0] == e.mhz[1].saturating_add(1) {
        elegido = elegido.max(1);
    }
    if let Some(dominio) = e.dominio {
        for otra in 0..percpu::cantidad() {
            if ESTADOS.0[otra].intentar_obtener().is_some_and(|o| o.dominio == Some(dominio))
                && !crate::tareas::planificador::inactiva(otra)
            {
                elegido = elegido.min(PEDIDO_P.0[otra].load(Ordering::Relaxed));
            }
        }
    }
    let elegido = (elegido.max(LIMITE_P.0[cpu].load(Ordering::Relaxed)) as usize).min(e.cantidad.saturating_sub(1));
    let valor = e.valores[elegido];
    let resultado = if e.control.espacio == ESPACIO_FFH {
        let c = caracteristicas::caracteristicas();
        let (registro, campo) = if c.es_amd() { (PERF_CTL_AMD, 0x7) } else { (PERF_CTL_INTEL, 0xFFFF) };
        match msr::leer_aqui(registro) {
            Some(actual) => {
                let nuevo = actual & !campo | valor & campo;
                // SEGURIDAD: el firmware dio el valor en `_PSS` para el
                // registro de rendimiento de este procesador.
                if nuevo == actual || unsafe { msr::escribir_aqui(registro, nuevo) } { Ok(()) } else { Err(Error::Hardware) }
            }
            None => Err(Error::Hardware),
        }
    } else {
        e.control.escribir(valor)
    };
    if let Err(error) = resultado {
        crate::aviso!("energía: la CPU {cpu} no pudo pasar al estado P{elegido} ({valor:#x}): {error:?}");
    }
}

/// El firmware cambió `_PPC`: se vuelve a leer en todas las CPU. Desde un hilo.
pub(super) fn releer_limites() {
    for datos in percpu::todas() {
        let Some(e) = ESTADOS.de(datos.indice()).and_then(Una::intentar_obtener) else { continue };
        if let Some(limite) = procesador::limite_de_rendimiento(datos.uid_acpi()) {
            let limite = limite.min(e.cantidad.saturating_sub(1) as u32);
            if LIMITE_P.0[datos.indice()].swap(limite, Ordering::Relaxed) != limite {
                crate::info!("energía: el firmware limita la CPU {} al estado P{limite}", datos.indice());
            }
        }
    }
}
