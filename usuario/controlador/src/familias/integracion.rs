//! La integración con la máquina anfitriona: el portapapeles compartido, las
//! carpetas compartidas, el tamaño que pide su ventana y los archivos que se
//! arrastran a ella. La usa el servicio `integracion`; cada módulo habla con un
//! anfitrión (o con un aparato de carpetas, como virtio-fs).
//!
//! Lo que llega del anfitrión son sucesos; lo que sale hacia él son llamadas.
//! Todo lo que manda el anfitrión se trata como no fiable: nombres, largos y
//! textos se comprueban antes de usarlos.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use comun::archivos::SistemaArchivos;

use crate::fallo::Fallo;
use crate::familias::Comun;
use crate::modulo::Familia;

/// La familia, para `modulo!`.
pub struct Integracion;

impl Familia for Integracion {
    const NOMBRE: &'static str = "integracion";
    type Controlador = Box<dyn ControladorIntegracion>;
}

/// Lo que mide como mucho un texto del portapapeles en cualquier sentido.
pub const MAX_TEXTO: usize = 59 * 1024;
/// Cuántas carpetas compartidas se atienden como mucho.
/// El anfitrión no dice antes cuánto mide lo que manda.
pub const TAMANO_DESCONOCIDO: u64 = u64::MAX;
pub const MAX_CARPETAS: usize = 32;

/// Una carpeta que el anfitrión comparte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Carpeta {
    /// Una sola componente, ya comprobada: ni `/`, ni `.`, ni `..`.
    pub nombre: String,
    pub solo_lectura: bool,
}

/// El sistema de archivos de una carpeta compartida. Vive en su propio hilo,
/// así que no puede depender del controlador que lo abrió.
pub type Sistema = Box<dyn SistemaArchivos + Send>;

/// Algo que llegó del anfitrión.
#[derive(Clone, Debug)]
pub enum Suceso {
    /// El portapapeles del anfitrión tiene este texto.
    Texto(String),
    /// El anfitrión pide que la pantalla `pantalla` mida esto.
    Medida { pantalla: u32, ancho: u32, alto: u32 },
    /// Puede haber cambiado la lista de carpetas.
    Carpetas,
    /// Empieza a llegar un archivo arrastrado al equipo; `tamano` puede ser
    /// [`TAMANO_DESCONOCIDO`].
    Empieza { archivo: u32, nombre: String, tamano: u64 },
    /// El trozo que sigue.
    Trozo { archivo: u32, datos: Vec<u8> },
    /// Terminó de llegar, entero o no.
    Termina { archivo: u32, completo: bool },
    /// Algo que hay que contar completo (D-035).
    Aviso(String),
}

pub trait ControladorIntegracion: Comun {
    /// El nombre del anfitrión o del aparato, para mostrarlo.
    fn anfitrion(&self) -> String;

    /// Llegó el aviso `numero` de los que pidió.
    fn atender(&mut self, numero: u32) -> Vec<Suceso>;

    /// Cada cuánto llamar a `vigilar`, si hace falta mirar sin aviso.
    fn cada_ms(&self) -> Option<u32> {
        None
    }

    fn vigilar(&mut self) -> Vec<Suceso> {
        Vec::new()
    }

    /// Entró alguien al escritorio (`true`) o salió: el momento de ofrecerle
    /// al anfitrión lo que necesita una sesión, o de retirarlo.
    fn sesion(&mut self, _activa: bool) -> Vec<Suceso> {
        Vec::new()
    }

    /// El portapapeles de Nuvarok cambió y ahora tiene `texto`.
    fn copiar(&mut self, _texto: &str) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("el portapapeles compartido"))
    }

    /// Las carpetas que comparte ahora.
    fn carpetas(&mut self) -> Result<Vec<Carpeta>, Fallo> {
        Ok(Vec::new())
    }

    /// El sistema de archivos de la carpeta `nombre`.
    fn abrir_carpeta(&mut self, _nombre: &str) -> Result<Sistema, Fallo> {
        Err(Fallo::no_soportado("las carpetas compartidas"))
    }
}

/// Si `nombre` sirve como nombre de un archivo o de una carpeta que llegó del
/// anfitrión: una sola componente, sin caracteres de control.
pub fn nombre_valido(nombre: &str) -> bool {
    !nombre.is_empty()
        && nombre.len() <= 255
        && nombre != "."
        && nombre != ".."
        && !nombre.chars().any(|c| c == '/' || c.is_control())
}
