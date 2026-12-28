//! TSC: calibración, sincronía entre CPU, conversión y esperas.
//!
//! La frecuencia se mide contra el HPET (o, si no hay, contra el temporizador
//! PM de ACPI a 3.579545 MHz) en varias ventanas de unos 10 ms con las
//! interrupciones apagadas, y se toma la mediana. Los Intel que anuncian la
//! frecuencia (CPUID 0x15 y 0x16, o MSR en los Atom que no traen HPET) sirven
//! para comprobar esa medida, y para reemplazarla si no hay con qué medir. El desfase de cada CPU contra
//! la de arranque se mide con un protocolo de ida y vuelta entre las dos CPU: la
//! de destino anota su TSC (t1), avisa, la de origen anota el suyo (t2) y
//! responde, y el destino anota otra vez (t3); el desfase es `(t1 + t3)/2 − t2`
//! de la ronda con menor ida y vuelta. Además, en ninguna ronda puede salir
//! t1 > t2 ni t2 > t3: sería la hora retrocediendo de una CPU a la otra, y
//! entonces los programas no leen el TSC. Si supera el umbral se corrige con el
//! MSR TSC_ADJUST cuando existe, y si no se guarda un desfase por CPU que
//! `leer_corregido` resta.
//!
//! Al volver de S3 el TSC de todas las CPU empezó de nuevo: la de arranque lo
//! hace seguir desde lo anotado al dormir (`continuar_desde`) y cada
//! secundaria se alinea con ella por hardware (`sincronizar_al_reanudar`),
//! con TSC_ADJUST o, si no existe, escribiendo IA32_TSC.

use core::arch::asm;
use core::hint::spin_loop;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

use comun::llamadas::Error;

use super::hpet;
use crate::acpi::fadt::{DireccionGenerica, fadt};
use crate::cpu::caracteristicas::caracteristicas;
use crate::cpu::percpu::{MAX_CPUS, PorCpu, indice};
use crate::cpu::registros::{self, escribir_msr, leer_msr, sin_interrupciones};

/// MSR `IA32_TSC_ADJUST`.
const MSR_TSC_ADJUST: u32 = 0x3B;
/// MSR `IA32_TIME_STAMP_COUNTER`: el propio TSC, de lectura y escritura.
const MSR_TSC: u32 = 0x10;
/// Frecuencia del temporizador PM de ACPI.
const FRECUENCIA_PM_HZ: u64 = 3_579_545;
const FEMTOSEGUNDOS_POR_SEGUNDO: u128 = 1_000_000_000_000_000;
const NS_POR_SEGUNDO: u128 = 1_000_000_000;

/// Ventanas de calibración y su duración.
const VENTANAS: usize = 7;
const VENTANA_NS: u64 = 10_000_000;
/// Una ventana que tarda más que esto (en ciclos) está rota: el contador de
/// referencia no avanza. A 10 GHz son 1 s; a 1 GHz, 10 s.
const LIMITE_CICLOS_VENTANA: u64 = 10_000_000_000;
/// Dispersión (en milésimas) a partir de la cual se avisa de una calibración ruidosa.
const DISPERSION_AVISO_MILESIMAS: u128 = 1;
/// Diferencia (en milésimas) entre lo anunciado y lo medido que se avisa.
/// CPUID 0x16 viene redondeado a MHz.
const DIFERENCIA_AVISO_MILESIMAS: u128 = 10;

/// Desfase (en ciclos) por debajo del cual no se corrige ni se desconfía.
pub const UMBRAL_DESFASE: i64 = 256;
/// Rondas de ida y vuelta por medición. Son muchas para que un retroceso entre
/// las dos CPU, si lo hay, se vea en alguna; todas juntas no llegan a 1 ms.
const RONDAS: u64 = 512;
/// Bits de la marca de una ronda que llevan su número.
const BITS_RONDA: u32 = 16;
const _: () = assert!(RONDAS < 1 << BITS_RONDA);
/// Plazo de una sesión de sincronía y de cada espera dentro de ella.
const PLAZO_SESION_NS: u64 = 50_000_000;
/// Correcciones por hardware que intenta una CPU secundaria al volver de S3
/// antes de quedarse con un desfase por software.
const INTENTOS_REANUDACION: u32 = 4;
/// Tras hacer seguir el TSC desde un valor, la lectura siguiente tiene que
/// quedar entre ese valor y este tiempo después.
const TOLERANCIA_CONTINUAR_NS: u64 = 1_000_000;

