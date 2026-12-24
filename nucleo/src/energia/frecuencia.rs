//! Frecuencia del procesador: CPPC por MSR o, si no hay, estados P de AMD;
//! gobernador propio por CPU e impulso (boost).
//!
//! [I-013](../../../docs/investigacion/externa/I-013.md), sección 3.
//!
//! # Control
//! - **CPPC** (CPUID 0x80000008 EBX bit 27): se activa con `CPPC_ENABLE` = 1
//!   en cada CPU y se pide con `CPPC_REQ` (máximo 7:0, mínimo 15:8, deseado
//!   23:16, preferencia de energía 31:24). Las capacidades (`CPPC_CAP1`) se
//!   leen por CPU: el «más alto» cambia de un núcleo a otro.
//! - **Estados P** (AMD familia 10h en adelante con HwPstate): se pide el
//!   índice en `PStateCtl`; las definiciones dan la frecuencia (familias 17h
//!   y 19h: 200 MHz × FID / DID).
//! - El impulso se apaga con `HWCR.CpbDis` (bit 25) en cada CPU.
//!
//! # Política (`PoliticaFrecuencia` de la interfaz)
//! - 0, equilibrado: gobernador con margen de 5/4 sobre la utilización,
//!   entre el «más bajo no lineal» y el más alto, con impulso.
//! - 1, rendimiento: mínimo, deseado y máximo en el más alto, con impulso.
//! - 2, ahorro: gobernador sin margen, tope en el nominal, sin impulso.
//! - 3, fija: el valor pedido (escala CPPC o índice de estado P); con CPPC el
//!   impulso queda encendido solo si el valor pasa del nominal.
//! La preferencia de energía (EPP) es la que pide el programa, en todos los modos.
//!
//! # Gobernador
//! Un temporizador por CPU cada 1 ms (con 1 ms de holgura) lee
//! `tareas::planificador::utilizacion(cpu)` (0..=1024) y pide
//! `deseado = alto × util × margen / 1024`. Sube de inmediato y baja de a
//! un octavo de la distancia por vuelta. Si al vencer la CPU está ociosa, no se
//! rearma y queda lo último pedido: una CPU dormida no se despierta por esto.
//! Lo vuelve a armar `tareas` cuando la CPU deja su hilo inactivo por otro; una
//! interrupción que no da trabajo a nadie no lo arma.

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

use comun::llamadas::{Error, PoliticaFrecuencia};

use crate::acpi::aml::{self, EntradaCpc};
use crate::cpu::caracteristicas;
use crate::cpu::percpu::{self, MAX_CPUS, PorCpu};
use crate::cpu::registros::{self, cpuid};
use crate::reloj::Temporizador;
use crate::sinc::{Candado, Una};

// MSR.
const HWCR: u32 = 0xC001_0015;
const HWCR_CPB_DIS: u64 = 1 << 25;
const PSTATE_LIMITE: u32 = 0xC001_0061;
const PSTATE_CONTROL: u32 = 0xC001_0062;
const PSTATE_DEFINICION: u32 = 0xC001_0064;
const CPPC_CAP1: u32 = 0xC001_02B0;
const CPPC_ENABLE: u32 = 0xC001_02B1;
const CPPC_REQ: u32 = 0xC001_02B3;

/// Estados P que puede definir el procesador.
const MAX_ESTADOS_P: usize = 8;
const PSTATE_VALIDO: u64 = 1 << 63;

/// Modos de `PoliticaFrecuencia::modo`.
pub const MODO_EQUILIBRADO: u32 = 0;
pub const MODO_RENDIMIENTO: u32 = 1;
pub const MODO_AHORRO: u32 = 2;
pub const MODO_FIJA: u32 = 3;

/// Formas de control (los valores de `InfoEnergia::control_frecuencia`).
pub const CONTROL_NINGUNO: u32 = 0;
pub const CONTROL_CPPC: u32 = 1;
pub const CONTROL_ESTADOS_P: u32 = 2;

/// Preferencia de energía al arrancar (la que usa hoy la máquina, I-013).
const PREFERENCIA_INICIAL: u32 = 128;

