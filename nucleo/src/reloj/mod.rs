//! Reloj del núcleo: tiempo monotónico, hora de pared y temporizadores.
//!
//! - El tiempo **monotónico** (ns desde que arrancó el reloj, nunca retrocede)
//!   sale del TSC: `ns = ns_base + ((tsc − tsc_base) × multiplicador) >> desplazamiento`.
//!   La escala se publica con un contador de secuencia para leerla sin candado.
//!   Si el TSC no es invariante, el monotónico sale del HPET de 64 bits o, si no
//!   lo hay, del contador de referencia extendido (`respaldo`).
//! - La hora de **pared** es el monotónico más un desplazamiento tomado del RTC
//!   al iniciar (en UTC), con una corrección fina de velocidad opcional.
//! - Los **temporizadores** (`temporizadores`) no usan tic periódico.
//! - La **página de tiempo** (`pagina_tiempo`) deja a los programas leer el
//!   reloj sin entrar al núcleo.
//!
//! Orden de uso: `iniciar()` en la CPU de arranque (después de ACPI y de la
//! memoria), luego `iniciar_cpu()` en cada CPU, la de arranque primero. Para
//! la suspensión a RAM: `suspender()` al dormir, `reanudar()` en la CPU de
//! arranque y `reanudar_cpu()` en cada secundaria al despertar (`suspension`).

pub mod hpet;
pub mod pagina_tiempo;
pub mod relevo;
pub mod rtc;
mod respaldo;
mod suspension;
pub mod temporizadores;
pub mod tsc;

use core::hint::spin_loop;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering, fence};

use comun::llamadas::{Error, Instante};

pub use suspension::{reanudar, reanudar_cpu, suspender};
pub use temporizadores::Temporizador;
pub use tsc::{esperar_ns, frecuencia_tsc, ns_a_tsc};

use crate::cpu::caracteristicas;
use crate::cpu::percpu::{cantidad, indice};
use crate::sinc::Candado;

const NS_POR_SEGUNDO: i64 = 1_000_000_000;
/// Mayor corrección de velocidad de la hora de pared: 500 ppm, como adjtime.
pub const MAX_AJUSTE_PPB: i64 = 500_000;
/// Cada cuánto se incorpora la corrección de velocidad al desplazamiento publicado.
const PERIODO_CONSOLIDACION_NS: i64 = NS_POR_SEGUNDO;
const HOLGURA_CONSOLIDACION_NS: u64 = 100_000_000;

// --- Escala del monotónico --------------------------------------------------------------

/// Parámetros de conversión TSC → ns (los mismos que ve la página de tiempo).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Escala {
    pub tsc_base: u64,
    pub ns_base: i64,
    pub multiplicador: u64,
    pub desplazamiento: u32,
}

static LISTO: AtomicBool = AtomicBool::new(false);
/// `true` si el monotónico sale del TSC; `false` si sale del HPET o del respaldo.
static USAR_TSC: AtomicBool = AtomicBool::new(true);
/// CPU secundarias cuyo TSC ya se verificó.
static CPUS_VERIFICADAS: AtomicUsize = AtomicUsize::new(0);
/// CPU secundarias que ya midieron su TSC al arrancar, hayan podido o no.
static CPUS_MEDIDAS: AtomicUsize = AtomicUsize::new(0);
/// Una CPU a la vez decide si el TSC es confiable: así lo último que queda
/// escrito cuenta todo lo que hallaron las demás.
static DECISION: Candado<()> = Candado::new(());
static CONFIABLE: AtomicBool = AtomicBool::new(false);

static SECUENCIA: AtomicU32 = AtomicU32::new(0);
static TSC_BASE: AtomicU64 = AtomicU64::new(0);
static NS_BASE: AtomicI64 = AtomicI64::new(0);
static MULTIPLICADOR: AtomicU64 = AtomicU64::new(0);
static DESPLAZAMIENTO: AtomicU32 = AtomicU32::new(0);
static ESCRITOR_ESCALA: Candado<()> = Candado::new(());

/// Último valor devuelto mientras el TSC no es confiable entre CPU, para que
/// `monotonico` nunca retroceda.
static ULTIMO_GLOBAL: AtomicI64 = AtomicI64::new(0);

