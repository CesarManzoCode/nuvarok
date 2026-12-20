//! Prueba de los puntos de parada sin detener la máquina (`DepuradorProbar`).
//!
//! En la CPU que llama, con las interrupciones apagadas: un `int3` al inicio
//! de `blanco` (se dispara, se pasa por encima con un paso y se vuelve a
//! poner, en cada llamada), un punto de hardware de ejecución sobre la misma
//! función, uno de escritura sobre `DATO` y un paso a paso sobre una
//! secuencia fija de instrucciones. Los manejadores de #BP y #DB cuentan cada
//! disparo y siguen; al final todo vuelve como estaba (byte original y
//! registros de depuración). Funciona con o sin la opción `depurador`.

use core::arch::asm;
use core::hint::black_box;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

use comun::llamadas::{Error, PruebaDepurador};

use crate::consola;
use crate::cpu::MarcoInterrupcion;
use crate::cpu::percpu::{MAX_CPUS, PorCpu};
use crate::cpu::registros::{self, rflags};

use super::puntos::{self, INT3, TipoHardware};

/// Llamadas a `blanco` con cada punto puesto.
const LLAMADAS: u32 = 3;
/// Escrituras sobre `DATO`.
const ESCRITURAS: u32 = 3;
/// Pasos que atrapa como mínimo la secuencia de `pasos`: ocho `nop`, `pushfq`
/// y `and` (el `popfq` que apaga TF puede atraparse o no).
const PASOS_ESPERADOS: u32 = 10;

const NADA: u8 = 0;
const SOFTWARE: u8 = 1;
const EJECUCION: u8 = 2;
const ESCRITURA: u8 = 3;
const PASOS: u8 = 4;

struct Estado {
    fase: AtomicU8,
    direccion: AtomicU64,
    original: AtomicU8,
    ranura: AtomicU8,
    /// Hay que volver a poner el `int3` cuando termine el paso.
    reinsertar: AtomicBool,
    /// TF e IF antes del paso por encima del `int3`.
    banderas: AtomicU64,
    disparos: AtomicU32,
}

impl Estado {
    const NUEVO: Estado = Estado {
        fase: AtomicU8::new(NADA),
        direccion: AtomicU64::new(0),
        original: AtomicU8::new(0),
        ranura: AtomicU8::new(0),
        reinsertar: AtomicBool::new(false),
        banderas: AtomicU64::new(0),
        disparos: AtomicU32::new(0),
    };
}

static ESTADOS: PorCpu<Estado> = PorCpu([const { Estado::NUEVO }; MAX_CPUS]);

/// Dato vigilado por el punto de escritura.
static DATO: AtomicU64 = AtomicU64::new(0);

/// La función sobre la que se ponen los puntos.
#[inline(never)]
fn blanco(x: u64) -> u64 {
    black_box(x).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(17) ^ 0x5A5A
}

/// Corre la prueba en esta CPU y devuelve lo que vio.
pub fn probar() -> Result<PruebaDepurador, Error> {
    let mut r = PruebaDepurador {
        modo: super::modo(),
        serie: u32::from(consola::serie_presente()),
        llamadas: LLAMADAS,
        escrituras: ESCRITURAS,
        pasos_esperados: PASOS_ESPERADOS,
        ranura: u32::MAX,
        ..PruebaDepurador::default()
    };
    let interrupciones = registros::apagar_interrupciones();
    let estado = ESTADOS.actual();
    if estado.fase.load(Ordering::Acquire) != NADA {
        registros::restaurar_interrupciones(interrupciones);
        return Err(Error::Ocupado);
    }
    let funcion = black_box(blanco as fn(u64) -> u64);
    let direccion = funcion as usize as u64;
    let esperado = (1..=u64::from(LLAMADAS)).fold(0u64, |suma, i| suma.wrapping_add(funcion(i)));
    r.resultado_esperado = esperado.wrapping_mul(2);

    // 1. Punto de software.
    let mut suma = 0u64;
    if let Some(original) = puntos::cambiar_byte(direccion, INT3) {
        estado.direccion.store(direccion, Ordering::Relaxed);
        estado.original.store(original, Ordering::Relaxed);
        estado.disparos.store(0, Ordering::Relaxed);
        estado.fase.store(SOFTWARE, Ordering::Release);
        for i in 1..=u64::from(LLAMADAS) {
            suma = suma.wrapping_add(funcion(i));
        }
        estado.fase.store(NADA, Ordering::Release);
        r.disparos_software = estado.disparos.load(Ordering::Relaxed);
        let _ = puntos::cambiar_byte(direccion, original);
        let mut ahora = [0u8; 1];
        r.restaurado = u32::from(
            crate::fallos::leer_memoria_nucleo(direccion, &mut ahora) == 1 && ahora[0] == original,
        );
    }

    // 2 y 3. Puntos de hardware en una ranura que el depurador no use.
    let ocupadas = puntos::hardware_activos();
    if let Some(ranura) = (0..puntos::MAX_HARDWARE).find(|r| ocupadas & (1 << r) == 0) {
        r.ranura = ranura as u32;
        estado.ranura.store(ranura as u8, Ordering::Relaxed);
        let dr7_antes = puntos::leer_dr7();
        let direcciones_antes = puntos::leer_direcciones();

        armar(ranura, direccion, TipoHardware::Ejecucion, 1, &direcciones_antes);
        estado.disparos.store(0, Ordering::Relaxed);
        estado.fase.store(EJECUCION, Ordering::Release);
        for i in 1..=u64::from(LLAMADAS) {
            suma = suma.wrapping_add(funcion(i));
        }
        estado.fase.store(NADA, Ordering::Release);
        r.disparos_ejecucion = estado.disparos.load(Ordering::Relaxed);

        armar(ranura, DATO.as_ptr() as u64, TipoHardware::Escritura, 8, &direcciones_antes);
        estado.disparos.store(0, Ordering::Relaxed);
        estado.fase.store(ESCRITURA, Ordering::Release);
        for i in 0..u64::from(ESCRITURAS) {
            DATO.store(black_box(i), Ordering::SeqCst);
        }
        estado.fase.store(NADA, Ordering::Release);
        r.disparos_escritura = estado.disparos.load(Ordering::Relaxed);

        puntos::escribir_dr7(puntos::DR7_LIMPIO);
        puntos::escribir_direcciones(&direcciones_antes);
        puntos::limpiar_dr6();
        puntos::escribir_dr7(dr7_antes);
    }
    r.resultado_con_puntos = suma;

    // 4. Paso a paso.
    estado.disparos.store(0, Ordering::Relaxed);
    estado.fase.store(PASOS, Ordering::Release);
    pasos();
    estado.fase.store(NADA, Ordering::Release);
    r.pasos = estado.disparos.load(Ordering::Relaxed);

    registros::restaurar_interrupciones(interrupciones);
    Ok(r)
}

