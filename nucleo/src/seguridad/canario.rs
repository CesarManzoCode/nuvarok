//! Canarios de pila del núcleo.
//!
//! - **Protector del compilador:** `construir.sh` compila el núcleo con
//!   `-Z stack-protector=strong` (y `RUSTC_BOOTSTRAP=1`, porque es una opción
//!   inestable de rustc 1.98.1). En `x86_64-unknown-none` el compilador usa el
//!   canario global `__stack_chk_guard`: cada función con arreglos o variables
//!   cuya dirección se toma lo copia en su marco al entrar y lo compara al
//!   salir; si no coincide llama a `__stack_chk_fail`, que registra el evento
//!   y detiene el núcleo con la pantalla de fallos.
//! - **Valor al azar en cada arranque:** lo elige la primera instrucción del
//!   núcleo (`entrada_nucleo`, en ensamblador, antes de cualquier función
//!   protegida): la semilla del cargador, RDRAND si el procesador lo declara y
//!   el TSC, mezclados; el byte bajo queda en 0 (una copia de texto terminada
//!   en 0 no puede reescribirlo entero). Ningún marco protegido está vivo
//!   cuando cambia, así que ninguno ve un canario distinto al suyo.
//! - **Canario al pie de cada pila del núcleo:** la primera palabra (la más
//!   baja) de cada pila de `zona_nucleo::reservar_pila` lleva `valor_pie()`.
//!   El cambio de hilo lo comprueba en la pila del hilo que sale, en la del
//!   que entra y en las pilas IST de la CPU (`comprobar_al_cambiar`): una
//!   pila que se desbordó sin tocar la guarda (un arreglo grande que la salta)
//!   o una escritura fuera de lugar que lo pisó se detectan ahí.

use core::arch::asm;

use core::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use comun::llamadas::evento_seguridad;

use crate::cpu::percpu;
use crate::memoria::PAGINA;
use crate::memoria::zona_nucleo::{ZONA_PILAS_FIN, ZONA_PILAS_INICIO};
use crate::tareas::Hilo;

/// Canario del protector de pila del compilador. El símbolo lo busca el
/// código que genera rustc; el valor lo elige `entrada_nucleo`.
#[unsafe(no_mangle)]
pub static __stack_chk_guard: AtomicU64 = AtomicU64::new(0x2F8A_6C1D_3B95_E400);

/// De dónde salió el canario: bit 0 elegido en este arranque, bit 1 con RDRAND.
pub static FUENTES: AtomicU8 = AtomicU8::new(0);
pub const FUENTE_ELEGIDO: u8 = 1;
pub const FUENTE_RDRAND: u8 = 2;

/// Comprobaciones de canarios al pie hechas desde el arranque.
static COMPROBACIONES: AtomicU64 = AtomicU64::new(0);

/// Valor actual del canario del compilador.
pub fn valor() -> u64 {
    __stack_chk_guard.load(Ordering::Relaxed)
}

/// El canario se eligió al azar en este arranque.
pub fn elegido() -> bool {
    FUENTES.load(Ordering::Relaxed) & FUENTE_ELEGIDO != 0
}

/// El canario se mezcló con RDRAND.
pub fn con_rdrand() -> bool {
    FUENTES.load(Ordering::Relaxed) & FUENTE_RDRAND != 0
}

/// El núcleo se compiló con el protector de pila (`construir.sh` lo avisa con
/// `--cfg nuvarok_protector_pila`).
pub fn protector_compilado() -> bool {
    cfg!(nuvarok_protector_pila)
}

/// Canario al pie de las pilas del núcleo: derivado del canario del
/// compilador (igual de secreto) y nunca 0.
pub fn valor_pie() -> u64 {
    (valor().rotate_left(29) ^ 0x9E37_79B9_7F4A_7C15) | 1
}

pub fn comprobaciones() -> u64 {
    COMPROBACIONES.load(Ordering::Relaxed)
}

/// Desplazamiento de la semilla en `InfoArranque` (lo usa `entrada_nucleo`).
pub const DESPLAZAMIENTO_SEMILLA: usize = core::mem::offset_of!(comun::arranque::InfoArranque, semilla);