const PERIODO_NS: i64 = 1_000_000;
const HOLGURA_NS: u64 = 1_000_000;
/// Escala de la utilización que da `tareas`.
const UTILIZACION_MAXIMA: u64 = 1024;

static CONTROL: AtomicU8 = AtomicU8::new(CONTROL_NINGUNO as u8);
static IMPULSO_DISPONIBLE: AtomicBool = AtomicBool::new(false);
static MODO: AtomicU32 = AtomicU32::new(MODO_EQUILIBRADO);
static VALOR: AtomicU32 = AtomicU32::new(0);
static PREFERENCIA: AtomicU32 = AtomicU32::new(PREFERENCIA_INICIAL);
/// Frecuencias de `_CPC` (MHz, 0 si el firmware no las da).
static FRECUENCIA_MINIMA_MHZ: AtomicU32 = AtomicU32::new(0);
static FRECUENCIA_NOMINAL_MHZ: AtomicU32 = AtomicU32::new(0);
/// Serializa los cambios de política.
static CAMBIO: Candado<()> = Candado::new(());

/// Estados P: frecuencia de cada uno (0 = desconocida), del más rápido al más lento.
struct TablaEstadosP {
    mhz: [u32; MAX_ESTADOS_P],
    cantidad: usize,
}

static ESTADOS_P: Una<TablaEstadosP> = Una::new();

/// Estado de frecuencia de una CPU.
struct Cpu {
    temporizador: Temporizador,
    /// El temporizador está armado o su función corre.
    armado: AtomicBool,
    /// `CPPC_CAP1` de esta CPU (0 sin CPPC).
    capacidades: AtomicU64,
    /// Lo último pedido: rendimiento CPPC o índice de estado P.
    pedido: AtomicU32,
    iniciada: AtomicBool,
}

impl Cpu {
    const NUEVA: Cpu = Cpu {
        temporizador: Temporizador::new(),
        armado: AtomicBool::new(false),
        capacidades: AtomicU64::new(0),
        pedido: AtomicU32::new(0),
        iniciada: AtomicBool::new(false),
    };
}

static CPUS: PorCpu<Cpu> = PorCpu([const { Cpu::NUEVA }; MAX_CPUS]);

/// Capacidades CPPC de una CPU.
#[derive(Clone, Copy, Debug)]
struct Capacidades {
    mas_bajo: u32,
    no_lineal: u32,
    nominal: u32,
    mas_alto: u32,
}

impl Capacidades {
    fn de(cap1: u64) -> Capacidades {
        Capacidades {
            mas_bajo: (cap1 & 0xFF) as u32,
            no_lineal: ((cap1 >> 8) & 0xFF) as u32,
            nominal: ((cap1 >> 16) & 0xFF) as u32,
            mas_alto: ((cap1 >> 24) & 0xFF) as u32,
        }
    }

    /// Tope según el impulso.
    fn tope(&self, impulso: bool) -> u32 {
        if impulso { self.mas_alto } else { self.nominal.min(self.mas_alto) }
    }
}

fn control() -> u32 {
    u32::from(CONTROL.load(Ordering::Relaxed))
}

fn gobernado(modo: u32) -> bool {
    modo == MODO_EQUILIBRADO || modo == MODO_AHORRO
}

/// Si el impulso queda encendido con esta política.
fn impulso_de(modo: u32, valor: u32, capacidades: Option<Capacidades>) -> bool {
    match modo {
        MODO_EQUILIBRADO | MODO_RENDIMIENTO => true,
        MODO_FIJA => capacidades.is_some_and(|c| valor > c.nominal),
        _ => false,
    }
}

fn leer_tabla_estados_p(familia: u32) -> TablaEstadosP {
    let mut tabla = TablaEstadosP { mhz: [0; MAX_ESTADOS_P], cantidad: 0 };
    let maximo = ((registros::leer_msr(PSTATE_LIMITE) >> 4) & 0b111) as usize;
    for i in 0..=maximo.min(MAX_ESTADOS_P - 1) {
        let definicion = registros::leer_msr(PSTATE_DEFINICION + i as u32);
        if definicion & PSTATE_VALIDO == 0 {
            break;
        }
        tabla.mhz[i] = if familia >= 0x17 {
            let fid = (definicion & 0xFF) as u32;
            let did = ((definicion >> 8) & 0x3F) as u32;
            200 * fid / did.max(1)
        } else {
            0
        };
        tabla.cantidad = i + 1;
    }
    tabla
}

