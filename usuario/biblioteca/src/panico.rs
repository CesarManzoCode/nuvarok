//! Manejador de pánico de los programas.
//!
//! Imprime el pánico completo en rojo (hilo, archivo, línea, columna y
//! mensaje) con `ConsolaEscribir`, sin reservar memoria, y termina el proceso
//! con código -1 (`ProcesoSalir`). Si varios hilos entran en pánico a la vez,
//! solo uno imprime; los demás ceden el procesador hasta que el proceso
//! termina. Un pánico dentro de la impresión de un pánico imprime un aviso
//! corto y termina.
//!
//! En un programa de varios procesos (`Proceso::crear_huesped`) lo que el hilo
//! tenía tomado queda tomado para todos, así que se termina también el primero
//! (quien lanzó el programa ve ese código) y, con lo que registre `al_morir`,
//! los demás.

use core::fmt::Write;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::compartido::estaticos;
use crate::consola::{self, Linea, color};
use crate::hilo;
use crate::llamada;

/// Código de salida de un proceso que terminó por un pánico.
pub const CODIGO_PANICO: i64 = -1;

/// Cuántas funciones de `al_morir` caben a la vez.
const LUGARES: usize = 16;

/// Lo que guarda este archivo (`compartido`).
pub(crate) struct Propios {
    /// 1 mientras algún hilo está imprimiendo su pánico.
    imprimiendo: AtomicU32,
    /// Funciones de `al_morir`, seguidas desde el principio (0 = lugar libre).
    al_morir: [AtomicUsize; LUGARES],
}

impl Propios {
    pub(crate) const fn nuevos() -> Propios {
        Propios { imprimiendo: AtomicU32::new(0), al_morir: [const { AtomicUsize::new(0) }; LUGARES] }
    }
}

fn propios() -> &'static Propios {
    &estaticos().panico
}

/// `true` si alguna función de `al_morir` está en el rango de direcciones dado.
pub(crate) fn registrado_en(inicio: usize, fin: usize) -> bool {
    propios().al_morir.iter().any(|f| (inicio..fin).contains(&f.load(Ordering::Acquire)))
}

/// Registra algo que corre después de imprimir un pánico y antes de terminar:
/// que un programa de varios procesos termine los demás, o que un módulo
/// devuelva el aparato a su automático. Corren todas, en el orden en que se
/// registraron; registrar otra vez la misma no la repite. Corren en el hilo del
/// pánico, que puede tener tomado cualquier `Mutex`: no deben tomar ninguno ni
/// reservar memoria. `false`: ya no quedan lugares y no se registró.
#[must_use]
pub fn al_morir(funcion: fn()) -> bool {
    let nueva = funcion as usize;
    // Los lugares se ocupan en orden: la misma no puede estar más adelante.
    propios().al_morir.iter().any(|lugar| match lugar.compare_exchange(0, nueva, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => true,
        Err(puesta) => puesta == nueva,
    })
}

/// Final de un pánico ya impreso: termina el programa.
fn terminar_programa() -> ! {
    // Cada una se quita antes de correrla: si entra en pánico, siguen las demás.
    for lugar in &propios().al_morir {
        let funcion = lugar.swap(0, Ordering::AcqRel);
        if funcion != 0 {
            // SEGURIDAD: el único valor distinto de 0 que se guarda es un `fn()`.
            let funcion: fn() = unsafe { core::mem::transmute::<usize, fn()>(funcion) };
            funcion();
        }
    }
    if let Ok(primero) = hilo::proceso_propio() {
        // Si es el proceso de este hilo, la llamada ya no vuelve.
        let _ = llamada::proceso_terminar(primero, CODIGO_PANICO);
    }
    // Es otro proceso del programa: los que queden pueden tener su propio
    // pánico que imprimir.
    propios().imprimiendo.store(0, Ordering::Release);
    llamada::proceso_salir(CODIGO_PANICO)
}

#[panic_handler]
fn manejador_de_panico(info: &PanicInfo<'_>) -> ! {
    let tomado = hilo::marcar_panico();
    if tomado == Some(true) {
        // El hilo ya estaba imprimiendo un pánico: este es uno dentro del otro.
        let _ = consola::escribir(
            "\x1b[31mpánico dentro de la impresión de un pánico: se termina el proceso\x1b[0m\n",
        );
        terminar_programa();
    }
    while propios()
        .imprimiendo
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
    terminar_programa()
}