/// Deja en esta CPU un único punto de hardware armado: el de la prueba.
fn armar(ranura: usize, direccion: u64, tipo: TipoHardware, largo: u8, base: &[u64; 4]) {
    let mut direcciones = *base;
    direcciones[ranura] = direccion;
    puntos::escribir_dr7(puntos::DR7_LIMPIO);
    puntos::escribir_direcciones(&direcciones);
    puntos::limpiar_dr6();
    puntos::escribir_dr7(puntos::DR7_LIMPIO | puntos::dr7_de(ranura, tipo, largo));
}

/// Enciende TF, ejecuta una secuencia fija y lo apaga.
#[inline(never)]
fn pasos() {
    // SEGURIDAD: solo cambia TF de RFLAGS en esta CPU (con las interrupciones
    // apagadas) y ejecuta `nop`; cada paso lo atiende `atender_db`, que
    // vuelve sin tocar nada. `pushfq`/`popfq` usan la pila propia, que en el
    // núcleo no tiene zona roja.
    unsafe {
        asm!(
            "pushfq",
            "or qword ptr [rsp], 0x100",
            "popfq",
            "nop",
            "nop",
            "nop",
            "nop",
            "nop",
            "nop",
            "nop",
            "nop",
            "pushfq",
            "and qword ptr [rsp], -0x101",
            "popfq",
        );
    }
}

/// #BP de la prueba en esta CPU: cuenta y pasa por encima del `int3`.
pub(super) fn atender_bp(yo: usize, direccion: u64, marco: &mut MarcoInterrupcion) -> bool {
    let Some(estado) = ESTADOS.de(yo) else {
        return false;
    };
    if estado.fase.load(Ordering::Acquire) != SOFTWARE || estado.direccion.load(Ordering::Relaxed) != direccion {
        return false;
    }
    estado.disparos.fetch_add(1, Ordering::Relaxed);
    let _ = puntos::cambiar_byte(direccion, estado.original.load(Ordering::Relaxed));
    crate::cpu::pila_sombra::cambiar_rip_de_marco(marco, direccion);
    estado.banderas.store(marco.rflags & (rflags::TF | rflags::IF), Ordering::Relaxed);
    marco.rflags = (marco.rflags | rflags::TF) & !rflags::IF;
    estado.reinsertar.store(true, Ordering::Release);
    true
}

/// #DB de la prueba en esta CPU.
pub(super) fn atender_db(yo: usize, dr6: u64, marco: &mut MarcoInterrupcion) -> bool {
    let Some(estado) = ESTADOS.de(yo) else {
        return false;
    };
    let fase = estado.fase.load(Ordering::Acquire);
    if fase == NADA && !estado.reinsertar.load(Ordering::Acquire) {
        return false;
    }
    if dr6 & puntos::DR6_PASO != 0 {
        if estado.reinsertar.swap(false, Ordering::AcqRel) {
            let _ = puntos::cambiar_byte(estado.direccion.load(Ordering::Relaxed), INT3);
            let banderas = estado.banderas.load(Ordering::Relaxed);
            marco.rflags = (marco.rflags & !(rflags::TF | rflags::IF)) | (banderas & (rflags::TF | rflags::IF));
            return true;
        }
        if fase == PASOS {
            estado.disparos.fetch_add(1, Ordering::Relaxed);
            return true;
        }
    }
    let bit = 1u64 << estado.ranura.load(Ordering::Relaxed);
    match fase {
        EJECUCION if dr6 & bit != 0 => {
            estado.disparos.fetch_add(1, Ordering::Relaxed);
            marco.rflags |= rflags::RF;
            true
        }
        ESCRITURA if dr6 & bit != 0 => {
            estado.disparos.fetch_add(1, Ordering::Relaxed);
            true
        }
        _ => false,
    }
}