fn entero_cpc(entrada: &EntradaCpc) -> u32 {
    match entrada {
        EntradaCpc::Entero(v) => u32::try_from(*v).unwrap_or(0),
        _ => 0,
    }
}

/// Detecta la forma de control (en la CPU de arranque, con AML listo). No
/// toca ningún MSR de control: eso lo hace `iniciar_en_esta_cpu` en cada CPU.
pub fn iniciar() {
    let c = caracteristicas::caracteristicas();
    let ext7 = if c.hoja_extendida_maxima >= 0x8000_0007 { cpuid(0x8000_0007, 0).edx } else { 0 };
    let hw_pstate = ext7 & (1 << 7) != 0;
    IMPULSO_DISPONIBLE.store(c.es_amd() && ext7 & (1 << 9) != 0, Ordering::Relaxed);

    let forma = if c.es_amd() && c.cppc {
        CONTROL_CPPC
    } else if c.es_amd() && c.familia >= 0x10 && hw_pstate {
        let tabla = leer_tabla_estados_p(c.familia);
        if tabla.cantidad > 0 {
            for i in 0..tabla.cantidad {
                crate::info!("energía: estado P{}: {} MHz", i, tabla.mhz[i]);
            }
            let _ = ESTADOS_P.iniciar(tabla);
            CONTROL_ESTADOS_P
        } else {
            crate::aviso!("energía: la CPU anuncia estados P pero ninguna definición es válida");
            CONTROL_NINGUNO
        }
    } else {
        CONTROL_NINGUNO
    };
    CONTROL.store(forma as u8, Ordering::Relaxed);

    if let Some(datos) = percpu::de(0)
        && let Some(cpc) = aml::cppc(datos.uid_acpi())
    {
        FRECUENCIA_MINIMA_MHZ.store(entero_cpc(&cpc.frecuencia_minima), Ordering::Relaxed);
        FRECUENCIA_NOMINAL_MHZ.store(entero_cpc(&cpc.frecuencia_nominal), Ordering::Relaxed);
    }
    crate::info!(
        "energía: frecuencia por {}, impulso {}",
        match forma {
            CONTROL_CPPC => "CPPC",
            CONTROL_ESTADOS_P => "estados P",
            _ => "nada (el firmware decide)",
        },
        if IMPULSO_DISPONIBLE.load(Ordering::Relaxed) { "controlable" } else { "no controlable" }
    );
}

// --- Escritura en esta CPU ---------------------------------------------------------------

fn escribir_impulso(activo: bool) {
    if !IMPULSO_DISPONIBLE.load(Ordering::Relaxed) {
        return;
    }
    let actual = registros::leer_msr(HWCR);
    let nuevo = if activo { actual & !HWCR_CPB_DIS } else { actual | HWCR_CPB_DIS };
    if nuevo != actual {
        // SEGURIDAD: HWCR existe en AMD; solo cambia CpbDis, que la CPU anuncia (CPB).
        unsafe { registros::escribir_msr(HWCR, nuevo) };
    }
}

fn escribir_cppc(minimo: u32, maximo: u32, deseado: u32, preferencia: u32) {
    let actual = registros::leer_msr(CPPC_REQ);
    let campos = u64::from(maximo.min(255))
        | (u64::from(minimo.min(255)) << 8)
        | (u64::from(deseado.min(255)) << 16)
        | (u64::from(preferencia.min(255)) << 24);
    let nuevo = (actual & !0xFFFF_FFFF) | campos;
    if nuevo != actual {
        // SEGURIDAD: CPPC_REQ existe (CPUID anuncia CPPC); los cuatro campos
        // son de 8 bits y lo reservado se conserva.
        unsafe { registros::escribir_msr(CPPC_REQ, nuevo) };
    }
}

