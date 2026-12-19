//! Manejador de pánico de los programas.
//!
//! Imprime el pánico completo en rojo (hilo, archivo, línea, columna y
//! mensaje) con `ConsolaEscribir`, sin reservar memoria, y termina el proceso
//! con código -1 (`ProcesoSalir`). Si varios hilos entran en pánico a la vez,
//! solo uno imprime; los demás ceden el procesador hasta que el proceso
//! termina. Un pánico dentro de la impresión de un pánico imprime un aviso
//! corto y termina.

use core::fmt::Write;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::consola::{self, Linea, color};
use crate::hilo;
use crate::llamada;

/// Código de salida de un proceso que terminó por un pánico.
pub const CODIGO_PANICO: i64 = -1;

/// 1 mientras algún hilo está imprimiendo su pánico.
static IMPRIMIENDO: AtomicU32 = AtomicU32::new(0);

#[panic_handler]
fn manejador_de_panico(info: &PanicInfo<'_>) -> ! {
    let tomado = hilo::marcar_panico();
    if tomado == Some(true) {
        // El hilo ya estaba imprimiendo un pánico: este es uno dentro del otro.
        let _ = consola::escribir(
            "\x1b[31mpánico dentro de la impresión de un pánico: se termina el proceso\x1b[0m\n",
        );
        llamada::proceso_salir(CODIGO_PANICO);
    }
    while IMPRIMIENDO
        .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        if tomado.is_none() {
            // Sin bloque de hilo no se puede distinguir un pánico anidado de uno
            // de otro hilo: esperar podría ser para siempre.
            llamada::proceso_salir(CODIGO_PANICO);
        }
        hilo::ceder();
    }

    let mut linea = Linea::nueva();
    let _ = linea.write_str(color::ROJO);
    match hilo::id() {
        Ok(id) => {
            let _ = write!(linea, "pánico en el hilo {}", id);
        }
        Err(_) => {
            let _ = linea.write_str("pánico");
        }
    }
    match info.location() {
        Some(lugar) => {
            let _ = write!(
                linea,
                " en {}:{}:{}",
                lugar.file(),
                lugar.line(),
                lugar.column()
            );
        }
        None => {
            let _ = linea.write_str(" en un lugar desconocido");
        }
    }
    let _ = write!(linea, "\n  {}\n", info.message());
    let _ = linea.write_str(color::REINICIAR);
    linea.vaciar();
    llamada::proceso_salir(CODIGO_PANICO)
}