static FRECUENCIA: AtomicU64 = AtomicU64::new(0);
static INVARIANTE: AtomicBool = AtomicBool::new(false);
/// Se pone en `true` ante cualquier hallazgo que impida a los programas leer el TSC directo.
static NO_CONFIABLE: AtomicBool = AtomicBool::new(false);
static DESFASE_MAXIMO: AtomicU64 = AtomicU64::new(0);
/// La mayor, entre las CPU, de sus menores idas y vueltas (en ciclos).
static IDA_Y_VUELTA_MAXIMA: AtomicU64 = AtomicU64::new(0);
/// Mayor retroceso visto entre una CPU y la de arranque, en ciclos.
static RETROCESO_MAXIMO: AtomicU64 = AtomicU64::new(0);
/// Desfase por software de cada CPU (positivo: su TSC va adelantada).
static DESFASE: PorCpu<AtomicI64> = PorCpu([const { AtomicI64::new(0) }; MAX_CPUS]);

// --- Lectura -------------------------------------------------------------------------

/// Lee el TSC de esta CPU, ordenado respecto de las instrucciones anteriores.
#[inline]
pub fn leer() -> u64 {
    registros::leer_tsc()
}

/// Lee el TSC de esta CPU restándole su desfase por software, para que todas
/// las CPU compartan la misma escala de tiempo.
#[inline]
pub fn leer_corregido() -> u64 {
    leer().wrapping_sub(DESFASE.actual().load(Ordering::Relaxed) as u64)
}

/// Desfase por software de la CPU `cpu` (0 si se corrigió por hardware o no hizo falta).
pub fn desfase_de_cpu(cpu: usize) -> i64 {
    DESFASE.de(cpu).map_or(0, |desfase| desfase.load(Ordering::Relaxed))
}

/// Mayor desfase residual medido, en ciclos.
pub fn desfase_maximo() -> u64 {
    DESFASE_MAXIMO.load(Ordering::Relaxed)
}

/// La mayor, entre las CPU, de sus menores idas y vueltas con la de arranque, en
/// ciclos: la precisión con que se midió el desfase.
pub(super) fn ida_y_vuelta_maxima() -> u64 {
    IDA_Y_VUELTA_MAXIMA.load(Ordering::Relaxed)
}

/// Mayor retroceso visto entre una CPU y la de arranque, en ciclos.
pub(super) fn retroceso_maximo() -> u64 {
    RETROCESO_MAXIMO.load(Ordering::Relaxed)
}

/// Frecuencia del TSC en Hz (0 hasta calibrar).
pub fn frecuencia_tsc() -> u64 {
    FRECUENCIA.load(Ordering::Relaxed)
}

/// Anota si el TSC es invariante (lo decide `caracteristicas` en el arranque).
pub(super) fn fijar_invariante(invariante: bool) {
    INVARIANTE.store(invariante, Ordering::Relaxed);
}

/// `true` si el TSC es invariante.
pub fn invariante() -> bool {
    INVARIANTE.load(Ordering::Relaxed)
}

/// `true` si el TSC es invariante y ninguna comprobación halló un problema.
pub fn sin_incidentes() -> bool {
    invariante() && !NO_CONFIABLE.load(Ordering::Relaxed)
}

/// Convierte una duración en nanosegundos a ciclos de TSC (0 antes de calibrar).
pub fn ns_a_tsc(ns: u64) -> u64 {
    let ciclos = u128::from(ns) * u128::from(frecuencia_tsc()) / NS_POR_SEGUNDO;
    u64::try_from(ciclos).unwrap_or(u64::MAX)
}

/// Calcula `(multiplicador, desplazamiento)` tales que
/// `ns = (ciclos * multiplicador) >> desplazamiento`.
///
/// Se elige el mayor desplazamiento (máxima precisión) con multiplicador menor
/// que 2⁶³: el producto cabe en 128 bits para cualquier cantidad de ciclos de
/// 64 bits, y el resultado cabe en 64 bits durante décadas de encendido.
pub fn calcular_escala(frecuencia_hz: u64) -> Result<(u64, u32), Error> {
    if frecuencia_hz == 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let frecuencia = u128::from(frecuencia_hz);
    let mut desplazamiento = 63u32;
    loop {
        let multiplicador = ((NS_POR_SEGUNDO << desplazamiento) + frecuencia / 2) / frecuencia;
        if multiplicador != 0 && multiplicador < (1u128 << 63) {
            return Ok((multiplicador as u64, desplazamiento));
        }
        if desplazamiento == 0 {
            return Err(Error::FueraDeRango);
        }
        desplazamiento -= 1;
    }
}

// --- Fuente de referencia -----------------------------------------------------------

