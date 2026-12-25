//! Frecuencia del procesador: gobernador propio por CPU e impulso (boost), y
//! la forma de pedirla que tenga cada procesador.
//!
//! [I-013](../../../docs/investigacion/externa/I-013.md), sección 3;
//! [I-062](../../../docs/investigacion/externa/I-062.md), sección 2.
//!
//! # Control
//! - **CPPC** (CPUID 0x80000008 EBX bit 27): se activa con `CPPC_ENABLE` = 1
//!   en cada CPU y se pide con `CPPC_REQ` (máximo 7:0, mínimo 15:8, deseado
//!   23:16, preferencia de energía 31:24). Las capacidades (`CPPC_CAP1`) se
//!   leen por CPU: el «más alto» cambia de un núcleo a otro.
//! - **Estados P** (AMD familia 10h en adelante con HwPstate): se pide el
//!   índice en `PStateCtl`; las definiciones dan la frecuencia (familias 17h
//!   y 19h: 200 MHz × FID / DID).
//! - **HWP** y **SpeedStep** en Intel (`intel`), **CPPC de ACPI** (`_CPC`) y
//!   **estados P de ACPI** (`_PSS`) donde no hay registros propios (`acpi`).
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

mod acpi;
mod intel;

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

use comun::llamadas::{Error, PoliticaFrecuencia};

use crate::acpi::aml::{self, EntradaCpc};
use crate::cpu::caracteristicas::{self, Caracteristicas};
use crate::cpu::percpu::{self, MAX_CPUS, PorCpu};
use crate::cpu::registros::{self, cpuid};
use crate::reloj::Temporizador;
use crate::sinc::{Candado, Una};
use crate::tareas::topologia;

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

/// Con qué se le pide la frecuencia a este procesador.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Medio {
    Ninguno,
    /// CPPC por los MSR de AMD.
    CppcAmd,
    /// Estados P por los MSR de AMD.
    EstadosAmd,
    /// HWP de Intel.
    Hwp,
    /// Razones de Intel por `PERF_CTL`.
    SpeedStep,
    /// CPPC por los registros de `_CPC`.
    CppcAcpi,
    /// Estados P de `_PSS`.
    EstadosAcpi,
}

static MEDIO: AtomicU8 = AtomicU8::new(Medio::Ninguno as u8);
/// Tope de rendimiento de cada CPU por calor, en porcentaje del suyo.
static TECHO: PorCpu<AtomicU8> = PorCpu([const { AtomicU8::new(100) }; MAX_CPUS]);
static IMPULSO_DISPONIBLE: AtomicBool = AtomicBool::new(false);
static MODO: AtomicU32 = AtomicU32::new(MODO_EQUILIBRADO);
static VALOR: AtomicU32 = AtomicU32::new(0);
static PREFERENCIA: AtomicU32 = AtomicU32::new(PREFERENCIA_INICIAL);
/// Frecuencias de `_CPC` (MHz, 0 si el firmware no las da).
static FRECUENCIA_MINIMA_MHZ: AtomicU32 = AtomicU32::new(0);
static FRECUENCIA_NOMINAL_MHZ: AtomicU32 = AtomicU32::new(0);
/// kHz por unidad de rendimiento de la CPU de arranque, en Intel (0: no aplica).
static KHZ_POR_UNIDAD: AtomicU32 = AtomicU32::new(0);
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
    /// `Capacidades` de esta CPU, empacadas (0 si no se maneja por escala).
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

/// Capacidades de una CPU en su escala de rendimiento (16 bits cada una).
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

    fn empacar(&self) -> u64 {
        let campo = |v: u32| u64::from(v.min(0xFFFF));
        campo(self.mas_bajo) | campo(self.no_lineal) << 16 | campo(self.nominal) << 32 | campo(self.mas_alto) << 48
    }

    fn desempacar(v: u64) -> Capacidades {
        let campo = |bit: u32| ((v >> bit) & 0xFFFF) as u32;
        Capacidades { mas_bajo: campo(0), no_lineal: campo(16), nominal: campo(32), mas_alto: campo(48) }
    }

    /// Tope según el impulso.
    fn tope(&self, impulso: bool) -> u32 {
        if impulso { self.mas_alto } else { self.nominal.min(self.mas_alto) }
    }
}

