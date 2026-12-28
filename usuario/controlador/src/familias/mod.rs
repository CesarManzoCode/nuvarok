//! Las familias de controladores: qué hace cada una y con qué trait.
//!
//! Una familia es un servicio que sabe usar controladores ajenos: `red` los de
//! Ethernet, `sonido` los de sonido. Cada archivo de esta carpeta tiene la suya
//! entera, y agregar o ampliar una no toca ningún otro:
//!
//! ```ignore
//! /// La familia, para `modulo!` y para el servicio.
//! pub struct Sonido;
//!
//! impl Familia for Sonido {
//!     const NOMBRE: &'static str = "sonido"; // el de la carpeta de sus módulos
//!     type Controlador = Box<dyn ControladorSonido>;
//! }
//!
//! pub trait ControladorSonido: Comun { … }
//! ```
//!
//! Reglas de los traits:
//! - Extienden `Comun`, para que todo controlador se describa, duerma y se
//!   retire igual.
//! - Lo que cruza son tipos propios de la familia, `String`, `Vec` y objetos del
//!   núcleo. **Nada de `&'static str` ni `&'static` de un módulo**: al quitarlo,
//!   su memoria se va.
//! - Lo que no todo aparato sabe hacer tiene un cuerpo por omisión que da
//!   `Fallo::no_soportado`, y se anuncia en sus capacidades.
//! - Ninguna función espera más que el plazo que dice; lo largo se hace con
//!   avisos o en un hilo propio.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::fallo::Fallo;

pub mod almacenamiento;
pub mod bluetooth;
pub mod buses;
pub mod camara;
pub mod entrada;
pub mod impresion;
pub mod integracion;
pub mod modem;
pub mod periferico;
pub mod plataforma;
pub mod red;
pub mod sonido;
pub mod thunderbolt;
pub mod usbc;
pub mod usb;
pub mod video;
pub mod wifi;

/// Lo que pasó al reanudar un aparato.
#[derive(Clone, Debug, Default)]
pub struct Reanudacion {
    /// Hubo que volver a tomarlo: no conservaba lo que se le programó.
    pub retomado: bool,
    /// Trabajos en curso (envíos, transferencias) que se perdieron.
    pub perdidas: usize,
    /// Lo que se comprobó y lo que se hizo.
    pub notas: Vec<String>,
}

/// Lo que hace todo controlador, sea de la familia que sea.
///
/// Al soltarlo (`Drop`) tiene que dejar quieto al aparato: sin interrupciones ni
/// DMA y con el bus maestro apagado antes de que se suelte la memoria. Si el
/// aparato ya no está, sin tocarlo.
pub trait Comun: Send {
    /// Todo lo que se sabe del aparato, en líneas: chip, versión, firmware,
    /// registros, contadores. Se pide para mostrarlo; no debe esperar.
    fn describir(&self) -> String;
    /// Lo que se hizo al arrancar, paso por paso (`Contexto::diario`).
    fn diario(&self) -> Vec<String>;
    /// `true` cuando el aparato dejó de responder: el servicio suelta el
    /// controlador y lo vuelve a tomar si regresa.
    fn ausente(&self) -> bool;
    /// El sistema va a dormir: termina o cuenta lo que esté en curso y deja al
    /// aparato sin DMA ni interrupciones. Hasta `reanudar` no se toca. Devuelve
    /// lo que hizo.
    fn suspender(&mut self) -> Vec<String>;
    /// Despertó, o se canceló la suspensión: comprueba que el aparato conserva
    /// lo que tenía y, si no, lo vuelve a tomar. Con un fallo, el servicio lo
    /// suelta y pide el aparato de nuevo.
    fn reanudar(&mut self) -> Result<Reanudacion, Fallo>;
}

/// Lo que devuelve un módulo es la caja con el trait de su familia: así el
/// `gestor` lo trata igual sea de la que sea.
impl<T: Comun + ?Sized> Comun for Box<T> {
    fn describir(&self) -> String {
        (**self).describir()
    }

    fn diario(&self) -> Vec<String> {
        (**self).diario()
    }

    fn ausente(&self) -> bool {
        (**self).ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        (**self).suspender()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        (**self).reanudar()
    }
}