/// Contador de referencia para calibrar y para esperar antes de tener TSC.
#[derive(Clone, Copy)]
pub(super) enum Fuente {
    Hpet,
    TemporizadorPm { gas: &'static DireccionGenerica, mascara: u64 },
}

impl Fuente {
    /// El HPET si está iniciado; si no, el temporizador PM de la FADT.
    pub(super) fn actual() -> Option<Fuente> {
        if hpet::disponible() {
            return Some(Fuente::Hpet);
        }
        let tabla = fadt()?;
        let gas = tabla.pm_tmr_blk.as_ref()?;
        let mascara = if tabla.temporizador_pm_32_bits() { 0xFFFF_FFFF } else { 0x00FF_FFFF };
        Some(Fuente::TemporizadorPm { gas, mascara })
    }

    pub(super) fn nombre(&self) -> &'static str {
        match self {
            Fuente::Hpet => "HPET",
            Fuente::TemporizadorPm { .. } => "temporizador PM de ACPI",
        }
    }

    pub(super) fn leer(&self) -> u64 {
        match self {
            Fuente::Hpet => hpet::leer_contador(),
            Fuente::TemporizadorPm { gas, mascara } => gas.leer().unwrap_or(0) & mascara,
        }
    }

    pub(super) fn mascara(&self) -> u64 {
        match self {
            Fuente::Hpet => hpet::mascara_contador(),
            Fuente::TemporizadorPm { mascara, .. } => *mascara,
        }
    }

    /// Comprueba que el contador se puede leer y avanza.
    fn verificar_avance(&self) -> Result<(), Error> {
        let inicial = self.leer();
        for _ in 0..200_000 {
            if self.leer() != inicial {
                return Ok(());
            }
            spin_loop();
        }
        Err(Error::Hardware)
    }

    /// Duración de `ticks` en femtosegundos.
    pub(super) fn ticks_a_fs(&self, ticks: u64) -> u128 {
        match self {
            Fuente::Hpet => u128::from(ticks) * u128::from(hpet::periodo_fs()),
            Fuente::TemporizadorPm { .. } => {
                u128::from(ticks) * FEMTOSEGUNDOS_POR_SEGUNDO / u128::from(FRECUENCIA_PM_HZ)
            }
        }
    }

    /// Ticks que dura `ns` nanosegundos, redondeado hacia arriba.
    pub(super) fn ns_a_ticks(&self, ns: u64) -> u64 {
        let ticks = match self {
            Fuente::Hpet => {
                let periodo = u128::from(hpet::periodo_fs().max(1));
                (u128::from(ns) * 1_000_000).div_ceil(periodo)
            }
            Fuente::TemporizadorPm { .. } => (u128::from(ns) * u128::from(FRECUENCIA_PM_HZ)).div_ceil(NS_POR_SEGUNDO),
        };
        u64::try_from(ticks).unwrap_or(u64::MAX)
    }
}

// --- Calibración -----------------------------------------------------------------------

/// (TSC antes, contador de referencia, TSC después).
fn muestra(fuente: &Fuente) -> (u64, u64, u64) {
    let antes = leer();
    let referencia = fuente.leer();
    let despues = leer();
    (antes, referencia, despues)
}

/// Mide la frecuencia del TSC durante una ventana, con interrupciones apagadas.
fn medir_ventana(fuente: &Fuente) -> Result<u64, Error> {
    let ticks_ventana = fuente.ns_a_ticks(VENTANA_NS);
    let mascara = fuente.mascara();
    sin_interrupciones(|| {
        let (a0, r0, b0) = muestra(fuente);
        loop {
            let (a1, r1, b1) = muestra(fuente);
            let transcurrido = r1.wrapping_sub(r0) & mascara;
            if transcurrido >= ticks_ventana {
                // El instante de cada lectura de referencia se toma como el
                // punto medio de los dos TSC que la rodean.
                let t0 = (u128::from(a0) + u128::from(b0)) / 2;
                let t1 = (u128::from(a1) + u128::from(b1)) / 2;
                let duracion_fs = fuente.ticks_a_fs(transcurrido);
                if t1 <= t0 || duracion_fs == 0 {
                    return Err(Error::Hardware);
                }
                let hz = (t1 - t0) * FEMTOSEGUNDOS_POR_SEGUNDO / duracion_fs;
                return u64::try_from(hz).map_err(|_| Error::Hardware);
            }
            if b1.wrapping_sub(a0) > LIMITE_CICLOS_VENTANA {
                return Err(Error::Hardware);
            }
            spin_loop();
        }
    })
}