fn guardar_escala(escala: Escala) {
    let _escritor = ESCRITOR_ESCALA.lock();
    let impar = SECUENCIA.load(Ordering::Relaxed).wrapping_add(1) | 1;
    SECUENCIA.store(impar, Ordering::Relaxed);
    fence(Ordering::Release);
    TSC_BASE.store(escala.tsc_base, Ordering::Relaxed);
    NS_BASE.store(escala.ns_base, Ordering::Relaxed);
    MULTIPLICADOR.store(escala.multiplicador, Ordering::Relaxed);
    DESPLAZAMIENTO.store(escala.desplazamiento, Ordering::Relaxed);
    SECUENCIA.store(impar.wrapping_add(1), Ordering::Release);
}

/// La escala vigente, leída sin candado con el contador de secuencia.
pub fn escala_actual() -> Escala {
    loop {
        let antes = SECUENCIA.load(Ordering::Acquire);
        if antes & 1 != 0 {
            spin_loop();
            continue;
        }
        let escala = Escala {
            tsc_base: TSC_BASE.load(Ordering::Relaxed),
            ns_base: NS_BASE.load(Ordering::Relaxed),
            multiplicador: MULTIPLICADOR.load(Ordering::Relaxed),
            desplazamiento: DESPLAZAMIENTO.load(Ordering::Relaxed),
        };
        fence(Ordering::Acquire);
        if SECUENCIA.load(Ordering::Relaxed) == antes {
            return escala;
        }
    }
}

/// Convierte una lectura de TSC en ns desde el arranque del reloj. La
/// diferencia con la base puede ser negativa (una lectura anterior a la base).
fn convertir(escala: &Escala, tsc: u64) -> Instante {
    let diferencia = i128::from(tsc.wrapping_sub(escala.tsc_base) as i64);
    let ns = (diferencia * i128::from(escala.multiplicador)) >> escala.desplazamiento;
    let ns = i64::try_from(ns).unwrap_or(if ns < 0 { i64::MIN } else { i64::MAX });
    escala.ns_base.saturating_add(ns)
}

/// Nanosegundos desde que arrancó el reloj. Nunca retrocede, ni siquiera
/// entre CPU. Devuelve 0 antes de `iniciar`.
pub fn monotonico() -> Instante {
    if !LISTO.load(Ordering::Acquire) {
        return 0;
    }
    if !USAR_TSC.load(Ordering::Relaxed) {
        return sin_tsc();
    }
    let tsc = tsc::leer_corregido();
    let ns = convertir(&escala_actual(), tsc);
    // Con el TSC confiable no hace falta recordar nada: en cada CPU solo avanza,
    // y entre CPU se comprobó que ninguna ve la hora de otra por delante de la
    // suya. Si no lo es, un máximo global.
    if CONFIABLE.load(Ordering::Relaxed) {
        return ns;
    }
    ULTIMO_GLOBAL.fetch_max(ns, Ordering::AcqRel).max(ns)
}

/// Convierte una lectura absoluta de TSC (por ejemplo, la que tomó el cargador)
/// en ns desde el arranque del reloj. Sin corregir el desfase de ninguna CPU.
pub fn instante_de_tsc(tsc: u64) -> Instante {
    convertir(&escala_actual(), tsc)
}

/// Convierte una duración en ciclos de TSC a nanosegundos con la escala vigente
/// (0 antes de calibrar).
pub fn tsc_a_ns(ciclos: u64) -> u64 {
    let escala = escala_actual();
    let ns = (u128::from(ciclos) * u128::from(escala.multiplicador)) >> escala.desplazamiento;
    u64::try_from(ns).unwrap_or(u64::MAX)
}

/// `true` si los programas pueden leer el TSC directamente (el TSC es
/// invariante y todas las CPU verificadas quedaron bajo el umbral de desfase).
pub fn tsc_confiable() -> bool {
    CONFIABLE.load(Ordering::Relaxed)
}

