//! Objetos del núcleo, señales y manijas.
//!
//! Todo recurso del núcleo es un objeto (`Objeto`) con señales (`Senales`); los
//! programas lo nombran con manijas (`TablaManijas`) que llevan derechos.
//! Principios tomados de Zircon, NT y seL4 (I-011, sección 2), sin copiar código:
//!
//! - Cada objeto tiene un identificador de 64 bits que nunca se repite
//!   (`nuevo_id`).
//! - Dos contadores por objeto, como NT: las referencias de `Arc` deciden cuándo
//!   se libera la memoria; las manijas abiertas (en tablas o en vuelo dentro de
//!   un mensaje) deciden cuándo se llama a `Objeto::al_cerrar_ultima_manija`.
//!   La cuenta de manijas vive en las `Senales` del objeto, que todo objeto tiene.
//! - Una manija en vuelo (`ManijaEnVuelo`) sigue contando como abierta: salió
//!   de la tabla del emisor y todavía no entró en la del receptor.

pub mod canal;
pub mod evento;
pub mod excepcion;
pub mod manijas;
pub mod puerto;
pub mod recurso;
pub mod senales;
pub mod temporizador;

use alloc::sync::Arc;
use core::any::Any;
use core::sync::atomic::{AtomicU64, Ordering};

use comun::llamadas::senales as bits;
use comun::llamadas::{Error, TipoObjeto};

pub use canal::{Canal, FalloLectura, Lectura, Mensaje, ReservaEnvio};
pub use evento::{Evento, ParEventos};
pub use excepcion::Excepcion;
pub use manijas::{ManijaEnVuelo, TablaManijas, TipoYDerechos};
pub use puerto::{Puerto, ReservaPaquete};
pub use recurso::Recurso;
pub use senales::{Observador, Senales};
pub use temporizador::TemporizadorUsuario;

/// Objeto del núcleo. Lo implementan todos los tipos de `TipoObjeto`.
pub trait Objeto: Any + Send + Sync {
    /// Tipo del objeto.
    fn tipo(&self) -> TipoObjeto;

    /// Identificador único del objeto (de `nuevo_id`).
    fn id(&self) -> u64;

    /// Señales del objeto (y su cuenta de manijas abiertas).
    fn senales(&self) -> &Senales;

    /// Identificador del objeto relacionado (otro extremo, hilo de una
    /// excepción…), 0 si no hay.
    fn id_relacionado(&self) -> u64 {
        0
    }

    /// Se llama cuando se cierra la última manija del objeto (en todas las
    /// tablas y en todos los mensajes). Corre sin candados tomados y sin
    /// dormir. Si después se crea otra manija y se vuelve a cerrar, se llama
    /// de nuevo.
    fn al_cerrar_ultima_manija(&self) {}

    /// Derechos con los que nace una manija nueva del objeto.
    fn derechos_por_defecto(&self) -> u32;
}

/// Primer identificador entregado; 0 queda para "ninguno".
static SIGUIENTE_ID: AtomicU64 = AtomicU64::new(1);

/// Identificador único para un objeto nuevo. Nunca se repite: 2^64 objetos no
/// se alcanzan en la vida de la máquina.
pub fn nuevo_id() -> u64 {
    SIGUIENTE_ID.fetch_add(1, Ordering::Relaxed)
}

/// Convierte un objeto genérico en su tipo concreto, o `TipoIncorrecto`.
pub fn como<T: Objeto>(objeto: Arc<dyn Objeto>) -> Result<Arc<T>, Error> {
    let es_t = {
        let cualquiera: &dyn Any = &*objeto;
        cualquiera.is::<T>()
    };
    if !es_t {
        return Err(Error::TipoIncorrecto);
    }
    let crudo = Arc::into_raw(objeto).cast::<T>();
    // SEGURIDAD: el valor detrás del `Arc<dyn Objeto>` es un `T` (lo acaba de
    // comprobar `is`), así que el puntero de datos que devuelve `into_raw` es
    // el mismo que habría devuelto `Arc::<T>::into_raw` sobre la misma
    // reserva; quitar los metadatos del puntero ancho no cambia la dirección.
    Ok(unsafe { Arc::from_raw(crudo) })
}

/// Señales que un programa puede cambiar en un objeto con `ObjetoSenalar` u
/// `ObjetoSenalarPar`: las de usuario en todos, y además `SENALADO` en eventos
/// y pares de eventos.
pub fn senales_de_usuario(tipo: TipoObjeto) -> u32 {
    match tipo {
        TipoObjeto::Evento | TipoObjeto::ParEventos => bits::USUARIO_TODAS | bits::SENALADO,
        _ => bits::USUARIO_TODAS,
    }
}

/// El otro extremo de un objeto con par (canal o par de eventos).
/// `NoSoportado` si el objeto no tiene par; `ParCerrado` si ya no existe.
pub fn par_de(objeto: &Arc<dyn Objeto>) -> Result<Arc<dyn Objeto>, Error> {
    match objeto.tipo() {
        TipoObjeto::Canal => {
            let canal = como::<Canal>(objeto.clone())?;
            if canal.senales().estado() & bits::PAR_CERRADO != 0 {
                return Err(Error::ParCerrado);
            }
            let par: Arc<dyn Objeto> = canal.par().ok_or(Error::ParCerrado)?;
            Ok(par)
        }
        TipoObjeto::ParEventos => {
            let lado = como::<ParEventos>(objeto.clone())?;
            let par: Arc<dyn Objeto> = lado.par()?;
            Ok(par)
        }
        _ => Err(Error::NoSoportado),
    }
}

/// Suma una manija abierta al objeto.
pub(crate) fn abrir_manija(objeto: &Arc<dyn Objeto>) {
    objeto.senales().sumar_manija();
}

/// Resta una manija abierta y, si era la última, llama a
/// `al_cerrar_ultima_manija`. Nunca se llama con un candado tomado.
pub(crate) fn cerrar_manija(objeto: &Arc<dyn Objeto>) {
    if objeto.senales().restar_manija() {
        objeto.al_cerrar_ultima_manija();
    }
}