fn escribir_estado_p(indice: u32) {
    // SEGURIDAD: PStateCtl existe (HwPstate); el índice es de un estado válido
    // de la tabla leída al iniciar.
    unsafe { registros::escribir_msr(PSTATE_CONTROL, u64::from(indice)) };
}

/// Escribe en los MSR de esta CPU lo que corresponde a la política con
/// `pedido` como lo último que pidió el gobernador.
fn escribir_politica(cpu: &Cpu, pedido: u32) {
    let modo = MODO.load(Ordering::Relaxed);
    let valor = VALOR.load(Ordering::Relaxed);
    let preferencia = PREFERENCIA.load(Ordering::Relaxed);
    match control() {
        CONTROL_CPPC => {
            let c = Capacidades::de(cpu.capacidades.load(Ordering::Relaxed));
            let impulso = impulso_de(modo, valor, Some(c));
            escribir_impulso(impulso);
            let (minimo, maximo, deseado) = match modo {
                MODO_RENDIMIENTO => {
                    let t = c.tope(true);
                    (t, t, t)
                }
                MODO_FIJA => (valor, valor, valor),
                MODO_AHORRO => (c.mas_bajo, c.tope(false), pedido),
                _ => (c.mas_bajo, c.tope(impulso), pedido),
            };
            escribir_cppc(minimo, maximo, deseado, preferencia);
        }
        CONTROL_ESTADOS_P => {
            escribir_impulso(impulso_de(modo, valor, None));
            let indice = match modo {
                MODO_RENDIMIENTO => 0,
                MODO_FIJA => valor,
                _ => pedido,
            };
            escribir_estado_p(indice);
        }
        _ => {}
    }
}

/// Primer pedido del gobernador: arranca alto (subir es inmediato, bajar es lento).
fn pedido_inicial(cpu: &Cpu) -> u32 {
    match control() {
        CONTROL_CPPC => {
            let c = Capacidades::de(cpu.capacidades.load(Ordering::Relaxed));
            c.tope(MODO.load(Ordering::Relaxed) == MODO_EQUILIBRADO)
        }
        _ => 0,
    }
}

fn armar(cpu: &Cpu) {
    if !cpu.armado.swap(true, Ordering::AcqRel) {
        let plazo = crate::reloj::monotonico().saturating_add(PERIODO_NS);
        cpu.temporizador.armar(plazo, HOLGURA_NS, evaluar, 0);
    }
}

/// Aplica la política vigente en esta CPU y arma o detiene el gobernador.
/// Interrupciones apagadas (llamada remota o `iniciar_en_esta_cpu`).
fn aplicar_en_esta_cpu() {
    let cpu = &CPUS.0[percpu::indice()];
    let modo = MODO.load(Ordering::Relaxed);
    if gobernado(modo) {
        let pedido = pedido_inicial(cpu);
        cpu.pedido.store(pedido, Ordering::Relaxed);
        escribir_politica(cpu, pedido);
        armar(cpu);
    } else {
        let _ = cpu.temporizador.cancelar();
        cpu.armado.store(false, Ordering::Release);
        escribir_politica(cpu, cpu.pedido.load(Ordering::Relaxed));
    }
}

fn aplicar_remota(_dato: usize) {
    aplicar_en_esta_cpu();
}

/// Inicia la frecuencia en esta CPU: activa CPPC, lee sus capacidades y
/// aplica la política. Interrupciones apagadas. Repetirla no hace nada.
pub fn iniciar_en_esta_cpu() {
    let indice = percpu::indice();
    let cpu = &CPUS.0[indice];
    if cpu.iniciada.swap(true, Ordering::AcqRel) || control() == CONTROL_NINGUNO {
        return;
    }
    if control() == CONTROL_CPPC {
        activar_cppc();
        let cap1 = registros::leer_msr(CPPC_CAP1);
        cpu.capacidades.store(cap1, Ordering::Relaxed);
        let c = Capacidades::de(cap1);
        if indice == 0 {
            crate::info!(
                "energía: CPPC: más bajo {}, no lineal {}, nominal {}, más alto {}",
                c.mas_bajo,
                c.no_lineal,
                c.nominal,
                c.mas_alto
            );
        }
    }
    aplicar_en_esta_cpu();
}