/// El monotónico cuando no sale del TSC.
fn sin_tsc() -> Instante {
    if let Some(ns) = crate::anfitriones::reloj::nanosegundos() {
        // Entre CPU, el reloj del anfitrión puede no ir a la par.
        return ULTIMO_GLOBAL.fetch_max(ns, Ordering::AcqRel).max(ns);
    }
    if respaldo::activo() {
        respaldo::nanosegundos()
    } else {
        i64::try_from(hpet::nanosegundos()).unwrap_or(i64::MAX)
    }
}

/// Decide de dónde sale el monotónico, que ahora vale `ns`. Con una sola CPU en
/// marcha. Devuelve `true` si sale del TSC.
fn elegir_fuente(ns: Instante) -> bool {
    // En una máquina virtual sin TSC invariante, antes el reloj del anfitrión
    // que un contador emulado.
    let del_anfitrion = !tsc::invariante() && crate::anfitriones::reloj::iniciar(ns);
    let usar_tsc = tsc::invariante()
        || (!del_anfitrion && !(hpet::disponible() && hpet::contador_64()) && !respaldo::iniciar(ns));
    USAR_TSC.store(usar_tsc, Ordering::Relaxed);
    usar_tsc
}

fn recalcular_confianza() -> bool {
    let _decision = DECISION.lock();
    let confiable = USAR_TSC.load(Ordering::Relaxed)
        && tsc::sin_incidentes()
        && CPUS_VERIFICADAS.load(Ordering::Relaxed) + 1 >= cantidad();
    CONFIABLE.store(confiable, Ordering::Relaxed);
    confiable
}

// --- Hora de pared ------------------------------------------------------------------------

struct Pared {
    /// pared = monotónico + desplazamiento (en el instante `referencia_ns`).
    desplazamiento_ns: i64,
    referencia_ns: Instante,
    /// Corrección de velocidad en partes por mil millones.
    ppb: i64,
}

impl Pared {
    const NUEVA: Pared = Pared {
        desplazamiento_ns: 0,
        referencia_ns: 0,
        ppb: 0,
    };

    /// Hora de pared (ns desde 1970) correspondiente al monotónico `mono`.
    fn en(&self, mono: Instante) -> i64 {
        let transcurrido = mono.saturating_sub(self.referencia_ns);
        let correccion = i128::from(transcurrido) * i128::from(self.ppb) / i128::from(NS_POR_SEGUNDO);
        let correccion = i64::try_from(correccion).unwrap_or(0);
        mono.saturating_add(self.desplazamiento_ns).saturating_add(correccion)
    }

    /// Incorpora la corrección acumulada al desplazamiento.
    fn consolidar(&mut self, mono: Instante) {
        self.desplazamiento_ns = self.en(mono).saturating_sub(mono);
        self.referencia_ns = mono;
    }
}

static PARED: Candado<Pared> = Candado::new(Pared::NUEVA);
static CONSOLIDAR: Temporizador = Temporizador::new();

/// Escribe en la página de tiempo el estado actual.
fn republicar() {
    let pared = PARED.lock();
    pagina_tiempo::publicar(pared.desplazamiento_ns);
}

/// Hora de pared: ns desde 1970-01-01 00:00:00 UTC.
pub fn pared() -> i64 {
    let mono = monotonico();
    PARED.lock().en(mono)
}

/// Pone la hora de pared (ns desde 1970). No toca el RTC; para eso, `sincronizar_rtc`.
pub fn fijar_pared(ns: i64) -> Result<(), Error> {
    if !LISTO.load(Ordering::Acquire) {
        return Err(Error::EstadoIncorrecto);
    }
    let mono = monotonico();
    let mut pared = PARED.lock();
    pared.desplazamiento_ns = ns.saturating_sub(mono);
    pared.referencia_ns = mono;
    pagina_tiempo::publicar(pared.desplazamiento_ns);
    Ok(())
}