/// Lo llama el código del protector cuando el canario de un marco no
/// coincide. No vuelve.
#[unsafe(no_mangle)]
pub extern "C" fn __stack_chk_fail() -> ! {
    let retorno: u64;
    // SEGURIDAD: con punteros de marco forzados, `[rbp + 8]` es la dirección
    // de retorno a la función cuyo canario se rompió (la que llamó aquí).
    unsafe { asm!("mov {}, [rbp + 8]", out(reg) retorno, options(nostack, readonly, preserves_flags)) };
    crate::seguridad::registrar_sin_avisar(evento_seguridad::CANARIO, 1, retorno, 0);
    crate::fallos::proteccion(format_args!(
        "canario de pila del compilador roto: la función que vuelve a {retorno:#x} encontró pisado el canario de su marco (se escribió más allá de un arreglo de su pila)"
    ))
}

/// Comprueba el canario al pie de la pila `pila` del hilo `hilo` (o de una
/// IST si `hilo` es `None`); si está roto, detiene el núcleo.
fn comprobar_pila(base: u64, valor_encontrado: u64, quien: &dyn Fn(&mut dyn core::fmt::Write) -> core::fmt::Result) {
    COMPROBACIONES.fetch_add(1, Ordering::Relaxed);
    if valor_encontrado == valor_pie() {
        return;
    }
    crate::seguridad::registrar_sin_avisar(evento_seguridad::CANARIO, 2, base, valor_encontrado);
    let mut texto: Texto<160> = Texto::nuevo();
    let _ = quien(&mut texto);
    crate::fallos::proteccion(format_args!(
        "canario al pie de una pila del núcleo roto: {} (pie en {base:#x} vale {valor_encontrado:#x}): la pila se desbordó o alguien escribió fuera de lugar",
        texto.texto()
    ))
}

/// Comprueba la pila del núcleo de un hilo.
pub fn comprobar_hilo(h: &Hilo, papel: &str) {
    let pila = h.pila_nucleo();
    comprobar_pila(pila.base().0, pila.valor_pie(), &|w| {
        write!(w, "pila del hilo {} «{}» ({papel})", h.id(), h.nombre())
    });
}

/// Comprueba las pilas IST de la CPU `datos`.
fn comprobar_ists(datos: &percpu::DatosCpu) -> usize {
    let mut cuantas = 0;
    for i in 0..percpu::CANTIDAD_IST {
        let tope = datos.pila_ist(i);
        let base = tope.wrapping_sub(crate::cpu::smp::PAGINAS_IST as u64 * PAGINA);
        if tope == 0 || !(ZONA_PILAS_INICIO..ZONA_PILAS_FIN).contains(&base) {
            continue;
        }
        // SEGURIDAD: la pila IST es de la CPU para siempre y su primera
        // palabra está mapeada; se lee volátil.
        let valor = unsafe { core::ptr::read_volatile(base as *const u64) };
        comprobar_pila(base, valor, &|w| write!(w, "pila IST{} de la CPU {}", i + 1, datos.indice()));
        cuantas += 1;
    }
    cuantas
}

/// Comprueba los canarios al pie en un cambio de hilo: el que sale, el que
/// entra y las pilas IST de esta CPU.
pub fn comprobar_al_cambiar(previo: &Hilo, siguiente: &Hilo) {
    comprobar_hilo(previo, "el que sale de la CPU");
    comprobar_hilo(siguiente, "el que entra a la CPU");
    comprobar_ists(percpu::actual());
}

/// Comprueba los canarios al pie de todos los hilos y de las IST de todas
/// las CPU en línea. Devuelve cuántas pilas comprobó.
pub fn comprobar_todas() -> usize {
    let mut cuantas = 0;
    for _ in 0..1000 {
        if crate::tareas::para_cada_hilo_en_fallo(|h| {
            comprobar_hilo(h, "comprobación pedida");
            cuantas += 1;
        }) {
            break;
        }
        crate::cpu::registros::pausa();
    }
    for datos in percpu::todas().filter(|d| d.en_linea()) {
        cuantas += comprobar_ists(datos);
    }
    cuantas
}

/// Búfer de texto fijo.
struct Texto<const N: usize> {
    bytes: [u8; N],
    largo: usize,
}

impl<const N: usize> Texto<N> {
    fn nuevo() -> Self {
        Texto { bytes: [0; N], largo: 0 }
    }

    fn texto(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.largo]).unwrap_or("?")
    }
}

impl<const N: usize> core::fmt::Write for Texto<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for c in s.chars() {
            let mut b = [0u8; 4];
            let codificado = c.encode_utf8(&mut b).as_bytes();
            if self.largo + codificado.len() > N {
                break;
            }
            self.bytes[self.largo..self.largo + codificado.len()].copy_from_slice(codificado);
            self.largo += codificado.len();
        }
        Ok(())
    }
}