fn activar_cppc() {
    if registros::leer_msr(CPPC_ENABLE) & 1 == 0 {
        // SEGURIDAD: CPPC_ENABLE existe (CPUID anuncia CPPC); escribir 1 lo activa.
        unsafe { registros::escribir_msr(CPPC_ENABLE, 1) };
    }
}

/// Vuelve a dejar los MSR de frecuencia de esta CPU como estaban, tras S3
/// (la CPU despierta con CPPC apagado y HWCR del firmware). No toca el
/// temporizador: su cola sobrevive en memoria.
pub fn reaplicar_en_esta_cpu() {
    let cpu = &CPUS.0[percpu::indice()];
    if !cpu.iniciada.load(Ordering::Acquire) {
        return;
    }
    if control() == CONTROL_CPPC {
        activar_cppc();
    }
    escribir_politica(cpu, cpu.pedido.load(Ordering::Relaxed));
}

// --- Gobernador ---------------------------------------------------------------------------

/// Baja de a un octavo de la distancia; sube de una.
fn suavizar(actual: u32, objetivo: u32) -> u32 {
    if objetivo >= actual {
        objetivo
    } else {
        actual - ((actual - objetivo) / 8).max(1)
    }
}

/// `capacidad × util × margen / 1024`, redondeado hacia arriba (margen en cuartos).
fn escalar(capacidad: u32, util: u32, margen_cuartos: u64) -> u64 {
    (u64::from(capacidad) * u64::from(util) * margen_cuartos).div_ceil(UTILIZACION_MAXIMA * 4)
}

/// Función del temporizador del gobernador; corre en su CPU.
fn evaluar(_dato: usize) {
    let indice = percpu::indice();
    let cpu = &CPUS.0[indice];
    let modo = MODO.load(Ordering::Relaxed);
    if !gobernado(modo) {
        cpu.armado.store(false, Ordering::Release);
        return;
    }
    let util = crate::tareas::planificador::utilizacion(indice).min(UTILIZACION_MAXIMA as u32);
    let margen = if modo == MODO_AHORRO { 4 } else { 5 };
    let actual = cpu.pedido.load(Ordering::Relaxed);
    let nuevo = match control() {
        CONTROL_CPPC => {
            let c = Capacidades::de(cpu.capacidades.load(Ordering::Relaxed));
            let alto = c.tope(modo == MODO_EQUILIBRADO);
            let objetivo = if util == 0 {
                c.mas_bajo
            } else {
                (escalar(alto, util, margen).min(u64::from(alto)) as u32).max(c.no_lineal.min(alto))
            };
            suavizar(actual, objetivo)
        }
        CONTROL_ESTADOS_P => {
            let Some(tabla) = ESTADOS_P.intentar_obtener() else {
                cpu.armado.store(false, Ordering::Release);
                return;
            };
            let ultimo = (tabla.cantidad - 1) as u32;
            // Capacidad de cada estado: su frecuencia o, si no se conoce, su rango.
            let capacidad = |i: usize| if tabla.mhz[i] != 0 { tabla.mhz[i] } else { (tabla.cantidad - i) as u32 };
            let objetivo = if util == 0 {
                ultimo
            } else {
                let necesario = escalar(capacidad(0), util, margen);
                (0..tabla.cantidad).rev().find(|&i| u64::from(capacidad(i)) >= necesario).unwrap_or(0) as u32
            };
            // Índice mayor = más lento: subir de velocidad es inmediato; bajar, de a un estado.
            if objetivo <= actual { objetivo } else { actual + 1 }
        }
        _ => {
            cpu.armado.store(false, Ordering::Release);
            return;
        }
    };
    if nuevo != actual {
        cpu.pedido.store(nuevo, Ordering::Relaxed);
        escribir_politica(cpu, nuevo);
    }
    if crate::tareas::planificador::inactiva(indice) {
        cpu.armado.store(false, Ordering::Release);
    } else {
        let plazo = crate::reloj::monotonico().saturating_add(PERIODO_NS);
        cpu.temporizador.armar(plazo, HOLGURA_NS, evaluar, 0);
    }
}