/// Corrige suavemente la velocidad de la hora de pared, sin saltos, como
/// `adjtime`: `ppb` partes por mil millones (positivo la adelanta), entre
/// `-MAX_AJUSTE_PPB` y `MAX_AJUSTE_PPB`. 0 quita la corrección.
///
/// La página de tiempo recibe la corrección una vez por segundo mientras haya una.
pub fn ajustar_pared(ppb: i64) -> Result<(), Error> {
    if !LISTO.load(Ordering::Acquire) {
        return Err(Error::EstadoIncorrecto);
    }
    if !(-MAX_AJUSTE_PPB..=MAX_AJUSTE_PPB).contains(&ppb) {
        return Err(Error::FueraDeRango);
    }
    let mono = monotonico();
    {
        let mut pared = PARED.lock();
        pared.consolidar(mono);
        pared.ppb = ppb;
        pagina_tiempo::publicar(pared.desplazamiento_ns);
    }
    if ppb != 0 && !CONSOLIDAR.armado() {
        CONSOLIDAR.armar(
            mono.saturating_add(PERIODO_CONSOLIDACION_NS),
            HOLGURA_CONSOLIDACION_NS,
            consolidar_pared,
            0,
        );
    }
    Ok(())
}

/// Función del temporizador de consolidación: incorpora la corrección de
/// velocidad al desplazamiento publicado y se vuelve a armar mientras haya corrección.
fn consolidar_pared(_dato: usize) {
    let mono = monotonico();
    let sigue = {
        let mut pared = PARED.lock();
        pared.consolidar(mono);
        pagina_tiempo::publicar(pared.desplazamiento_ns);
        pared.ppb != 0
    };
    if sigue {
        CONSOLIDAR.armar(
            mono.saturating_add(PERIODO_CONSOLIDACION_NS),
            HOLGURA_CONSOLIDACION_NS,
            consolidar_pared,
            0,
        );
    }
}

/// Escribe la hora de pared actual en el RTC (UTC), redondeada al segundo: el
/// chip sigue contando con su propia fase, así que redondear deja el error
/// repartido alrededor de cero y truncar lo dejaría siempre atrasado.
///
/// Se puede llamar desde un hilo: no duerme y cada candado (el de la hora y el
/// del CMOS) se toma por separado, con las interrupciones apagadas.
pub fn sincronizar_rtc() -> Result<(), Error> {
    if !LISTO.load(Ordering::Acquire) {
        return Err(Error::EstadoIncorrecto);
    }
    rtc::fijar(pared().saturating_add(NS_POR_SEGUNDO / 2).div_euclid(NS_POR_SEGUNDO))
}

// --- Inicio ----------------------------------------------------------------------------------

/// Instante (TSC, ns del HPET) tomado a la vez, para empalmar el TSC con el
/// tiempo desde que arrancó el HPET. Sin HPET, el reloj arranca en 0 ahora.
fn anclar() -> (u64, i64) {
    if hpet::disponible() {
        let antes = tsc::leer();
        let ns = hpet::nanosegundos();
        let despues = tsc::leer();
        let medio = antes.wrapping_add(despues.wrapping_sub(antes) / 2);
        (medio, i64::try_from(ns).unwrap_or(i64::MAX))
    } else {
        (tsc::leer(), 0)
    }
}