/// Calibra la frecuencia del TSC y la guarda. Devuelve los Hz.
///
/// Usa el HPET si está iniciado y, si no, el temporizador PM. Si no se pudo
/// medir (no hay ninguno, o no salen tres ventanas válidas) toma la frecuencia
/// que anuncia el procesador; si tampoco la hay, devuelve el error.
pub fn calibrar() -> Result<u64, Error> {
    // En una máquina virtual, lo que anuncia el anfitrión es exacto y medirlo
    // no: cada lectura del HPET emulado sale de ella.
    if let Some(hz) = crate::anfitriones::frecuencia_tsc() {
        FRECUENCIA.store(hz, Ordering::Release);
        return Ok(hz);
    }
    let anunciada = frecuencia_anunciada();
    match (medir(), anunciada) {
        (Ok(hz), Some((anunciados, origen))) => {
            let diferencia = u128::from(hz.abs_diff(anunciados));
            if diferencia * 1000 > u128::from(hz) * DIFERENCIA_AVISO_MILESIMAS {
                crate::aviso!("TSC: el procesador anuncia {} Hz ({}) y se midieron {}; se usa lo medido", anunciados, origen, hz);
            }
            Ok(hz)
        }
        (Ok(hz), None) => Ok(hz),
        (Err(e), Some((hz, origen))) => {
            crate::aviso!("TSC: no se pudo medir ({:?}); se toman los {} Hz que anuncia el procesador ({})", e, hz, origen);
            FRECUENCIA.store(hz, Ordering::Release);
            Ok(hz)
        }
        (Err(e), None) => Err(e),
    }
}

/// La frecuencia del TSC que anuncia un Intel, en Hz, y de dónde sale.
fn frecuencia_anunciada() -> Option<(u64, &'static str)> {
    let c = caracteristicas();
    if !c.es_intel() || c.hipervisor {
        return None;
    }
    if c.hoja_maxima >= 0x15 {
        // TSC = cristal × EBX / EAX; ECX = cristal en Hz (0 si no lo dice).
        let hoja = registros::cpuid(0x15, 0);
        if hoja.eax != 0 && hoja.ebx != 0 {
            let cristal = match (hoja.ecx, c.familia, c.modelo) {
                (0, 6, 0x4E | 0x5E | 0x8E | 0x9E) => 24_000_000,
                (0, 6, 0x5F) => 25_000_000,
                (0, 6, 0x5C) => 19_200_000,
                (hz, _, _) => hz,
            };
            if cristal != 0 {
                return Some((u64::from(cristal) * u64::from(hoja.ebx) / u64::from(hoja.eax), "CPUID 0x15"));
            }
        }
        if c.hoja_maxima >= 0x16 {
            let mhz = registros::cpuid(0x16, 0).eax & 0xFFFF;
            if mhz != 0 {
                return Some((u64::from(mhz) * 1_000_000, "CPUID 0x16"));
            }
        }
    }
    frecuencia_por_msr(c.familia, c.modelo).map(|hz| (hz, "MSR_FSB_FREQ"))
}

/// Los Atom sin CPUID 0x15: bus (MSR_FSB_FREQ, 0xCD) por el multiplicador
/// máximo (MSR_PLATFORM_INFO, 0xCE, bits 15:8). El bus va en fracciones de
/// 100 MHz.
fn frecuencia_por_msr(familia: u32, modelo: u32) -> Option<u64> {
    const SILVERMONT: [(u64, u64); 5] = [(5, 6), (1, 1), (4, 3), (7, 6), (4, 5)];
    const AIRMONT: [(u64, u64); 9] =
        [(5, 6), (1, 1), (4, 3), (7, 6), (4, 5), (14, 15), (9, 10), (8, 9), (7, 8)];
    let (tabla, mascara): (&[(u64, u64)], u64) = match (familia, modelo) {
        (6, 0x37) => (&SILVERMONT, 0x7),
        (6, 0x4C) => (&AIRMONT, 0xF),
        _ => return None,
    };
    let bus = crate::cpu::msr::leer_aqui(0xCD)? & mascara;
    let multiplicador = (crate::cpu::msr::leer_aqui(0xCE)? >> 8) & 0xFF;
    let &(por, entre) = tabla.get(bus as usize)?;
    (multiplicador != 0).then(|| 100_000_000 * por * multiplicador / entre)
}

/// Mide la frecuencia contra el contador de referencia y la guarda.
fn medir() -> Result<u64, Error> {
    let fuente = Fuente::actual().ok_or(Error::NoSoportado)?;
    fuente.verificar_avance()?;
    let mut medidas = [0u64; VENTANAS];
    let mut validas = 0usize;
    for _ in 0..VENTANAS {
        match medir_ventana(&fuente) {
            Ok(hz) => {
                medidas[validas] = hz;
                validas += 1;
            }
            Err(e) => crate::aviso!("TSC: una ventana de calibración falló ({:?})", e),
        }
    }
    if validas < 3 {
        crate::error!("TSC: solo {} ventanas de calibración válidas de {}", validas, VENTANAS);
        return Err(Error::Hardware);
    }
    let medidas = &mut medidas[..validas];
    medidas.sort_unstable();
    let mediana = medidas[validas / 2];
    let dispersion = u128::from(medidas[validas - 1] - medidas[0]);
    if mediana == 0 {
        return Err(Error::Hardware);
    }
    if dispersion * 1000 > u128::from(mediana) * DISPERSION_AVISO_MILESIMAS {
        crate::aviso!(
            "TSC: la calibración es ruidosa: de {} a {} Hz entre ventanas",
            medidas[0],
            medidas[validas - 1]
        );
    }
    FRECUENCIA.store(mediana, Ordering::Release);
    crate::info!(
        "TSC: {} Hz medidos contra el {} ({} ventanas)",
        mediana,
        fuente.nombre(),
        validas
    );
    Ok(mediana)
}