fn medio() -> Medio {
    match MEDIO.load(Ordering::Relaxed) {
        1 => Medio::CppcAmd,
        2 => Medio::EstadosAmd,
        3 => Medio::Hwp,
        4 => Medio::SpeedStep,
        5 => Medio::CppcAcpi,
        6 => Medio::EstadosAcpi,
        _ => Medio::Ninguno,
    }
}

/// La forma de control que ve el usuario: por escala de rendimiento o por
/// índice de estado P.
fn control() -> u32 {
    match medio() {
        Medio::Ninguno => CONTROL_NINGUNO,
        Medio::CppcAmd | Medio::Hwp | Medio::SpeedStep | Medio::CppcAcpi => CONTROL_CPPC,
        Medio::EstadosAmd | Medio::EstadosAcpi => CONTROL_ESTADOS_P,
    }
}

/// Frecuencias (MHz, 0 = desconocida) de los estados P de la CPU `cpu`.
fn estados_p(cpu: usize) -> &'static [u32] {
    match medio() {
        Medio::EstadosAmd => ESTADOS_P.intentar_obtener().map_or(&[], |t| &t.mhz[..t.cantidad]),
        Medio::EstadosAcpi => acpi::frecuencias(cpu),
        _ => &[],
    }
}

/// Baja `valor` al tope por calor de la CPU `cpu`.
fn con_techo(cpu: usize, valor: u32) -> u32 {
    match TECHO.0[cpu].load(Ordering::Relaxed) {
        100 => valor,
        techo => (u64::from(valor) * u64::from(techo) / 100) as u32,
    }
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

/// Elige con qué se maneja la frecuencia, de lo más fino a lo más grueso.
fn elegir(c: &Caracteristicas, hw_pstate: bool) -> Medio {
    if c.es_amd() && c.cppc {
        return Medio::CppcAmd;
    }
    if intel::hay_hwp(c) {
        return Medio::Hwp;
    }
    if intel::capacidades_speedstep(c).is_some() {
        return Medio::SpeedStep;
    }
    let es_intel = &c.fabricante == b"GenuineIntel";
    if !es_intel && preparar_cppc_acpi() {
        return Medio::CppcAcpi;
    }
    // En las familias 10h a 16h `_PSS` trae la frecuencia de cada estado, que
    // en sus registros depende del modelo.
    let propios = c.es_amd() && c.familia >= 0x10 && hw_pstate;
    if !(propios && c.familia >= 0x17) && percpu::todas().filter(|d| acpi::preparar_estados(d.indice(), d.uid_acpi())).count() > 0
    {
        return Medio::EstadosAcpi;
    }
    if propios {
        let tabla = leer_tabla_estados_p(c.familia);
        if tabla.cantidad > 0 {
            for i in 0..tabla.cantidad {
                crate::info!("energía: estado P{}: {} MHz", i, tabla.mhz[i]);
            }
            let _ = ESTADOS_P.iniciar(tabla);
            return Medio::EstadosAmd;
        }
        crate::aviso!("energía: la CPU anuncia estados P pero ninguna definición es válida");
    }
    Medio::Ninguno
}

/// Prepara `_CPC` en todas las CPU: o sirve en todas o no se usa.
fn preparar_cppc_acpi() -> bool {
    let mut alguna = false;
    for datos in percpu::todas() {
        let Some(cpc) = aml::cppc(datos.uid_acpi()) else { return false };
        match acpi::preparar_cppc(datos.indice(), &cpc) {
            Ok(c) => CPUS.0[datos.indice()].capacidades.store(c.empacar(), Ordering::Relaxed),
            Err(e) => {
                crate::aviso!("energía: el _CPC de la CPU {} no se puede usar: {e:?}", datos.indice());
                return false;
            }
        }
        alguna = true;
    }
    alguna
}

/// Detecta la forma de control (en la CPU de arranque, con AML listo). No
/// toca ningún MSR de control: eso lo hace `iniciar_en_esta_cpu` en cada CPU.
pub fn iniciar() {
    let c = caracteristicas::caracteristicas();
    let ext7 = if c.hoja_extendida_maxima >= 0x8000_0007 { cpuid(0x8000_0007, 0).edx } else { 0 };
    let hw_pstate = ext7 & (1 << 7) != 0;
    IMPULSO_DISPONIBLE.store(c.es_amd() && ext7 & (1 << 9) != 0, Ordering::Relaxed);

    let medio = elegir(c, hw_pstate);
    MEDIO.store(medio as u8, Ordering::Relaxed);
    let khz = match medio {
        Medio::Hwp => intel::khz_por_unidad_hwp(c),
        Medio::SpeedStep => intel::khz_por_razon(),
        _ => 0,
    };
    KHZ_POR_UNIDAD.store(khz, Ordering::Relaxed);

    if let Some(datos) = percpu::de(0)
        && let Some(cpc) = aml::cppc(datos.uid_acpi())
    {
        FRECUENCIA_MINIMA_MHZ.store(entero_cpc(&cpc.frecuencia_minima), Ordering::Relaxed);
        FRECUENCIA_NOMINAL_MHZ.store(entero_cpc(&cpc.frecuencia_nominal), Ordering::Relaxed);
    }
    crate::info!(
        "energía: frecuencia por {}, impulso {}",
        match medio {
            Medio::CppcAmd => "CPPC",
            Medio::EstadosAmd => "estados P",
            Medio::Hwp => "HWP",
            Medio::SpeedStep => "SpeedStep",
            Medio::CppcAcpi => "CPPC de ACPI",
            Medio::EstadosAcpi => "estados P de ACPI",
            Medio::Ninguno => "nada (el firmware decide)",
        },
        if IMPULSO_DISPONIBLE.load(Ordering::Relaxed) || matches!(medio, Medio::Hwp | Medio::SpeedStep) { "controlable" } else { "no controlable" }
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

/// El estado P más rápido que deja el tope por calor de la CPU `cpu`.
fn primer_estado(cpu: usize) -> u32 {
    let techo = TECHO.0[cpu].load(Ordering::Relaxed);
    if techo == 100 {
        return 0;
    }
    let mhz = estados_p(cpu);
    let ultimo = mhz.len().saturating_sub(1);
    let rapido = u64::from(mhz.first().copied().unwrap_or(0));
    if rapido == 0 {
        // Sin frecuencias, por rango.
        return (ultimo * usize::from(100 - techo.min(100))).div_ceil(100) as u32;
    }
    mhz.iter().position(|&f| u64::from(f) * 100 <= rapido * u64::from(techo)).unwrap_or(ultimo) as u32
}

/// Escribe en los MSR de esta CPU lo que corresponde a la política con
/// `pedido` como lo último que pidió el gobernador.
fn escribir_politica(cpu: &Cpu, pedido: u32) {
    let indice = percpu::indice();
    let modo = MODO.load(Ordering::Relaxed);
    let valor = VALOR.load(Ordering::Relaxed);
    let preferencia = PREFERENCIA.load(Ordering::Relaxed);
    match control() {
        CONTROL_CPPC => {
            let c = Capacidades::desempacar(cpu.capacidades.load(Ordering::Relaxed));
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
            let maximo = con_techo(indice, maximo).max(c.mas_bajo);
            let (minimo, deseado) = (minimo.min(maximo), deseado.min(maximo));
            match medio() {
                Medio::Hwp => {
                    // Dentro del rango elige el procesador, que ve la carga
                    // mucho más seguido que este gobernador; lo que el gobernador
                    // calcula es el piso, y así un trabajo que despierta no
                    // arranca lento. En ahorro no hay piso.
                    let piso = if modo == MODO_AHORRO { minimo } else { deseado };
                    intel::pedir_hwp(piso, maximo, if modo == MODO_FIJA { deseado } else { 0 }, preferencia);
                }
                Medio::SpeedStep => intel::pedir_razon(deseado.max(c.mas_bajo), impulso, preferencia),
                Medio::CppcAcpi => acpi::pedir_cppc(minimo, maximo, deseado, preferencia),
                _ => escribir_cppc(minimo, maximo, deseado, preferencia),
            }
        }
        CONTROL_ESTADOS_P => {
            let impulso = impulso_de(modo, valor, None);
            escribir_impulso(impulso);
            let estado = match modo {
                MODO_RENDIMIENTO => 0,
                MODO_FIJA => valor,
                _ => pedido,
            };
            let estado = estado.max(primer_estado(indice));
            if medio() == Medio::EstadosAcpi {
                // Fijar el estado de Turbo es pedirlo.
                acpi::pedir_estado(estado, impulso || modo == MODO_FIJA);
            } else {
                escribir_estado_p(estado);
            }
        }
        _ => {}
    }
}

/// Primer pedido del gobernador: arranca alto (subir es inmediato, bajar es lento).
fn pedido_inicial(cpu: &Cpu) -> u32 {
    match control() {
        CONTROL_CPPC => {
            let c = Capacidades::desempacar(cpu.capacidades.load(Ordering::Relaxed));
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
    if !cpu.iniciada.load(Ordering::Acquire) {
        return;
    }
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
    let capacidades = match medio() {
        Medio::CppcAmd => {
            activar_cppc();
            Some(Capacidades::de(registros::leer_msr(CPPC_CAP1)))
        }
        Medio::Hwp => intel::encender_hwp(),
        Medio::SpeedStep => intel::capacidades_speedstep(caracteristicas::caracteristicas()),
        // `iniciar` ya las dejó puestas.
        Medio::CppcAcpi => Some(Capacidades::desempacar(cpu.capacidades.load(Ordering::Relaxed))),
        Medio::EstadosAmd => None,
        Medio::EstadosAcpi if !acpi::frecuencias(indice).is_empty() => None,
        _ => {
            crate::aviso!("energía: la CPU {indice} no tiene estados P en ACPI; queda como la dejó el firmware");
            cpu.iniciada.store(false, Ordering::Release);
            return;
        }
    };
    if let Some(c) = capacidades {
        cpu.capacidades.store(c.empacar(), Ordering::Relaxed);
        if indice == 0 {
            crate::info!(
                "energía: CPPC: más bajo {}, no lineal {}, nominal {}, más alto {}",
                c.mas_bajo,
                c.no_lineal,
                c.nominal,
                c.mas_alto
            );
        }
    } else if control() == CONTROL_CPPC {
        crate::error!("energía: la CPU {indice} no dio sus capacidades; su frecuencia queda como la dejó el firmware");
        cpu.iniciada.store(false, Ordering::Release);
        return;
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
    match medio() {
        Medio::CppcAmd => activar_cppc(),
        Medio::Hwp => {
            let _ = intel::encender_hwp();
        }
        Medio::CppcAcpi => acpi::olvidar_pedido(),
        _ => {}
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
            let c = Capacidades::desempacar(cpu.capacidades.load(Ordering::Relaxed));
            let alto = c.tope(modo == MODO_EQUILIBRADO);
            let objetivo = if util == 0 {
                c.mas_bajo
            } else {
                (escalar(alto, util, margen).min(u64::from(alto)) as u32).max(c.no_lineal.min(alto))
            };
            suavizar(actual, objetivo)
        }
        CONTROL_ESTADOS_P => {
            let mhz = estados_p(indice);
            let cantidad = mhz.len();
            if cantidad == 0 {
                cpu.armado.store(false, Ordering::Release);
                return;
            }
            let ultimo = (cantidad - 1) as u32;
            // Capacidad de cada estado: su frecuencia o, si no se conoce, su rango.
            let capacidad = |i: usize| if mhz[i] != 0 { mhz[i] } else { (cantidad - i) as u32 };
            let objetivo = if util == 0 {
                ultimo
            } else {
                let necesario = escalar(capacidad(0), util, margen);
                (0..cantidad).rev().find(|&i| u64::from(capacidad(i)) >= necesario).unwrap_or(0) as u32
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

// --- Lo que cambia con la máquina en marcha -------------------------------------------------

/// Publica al planificador cuánto rinde cada núcleo donde no todos son iguales.
/// Desde un hilo, con todas las CPU iniciadas.
pub(super) fn publicar_capacidades() {
    let c = caracteristicas::caracteristicas();
    if control() != CONTROL_CPPC {
        return;
    }
    let alto = |cpu: usize| Capacidades::desempacar(CPUS.0[cpu].capacidades.load(Ordering::Relaxed)).mas_alto;
    let cantidad = percpu::cantidad();
    let mejor = (0..cantidad).map(alto).max().unwrap_or(0);
    if mejor == 0 || (0..cantidad).all(|cpu| alto(cpu) == mejor) {
        return;
    }
    // Híbridos: Intel, CPUID 7 EDX bit 15; AMD, 0x80000026 EAX bit 30.
    let hibrido = if c.es_amd() {
        c.hoja_extendida_maxima >= 0x8000_0026 && cpuid(0x8000_0026, 0).eax & (1 << 30) != 0
    } else {
        c.hoja_maxima >= 7 && cpuid(7, 0).edx & (1 << 15) != 0
    };
    if hibrido {
        for cpu in 0..cantidad {
            topologia::fijar_capacidad(cpu, (u64::from(alto(cpu)) * 1024 / u64::from(mejor)) as u32);
        }
        crate::info!("energía: los núcleos rinden distinto; el planificador usa la capacidad de cada uno");
        return;
    }
    // Iguales por dentro, pero unos llegan más alto. En AMD importa cuando hay
    // varias cachés de último nivel; con una sola, quien reparte el calor es el
    // propio procesador y no se cambia el reparto.
    let varias_caches = topologia::de(0).is_some_and(|uno| {
        (1..cantidad).any(|cpu| topologia::de(cpu).is_some_and(|otro| otro.cache != uno.cache))
    });
    if intel::hay_nucleos_preferidos() || (c.es_amd() && varias_caches) {
        for cpu in 0..cantidad {
            topologia::fijar_preferencia(cpu, alto(cpu));
        }
        crate::info!("energía: hay núcleos preferidos; el planificador los usa primero");
    }
}

/// Pide los avisos del procesador, con el vector térmico de esta CPU ya puesto.
pub(super) fn encender_avisos_en_esta_cpu() {
    if medio() == Medio::Hwp {
        intel::encender_avisos_hwp();
    }
}

/// Hubo una interrupción térmica en esta CPU: si las capacidades cambiaron, se
/// toman las nuevas.
pub(super) fn al_aviso_del_procesador() {
    if medio() != Medio::Hwp {
        return;
    }
    if let Some(c) = intel::atender_aviso_hwp() {
        let cpu = &CPUS.0[percpu::indice()];
        cpu.capacidades.store(c.empacar(), Ordering::Relaxed);
        if cpu.iniciada.load(Ordering::Acquire) {
            escribir_politica(cpu, cpu.pedido.load(Ordering::Relaxed));
        }
    }
}

/// El firmware cambió el límite de estados P (`_PPC`). Desde un hilo.
pub(super) fn al_cambiar_limite() {
    if medio() == Medio::EstadosAcpi {
        acpi::releer_limites();
        crate::cpu::ipi::llamar_en_todas(aplicar_remota, 0, true);
    }
}

/// Limita todas las CPU a `porcentaje` (1..=100) de su rendimiento, por calor.
/// Desde un hilo. `false` si la frecuencia no se maneja.
pub(super) fn fijar_techo(porcentaje: u8) -> bool {
    if control() == CONTROL_NINGUNO {
        return false;
    }
    let porcentaje = porcentaje.clamp(1, 100);
    let mut cambio = false;
    for cpu in 0..percpu::cantidad() {
        cambio |= TECHO.0[cpu].swap(porcentaje, Ordering::Relaxed) != porcentaje;
    }
    if cambio {
        crate::cpu::ipi::llamar_en_todas(aplicar_remota, 0, true);
    }
    true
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
            let c = Capacidades::desempacar(CPUS.0[0].capacidades.load(Ordering::Relaxed));
            if nueva.valor < c.mas_bajo || nueva.valor > c.mas_alto {
                return Err(Error::FueraDeRango);
            }
        }
        CONTROL_ESTADOS_P if nueva.modo == MODO_FIJA => {
            if nueva.valor as usize >= estados_p(0).len() {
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
            let c = Capacidades::desempacar(CPUS.0[0].capacidades.load(Ordering::Relaxed));
            let khz = KHZ_POR_UNIDAD.load(Ordering::Relaxed);
            if khz != 0 {
                let mhz = |rendimiento: u32| (u64::from(rendimiento) * u64::from(khz) / 1000) as u32;
                return (CONTROL_CPPC, mhz(c.mas_bajo), mhz(c.nominal), mhz(c.mas_alto));
            }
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
        CONTROL_ESTADOS_P => match estados_p(0) {
            [unico] => (CONTROL_ESTADOS_P, *unico, *unico, *unico),
            [rapido, .., lento] => (CONTROL_ESTADOS_P, *lento, *rapido, *rapido),
            [] => (CONTROL_ESTADOS_P, 0, 0, 0),
        },
        _ => (CONTROL_NINGUNO, 0, 0, 0),
    }
}

/// Lo último que pidió el gobernador en la CPU `cpu`.
pub fn pedido(cpu: usize) -> u32 {
    CPUS.de(cpu).map_or(0, |c| c.pedido.load(Ordering::Relaxed))
}