/// Inicia el reloj en la CPU de arranque, después de ACPI y de la memoria:
/// el HPET, la calibración del TSC, la escala del monotónico, la hora de pared
/// (leída del RTC) y la página de tiempo.
///
/// Sin HPET ni temporizador PM no hay con qué calibrar y devuelve `NoSoportado`.
pub fn iniciar() -> Result<(), Error> {
    if LISTO.load(Ordering::Acquire) {
        return Err(Error::YaExiste);
    }
    if let Err(e) = hpet::iniciar() {
        crate::aviso!("reloj: HPET no disponible ({:?}); se usa el temporizador PM de ACPI", e);
    }
    let invariante = caracteristicas::tsc_invariante();
    tsc::fijar_invariante(invariante);
    let frecuencia = tsc::calibrar()?;
    let (multiplicador, desplazamiento) = tsc::calcular_escala(frecuencia)?;
    let (tsc_base, ns_base) = anclar();
    guardar_escala(Escala {
        tsc_base,
        ns_base,
        multiplicador,
        desplazamiento,
    });

    let usar_tsc = elegir_fuente(ns_base);
    if !invariante {
        crate::aviso!(
            "reloj: el TSC no es invariante; el monotónico sale del {}",
            match tsc::Fuente::actual() {
                Some(fuente) if !usar_tsc => fuente.nombre(),
                _ => "TSC de todos modos (no hay otro contador)",
            }
        );
    }
    LISTO.store(true, Ordering::Release);

    // Hora de pared desde el RTC (resolución de un segundo).
    match rtc::segundos_desde_1970() {
        Ok(segundos) => {
            let ns = segundos.saturating_mul(NS_POR_SEGUNDO);
            let mono = monotonico();
            let mut pared = PARED.lock();
            pared.desplazamiento_ns = ns.saturating_sub(mono);
            pared.referencia_ns = mono;
        }
        Err(e) => crate::aviso!("reloj: no se pudo leer el RTC ({:?}); la hora de pared parte de 1970", e),
    }

    pagina_tiempo::iniciar()?;
    recalcular_confianza();
    republicar();

    let ahora = rtc::desde_segundos(pared().div_euclid(NS_POR_SEGUNDO));
    crate::info!(
        "reloj: TSC a {} Hz (multiplicador {:#x}, desplazamiento {}); hora UTC {:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        frecuencia,
        multiplicador,
        desplazamiento,
        ahora.anio,
        ahora.mes,
        ahora.dia,
        ahora.hora,
        ahora.minuto,
        ahora.segundo
    );
    Ok(())
}

/// Inicia el reloj en la CPU actual. La CPU de arranque (índice 0) calibra el
/// temporizador del APIC contra el TSC; las demás reutilizan ese valor y miden
/// el desfase de su TSC contra el de la de arranque, que mientras tanto debe
/// estar llamando a `atender_sincronizacion_tsc`.
///
/// Debe llamarse con el APIC local ya iniciado (`cpu::apic::iniciar_local`).
pub fn iniciar_cpu() -> Result<(), Error> {
    if !LISTO.load(Ordering::Acquire) {
        return Err(Error::EstadoIncorrecto);
    }
    if indice() != 0 {
        match tsc::sincronizar_con_arranque() {
            Ok(()) => {
                CPUS_VERIFICADAS.fetch_add(1, Ordering::Relaxed);
            }
            Err(e) => crate::aviso!(
                "reloj: no se pudo medir el desfase del TSC de la CPU {} ({:?}); el TSC no se declara confiable",
                indice(),
                e
            ),
        }
        CPUS_MEDIDAS.fetch_add(1, Ordering::Release);
    }
    crate::anfitriones::iniciar_cpu();
    let resultado = temporizadores::iniciar_cpu();
    if resultado.is_ok() {
        respaldo::vigilar();
    }
    recalcular_confianza();
    republicar();
    resultado
}

/// Lado de origen de la medición del desfase del TSC. La CPU de arranque lo
/// llama una y otra vez mientras espera a que las demás terminen de
/// iniciarse. Devuelve `true` si atendió a alguna.
pub fn atender_sincronizacion_tsc() -> bool {
    tsc::atender_sincronizacion()
}

/// CPU secundarias que ya midieron su TSC al arrancar, hayan podido o no.
pub fn cpus_medidas() -> usize {
    CPUS_MEDIDAS.load(Ordering::Acquire)
}

/// Decide si los programas leen el TSC directo, con todas las CPU ya arrancadas,
/// y registra el resultado con los números de los que sale.
pub fn declarar_tsc() {
    let confiable = recalcular_confianza();
    republicar();
    crate::info!(
        "reloj: el TSC {} confiable para los programas: {}, {} de {} CPU secundarias medidas bien, desfase máximo {} ciclos (umbral {}), \
         retroceso máximo {}, ida y vuelta de hasta {}",
        if confiable { "es" } else { "NO es" },
        if tsc::invariante() { "invariante" } else { "no invariante" },
        CPUS_VERIFICADAS.load(Ordering::Relaxed),
        cantidad().saturating_sub(1),
        tsc::desfase_maximo(),
        tsc::UMBRAL_DESFASE,
        tsc::retroceso_maximo(),
        tsc::ida_y_vuelta_maxima()
    );
}