// --- Esperas ---------------------------------------------------------------------------------

/// Espera activa de `ns` nanosegundos, con pausa entre lecturas.
///
/// Con el TSC calibrado usa el TSC; antes usa el contador de referencia (HPET
/// o temporizador PM). Sin ninguna fuente espera de más, nunca de menos:
/// supone un TSC de como máximo 10 GHz. Con un TSC que cambia de velocidad
/// también se usa el contador de referencia.
pub fn esperar_ns(ns: u64) {
    if ns == 0 {
        return;
    }
    let calibrado = frecuencia_tsc() != 0;
    let fuente = if calibrado && invariante() { None } else { Fuente::actual() };
    if calibrado && fuente.is_none() {
        let ciclos = ns_a_tsc(ns).max(1);
        let inicio = leer();
        while leer().wrapping_sub(inicio) < ciclos {
            spin_loop();
        }
        return;
    }
    if let Some(fuente) = fuente {
        // Uno más: el primer tick puede estar por acabar. Se acumula lo
        // avanzado porque la espera puede ser más larga que una vuelta.
        let ticks = fuente.ns_a_ticks(ns).saturating_add(1);
        let mascara = fuente.mascara();
        let mut previo = fuente.leer();
        let mut pasados = 0u64;
        while pasados < ticks {
            spin_loop();
            let ahora = fuente.leer();
            pasados = pasados.saturating_add(ahora.wrapping_sub(previo) & mascara);
            previo = ahora;
        }
        return;
    }
    let ciclos = ns.saturating_mul(10);
    let inicio = leer();
    while leer().wrapping_sub(inicio) < ciclos {
        spin_loop();
    }
}

// --- Sincronía entre CPU -----------------------------------------------------------------------

const SESION_LIBRE: u64 = 0;
const SESION_SOLICITADA: u64 = 1;
const SESION_ACEPTADA: u64 = 2;

/// Estado de la sesión: bits 63:8 = generación, 7:0 = estado.
static SESION: AtomicU64 = AtomicU64::new(0);
static PING: AtomicU64 = AtomicU64::new(0);
static PONG: AtomicU64 = AtomicU64::new(0);
static MARCA_ORIGEN: AtomicU64 = AtomicU64::new(0);

/// Marca de una ronda: distinta en cada ronda de cada sesión.
fn marca_de(generacion: u64, ronda: u64) -> u64 {
    (generacion << BITS_RONDA) | ronda
}

/// Lo que se midió contra la CPU de arranque.
#[derive(Clone, Copy)]
struct Medicion {
    /// En ciclos, positivo si el TSC de esta CPU va adelantado.
    desfase: i64,
    /// Menor ida y vuelta, en ciclos.
    ida_y_vuelta: u64,
    /// Mayor retroceso visto en cualquier ronda, en ciclos (0 = ninguno).
    retroceso: u64,
}

impl Medicion {
    fn supera_umbral(&self) -> bool {
        self.desfase.unsigned_abs() > UMBRAL_DESFASE as u64
    }

    /// Anota la medición con que queda la CPU `yo`. Si sigue sobre el umbral o la
    /// hora retrocedió en alguna ronda, los programas no leen el TSC directo.
    fn anotar(&self, yo: usize) {
        DESFASE_MAXIMO.fetch_max(self.desfase.unsigned_abs(), Ordering::Relaxed);
        IDA_Y_VUELTA_MAXIMA.fetch_max(self.ida_y_vuelta, Ordering::Relaxed);
        RETROCESO_MAXIMO.fetch_max(self.retroceso, Ordering::Relaxed);
        if self.supera_umbral() || self.retroceso != 0 {
            NO_CONFIABLE.store(true, Ordering::Relaxed);
            crate::aviso!(
                "TSC: la CPU {} queda con {} ciclos de desfase (umbral {}), {} de retroceso visto y {} de ida y vuelta: el TSC no se declara confiable",
                yo,
                self.desfase,
                UMBRAL_DESFASE,
                self.retroceso,
                self.ida_y_vuelta
            );
        }
    }
}