/// La CPU deja su hilo inactivo por otro (interrupciones apagadas, sin
/// candados): si el gobernador se durmió, se vuelve a armar.
pub fn al_empezar_trabajo() {
    if control() == CONTROL_NINGUNO || !gobernado(MODO.load(Ordering::Relaxed)) {
        return;
    }
    let cpu = &CPUS.0[percpu::indice()];
    if cpu.iniciada.load(Ordering::Acquire) {
        armar(cpu);
    }
}

// --- Política e información ----------------------------------------------------------------

/// La política vigente.
pub fn politica() -> PoliticaFrecuencia {
    PoliticaFrecuencia {
        modo: MODO.load(Ordering::Relaxed),
        valor: VALOR.load(Ordering::Relaxed),
        preferencia: PREFERENCIA.load(Ordering::Relaxed),
        _relleno: 0,
    }
}

/// Fija la política y la aplica en todas las CPU en línea.
pub fn fijar_politica(nueva: PoliticaFrecuencia) -> Result<(), Error> {
    if nueva.modo > MODO_FIJA || nueva.preferencia > 255 {
        return Err(Error::ArgumentoInvalido);
    }
    match control() {
        CONTROL_NINGUNO => return Err(Error::NoSoportado),
        CONTROL_CPPC if nueva.modo == MODO_FIJA => {
            let c = Capacidades::de(CPUS.0[0].capacidades.load(Ordering::Relaxed));
            if nueva.valor < c.mas_bajo || nueva.valor > c.mas_alto {
                return Err(Error::FueraDeRango);
            }
        }
        CONTROL_ESTADOS_P if nueva.modo == MODO_FIJA => {
            let cantidad = ESTADOS_P.intentar_obtener().map_or(0, |t| t.cantidad);
            if nueva.valor as usize >= cantidad {
                return Err(Error::FueraDeRango);
            }
        }
        _ => {}
    }
    {
        let _cambio = CAMBIO.lock();
        MODO.store(nueva.modo, Ordering::Relaxed);
        VALOR.store(nueva.valor, Ordering::Relaxed);
        PREFERENCIA.store(nueva.preferencia, Ordering::Relaxed);
    }
    crate::cpu::ipi::llamar_en_todas(aplicar_remota, 0, true);
    crate::info!(
        "energía: política de frecuencia: modo {}, valor {}, preferencia {}",
        nueva.modo,
        nueva.valor,
        nueva.preferencia
    );
    Ok(())
}

/// `(control, mínima, nominal, máxima)` en MHz (0 si no se sabe).
pub fn resumen() -> (u32, u32, u32, u32) {
    match control() {
        CONTROL_CPPC => {
            let c = Capacidades::de(CPUS.0[0].capacidades.load(Ordering::Relaxed));
            let mut nominal_mhz = FRECUENCIA_NOMINAL_MHZ.load(Ordering::Relaxed);
            if nominal_mhz == 0 {
                // En Zen el TSC corre a la frecuencia nominal (I-013).
                nominal_mhz = (crate::reloj::frecuencia_tsc() / 1_000_000) as u32;
            }
            let escala = |rendimiento: u32| {
                if c.nominal == 0 { 0 } else { (u64::from(nominal_mhz) * u64::from(rendimiento) / u64::from(c.nominal)) as u32 }
            };
            let mut minima = FRECUENCIA_MINIMA_MHZ.load(Ordering::Relaxed);
            if minima == 0 {
                minima = escala(c.mas_bajo);
            }
            (CONTROL_CPPC, minima, nominal_mhz, escala(c.mas_alto))
        }
        CONTROL_ESTADOS_P => match ESTADOS_P.intentar_obtener() {
            Some(t) => (CONTROL_ESTADOS_P, t.mhz[t.cantidad - 1], t.mhz[0], t.mhz[0]),
            None => (CONTROL_ESTADOS_P, 0, 0, 0),
        },
        _ => (CONTROL_NINGUNO, 0, 0, 0),
    }
}

/// Lo último que pidió el gobernador en la CPU `cpu`.
pub fn pedido(cpu: usize) -> u32 {
    CPUS.de(cpu).map_or(0, |c| c.pedido.load(Ordering::Relaxed))
}