/// Lado de origen del protocolo: la CPU de arranque lo llama mientras espera a
/// que cada CPU secundaria termine de iniciarse. Si hay una CPU pidiendo
/// medir su desfase, la atiende y devuelve `true`; si no, devuelve `false` al
/// instante.
pub fn atender_sincronizacion() -> bool {
    let actual = SESION.load(Ordering::Acquire);
    if actual & 0xFF != SESION_SOLICITADA {
        return false;
    }
    let aceptada = (actual & !0xFF) | SESION_ACEPTADA;
    if SESION
        .compare_exchange(actual, aceptada, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    let generacion = actual >> 8;
    let plazo = ns_a_tsc(PLAZO_SESION_NS);
    sin_interrupciones(|| {
        for ronda in 1..=RONDAS {
            let marca = marca_de(generacion, ronda);
            let inicio = leer();
            while PING.load(Ordering::Acquire) != marca {
                if leer().wrapping_sub(inicio) > plazo {
                    // El destino no siguió: él cerrará la sesión por su plazo.
                    return;
                }
                spin_loop();
            }
            MARCA_ORIGEN.store(leer_corregido(), Ordering::Relaxed);
            PONG.store(marca, Ordering::Release);
        }
    });
    true
}

/// Lado de destino: mide el desfase contra la CPU que atienda la sesión.
fn medir_desfase() -> Result<Medicion, Error> {
    let plazo = ns_a_tsc(PLAZO_SESION_NS);
    sin_interrupciones(|| {
        let inicio = leer();
        // 1. Tomar la sesión (solo una a la vez).
        let generacion = loop {
            let actual = SESION.load(Ordering::Acquire);
            if actual & 0xFF == SESION_LIBRE {
                let nuevo = ((actual >> 8).wrapping_add(1) << 8) | SESION_SOLICITADA;
                if SESION
                    .compare_exchange(actual, nuevo, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    break nuevo >> 8;
                }
                continue;
            }
            if leer().wrapping_sub(inicio) > plazo {
                return Err(Error::PlazoVencido);
            }
            spin_loop();
        };
        let solicitada = (generacion << 8) | SESION_SOLICITADA;
        let aceptada = (generacion << 8) | SESION_ACEPTADA;
        let libre = (generacion << 8) | SESION_LIBRE;

        // 2. Esperar a que alguien la acepte.
        loop {
            if SESION.load(Ordering::Acquire) == aceptada {
                break;
            }
            if leer().wrapping_sub(inicio) > plazo {
                if SESION
                    .compare_exchange(solicitada, libre, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    return Err(Error::PlazoVencido);
                }
                // La aceptaron en este mismo instante.
                break;
            }
            spin_loop();
        }

        // 3. Rondas de ida y vuelta; se queda la de menor ida y vuelta.
        let mut medicion = Medicion { desfase: 0, ida_y_vuelta: u64::MAX, retroceso: 0 };
        for ronda in 1..=RONDAS {
            let marca = marca_de(generacion, ronda);
            let t1 = leer_corregido();
            PING.store(marca, Ordering::Release);
            let espera = leer();
            while PONG.load(Ordering::Acquire) != marca {
                if leer().wrapping_sub(espera) > plazo {
                    SESION.store(libre, Ordering::Release);
                    return Err(Error::PlazoVencido);
                }
                spin_loop();
            }
            let t3 = leer_corregido();
            let t2 = MARCA_ORIGEN.load(Ordering::Relaxed);
            // t1 se leyó antes que t2 y t2 antes que t3, de una CPU a otra.
            let retroceso = (t1.wrapping_sub(t2) as i64).max(t2.wrapping_sub(t3) as i64).max(0);
            medicion.retroceso = medicion.retroceso.max(retroceso as u64);
            let ida_y_vuelta = t3.wrapping_sub(t1);
            if ida_y_vuelta < medicion.ida_y_vuelta {
                medicion.ida_y_vuelta = ida_y_vuelta;
                let medio = t1.wrapping_add(ida_y_vuelta / 2);
                medicion.desfase = medio.wrapping_sub(t2) as i64;
            }
        }
        SESION.store(libre, Ordering::Release);
        Ok(medicion)
    })
}

fn medir_o_marcar() -> Result<Medicion, Error> {
    medir_desfase().inspect_err(|_| NO_CONFIABLE.store(true, Ordering::Relaxed))
}

/// Resultado del CPUID: (eax, ebx, ecx, edx).
fn cpuid(hoja: u32, subhoja: u32) -> (u32, u32, u32, u32) {
    let eax: u32;
    let ecx: u32;
    let edx: u32;
    let ebx: u64;
    // SEGURIDAD: CPUID existe en todo x86_64 y no toca memoria ni la pila. RBX
    // está reservado por el compilador, por eso se guarda en otro registro
    // antes y se intercambia después para devolverlo intacto.
    unsafe {
        asm!(
            "mov {guardado:r}, rbx",
            "cpuid",
            "xchg {guardado:r}, rbx",
            guardado = out(reg) ebx,
            inout("eax") hoja => eax,
            inout("ecx") subhoja => ecx,
            out("edx") edx,
            options(nomem, nostack, preserves_flags),
        );
    }
    (eax, ebx as u32, ecx, edx)
}

/// `true` si la CPU tiene el MSR `IA32_TSC_ADJUST` (CPUID 7, EBX bit 1).
fn tiene_tsc_adjust() -> bool {
    let (maxima, _, _, _) = cpuid(0, 0);
    if maxima < 7 {
        return false;
    }
    let (_, ebx, _, _) = cpuid(7, 0);
    ebx & (1 << 1) != 0
}

/// Mide el desfase del TSC de esta CPU contra la de arranque y lo corrige si
/// supera `UMBRAL_DESFASE`; si la hora se ve retroceder entre las dos, el TSC
/// deja de considerarse confiable para los programas. Se llama en cada CPU
/// secundaria, después de calibrar y mientras la CPU de arranque atiende con
/// `atender_sincronizacion`.
///
/// Si la medición no se puede hacer (nadie atiende en 50 ms), devuelve el error
/// y el TSC deja de considerarse confiable para los programas.
pub fn sincronizar_con_arranque() -> Result<(), Error> {
    if frecuencia_tsc() == 0 {
        return Err(Error::EstadoIncorrecto);
    }
    if !invariante() {
        // Sin TSC invariante no hay nada que sincronizar: el reloj usa el HPET.
        return Ok(());
    }
    let yo = indice();
    let mut medicion = medir_o_marcar()?;
    let primero = medicion.desfase;
    if medicion.supera_umbral() {
        if tiene_tsc_adjust() {
            let actual = leer_msr(MSR_TSC_ADJUST);
            // SEGURIDAD: la CPU anuncia IA32_TSC_ADJUST (CPUID 7, EBX bit 1);
            // cambiarlo solo desplaza el TSC de esta CPU, que se está
            // iniciando con las interrupciones apagadas y no tiene ninguna
            // medida del TSC en curso; el desplazamiento la alinea con la de
            // arranque y se mide de nuevo enseguida.
            unsafe { escribir_msr(MSR_TSC_ADJUST, actual.wrapping_sub(primero as u64)) };
            medicion = medir_o_marcar()?;
            crate::info!("TSC: CPU {} corregida con TSC_ADJUST: {} ciclos", yo, primero);
        } else {
            DESFASE.actual().store(primero, Ordering::Relaxed);
            // Los programas no pueden restar un desfase por CPU al leer el TSC.
            NO_CONFIABLE.store(true, Ordering::Relaxed);
            medicion = medir_o_marcar()?;
            crate::aviso!(
                "TSC: la CPU {} va {} ciclos {}; se guarda el desfase por software",
                yo,
                primero.unsigned_abs(),
                if primero > 0 { "adelantada" } else { "atrasada" }
            );
        }
    }
    medicion.anotar(yo);
    Ok(())
}

// --- Vuelta de S3 ----------------------------------------------------------------------------

/// Hace que el TSC de esta CPU siga desde `objetivo`: con TSC_ADJUST si existe
/// (se le suma lo que falta) y si no escribiendo IA32_TSC. La llama el reloj
/// en la CPU de arranque al volver de S3, con las interrupciones apagadas y
/// las demás CPU paradas, para que el TSC que ve el núcleo no retroceda.
///
/// Falla con `EstadoIncorrecto` antes de calibrar y con `Hardware` si después
/// de escribir el TSC no quedó entre `objetivo` y un milisegundo más (la CPU o
/// un hipervisor no dejaron escribirlo entero).
pub(super) fn continuar_desde(objetivo: u64) -> Result<(), Error> {
    if frecuencia_tsc() == 0 {
        return Err(Error::EstadoIncorrecto);
    }
    if tiene_tsc_adjust() {
        let ajuste = leer_msr(MSR_TSC_ADJUST);
        let falta = objetivo.wrapping_sub(leer());
        // SEGURIDAD: la CPU anuncia IA32_TSC_ADJUST; cambiarlo solo desplaza el
        // TSC de esta CPU. Corre con las interrupciones apagadas y las demás
        // CPU paradas, así que nada tiene una medida del TSC en curso, y el
        // valor lo deja en lo anotado al dormir: el TSC no retrocede.
        unsafe { escribir_msr(MSR_TSC_ADJUST, ajuste.wrapping_add(falta)) };
    } else {
        // SEGURIDAD: IA32_TSC existe y se puede escribir en anillo 0 en todo
        // x86_64; escribirlo solo cambia el TSC de esta CPU. Mismas
        // condiciones que con TSC_ADJUST: nada tiene una medida en curso y
        // el valor es lo anotado al dormir.
        unsafe { escribir_msr(MSR_TSC, objetivo) };
    }
    let adelanto = leer().wrapping_sub(objetivo);
    if (adelanto as i64) < 0 || adelanto > ns_a_tsc(TOLERANCIA_CONTINUAR_NS) {
        return Err(Error::Hardware);
    }
    Ok(())
}

/// Alinea el TSC de esta CPU secundaria con el de la de arranque al volver de
/// S3, mientras la de arranque atiende con `atender_sincronizacion`.
///
/// El TSC de esta CPU empezó de nuevo al despertar y la de arranque ya sigue
/// desde lo anotado al dormir: se mide el desfase con el mismo protocolo del
/// arranque y se corrige por hardware, con TSC_ADJUST si existe y si no
/// escribiendo IA32_TSC. Escribir IA32_TSC deja el TSC atrasado en lo que
/// tarda la escritura en surtir efecto; ese sesgo se estima con lo que queda
/// tras cada escritura y se compensa en la siguiente, hasta
/// `INTENTOS_REANUDACION` veces, mientras pase del umbral o la hora se vea
/// retroceder entre las dos CPU. Si aun así queda por encima de
/// `UMBRAL_DESFASE`, se suma al desfase por software (que `leer_corregido`
/// resta) y los programas dejan de leer el TSC directo.
///
/// Se mide y se corrige el TSC corregido: el desfase por software que esta CPU
/// tuviera del arranque se conserva, así su TSC crudo vuelve a la misma
/// relación con el de la de arranque que antes de dormir y no retrocede para
/// nada que lo mida crudo (la vigilancia de los candados).
///
/// Se alinea aunque el TSC no sea invariante: el núcleo mide plazos con el TSC
/// de cada CPU y no debe verlo retroceder. Falla si la medición no se puede
/// hacer (nadie atiende en 50 ms).
pub(super) fn sincronizar_al_reanudar() -> Result<(), Error> {
    if frecuencia_tsc() == 0 {
        return Err(Error::EstadoIncorrecto);
    }
    let yo = indice();
    let con_ajuste = tiene_tsc_adjust();
    let mut medicion = medir_o_marcar()?;
    let inicial = medicion.desfase;
    let mut sesgo = 0i64;
    let mut intentos = 0u32;
    while (medicion.supera_umbral() || medicion.retroceso != 0) && intentos < INTENTOS_REANUDACION {
        let residual = medicion.desfase;
        if con_ajuste {
            let ajuste = leer_msr(MSR_TSC_ADJUST);
            // SEGURIDAD: la CPU anuncia IA32_TSC_ADJUST; cambiarlo solo
            // desplaza el TSC de esta CPU, que vuelve de S3 con las
            // interrupciones apagadas y sin ninguna medida del TSC en curso.
            // Lo lleva hacia el de la de arranque, que va por delante de todo
            // lo que esta CPU vio antes de dormir.
            unsafe { escribir_msr(MSR_TSC_ADJUST, ajuste.wrapping_sub(residual as u64)) };
        } else {
            let valor = leer().wrapping_sub(residual as u64).wrapping_add(sesgo as u64);
            // SEGURIDAD: IA32_TSC se puede escribir en anillo 0 en todo x86_64
            // y escribirlo solo cambia el TSC de esta CPU; mismas condiciones
            // que con TSC_ADJUST.
            unsafe { escribir_msr(MSR_TSC, valor) };
        }
        medicion = medir_o_marcar()?;
        if !con_ajuste {
            sesgo = sesgo.saturating_sub(medicion.desfase);
        }
        intentos += 1;
    }
    let metodo = if con_ajuste { "TSC_ADJUST" } else { "IA32_TSC" };
    if medicion.supera_umbral() {
        DESFASE.actual().fetch_add(medicion.desfase, Ordering::Relaxed);
        // Los programas no pueden restar un desfase por CPU al leer el TSC.
        NO_CONFIABLE.store(true, Ordering::Relaxed);
        let sin_corregir = medicion.desfase;
        medicion = medir_o_marcar()?;
        crate::aviso!(
            "TSC: al volver de S3 la CPU {} quedó a {} ciclos de la de arranque tras {} escrituras de {}; se guarda el desfase por software",
            yo,
            sin_corregir,
            intentos,
            metodo
        );
    } else if intentos > 0 {
        crate::info!(
            "TSC: CPU {} alineada al volver de S3 con {} ({} ciclos de desfase, {} escrituras)",
            yo,
            metodo,
            inicial,
            intentos
        );
    }
    medicion.anotar(yo);
    Ok(())
}
