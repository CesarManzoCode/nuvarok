//! Lo que un módulo declara de sí (`modulo!`) y lo que recibe al arrancar
//! (`Contexto`).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::AtomicUsize;

use biblioteca as nv;
use nv::{Aparato, Memoria, Recurso, eprintln};
use paquete_controladores::ficha::Cabecera;

use crate::avisos::Avisos;
use crate::buses::acpi::AparatoAcpi;
use crate::buses::hda::CodecHda;
use crate::buses::i2c::AparatoI2c;
use crate::buses::sdio::AparatoSdio;
use crate::buses::serie::PuertoSerie;
use crate::buses::spi::AparatoSpi;
use crate::buses::usb::AparatoUsb;
use crate::buses::virtio::AparatoVirtio;
use crate::buses::vmbus::CanalVmbus;
use crate::fallo::{Causa, Fallo};
use crate::firmware::Firmware;
use crate::reglas::Identidad;

/// El aparato que se le entrega a un módulo, según el bus de su regla.
pub enum AparatoModulo {
    Pci(Aparato),
    Usb(Box<dyn AparatoUsb>),
    /// Un aparato del ACPI que no cuelga de otro bus (`Regla::acpi`).
    Acpi(Box<dyn AparatoAcpi>),
    /// Uno que cuelga de I²C (también se elige con `Regla::acpi`).
    I2c(Box<dyn AparatoI2c>),
    /// Uno que cuelga de SPI (también se elige con `Regla::acpi`).
    Spi(Box<dyn AparatoSpi>),
    Sdio(Box<dyn AparatoSdio>),
    /// Uno que cuelga de un puerto serie (Bluetooth por UART, por ejemplo).
    Serie(Box<dyn PuertoSerie>),
    Hda(Box<dyn CodecHda>),
    Virtio(Box<dyn AparatoVirtio>),
    Vmbus(Box<dyn CanalVmbus>),
    /// De un bus sin variante propia (`Regla::otro`): lo que ese bus entregue.
    Otro { bus: String, conexion: Box<dyn Any + Send> },
}

macro_rules! tomar {
    ($($(#[$doc:meta])* $funcion:ident, $variante:ident, $tipo:ty;)*) => {
        impl AparatoModulo {
            $(
                $(#[$doc])*
                pub fn $funcion(self) -> Result<$tipo, Fallo> {
                    match self {
                        AparatoModulo::$variante(a) => Ok(a),
                        otro => Err(otro.no_es(stringify!($variante))),
                    }
                }
            )*
        }
    };
}

tomar! {
    /// El aparato PCI, o un fallo si el servicio entregó otra cosa. Las demás
    /// funciones hacen lo mismo con su bus.
    pci, Pci, Aparato;
    usb, Usb, Box<dyn AparatoUsb>;
    acpi, Acpi, Box<dyn AparatoAcpi>;
    i2c, I2c, Box<dyn AparatoI2c>;
    spi, Spi, Box<dyn AparatoSpi>;
    sdio, Sdio, Box<dyn AparatoSdio>;
    serie, Serie, Box<dyn PuertoSerie>;
    hda, Hda, Box<dyn CodecHda>;
    virtio, Virtio, Box<dyn AparatoVirtio>;
    vmbus, Vmbus, Box<dyn CanalVmbus>;
}

impl AparatoModulo {
    pub fn bus(&self) -> &str {
        match self {
            AparatoModulo::Pci(_) => "Pci",
            AparatoModulo::Usb(_) => "Usb",
            AparatoModulo::Acpi(_) => "Acpi",
            AparatoModulo::I2c(_) => "I2c",
            AparatoModulo::Spi(_) => "Spi",
            AparatoModulo::Sdio(_) => "Sdio",
            AparatoModulo::Serie(_) => "Serie",
            AparatoModulo::Hda(_) => "Hda",
            AparatoModulo::Virtio(_) => "Virtio",
            AparatoModulo::Vmbus(_) => "Vmbus",
            AparatoModulo::Otro { bus, .. } => bus,
        }
    }

    fn no_es(&self, esperado: &str) -> Fallo {
        Fallo::nuevo(Causa::Argumento, format!("el módulo esperaba un aparato de {} y recibió uno de {}", esperado, self.bus()))
    }
}

/// Líneas que guarda un diario.
const MAX_DIARIO: usize = 128;

/// Lo que un controlador fue diciendo. El servicio lo muestra cuando se le pide
/// el detalle del aparato y entero cuando algo falla (D-035).
pub struct Diario {
    aparato: String,
    lineas: Vec<String>,
}

impl Diario {
    pub fn nuevo(aparato: &str) -> Diario {
        Diario { aparato: String::from(aparato), lineas: Vec::new() }
    }

    /// Queda en el diario.
    pub fn anotar(&mut self, linea: impl Into<String>) {
        if self.lineas.len() >= MAX_DIARIO {
            // Los primeros pasos son los que explican un arranque: se va una del medio.
            self.lineas.remove(MAX_DIARIO / 2);
        }
        self.lineas.push(linea.into());
    }

    /// Queda en el diario y sale en la pantalla: para lo que no anda bien.
    pub fn avisar(&mut self, linea: impl Into<String>) {
        let linea = linea.into();
        eprintln!("{}: {}", self.aparato, linea);
        self.anotar(linea);
    }

    pub fn lineas(&self) -> &[String] {
        &self.lineas
    }
}

/// Lo que recibe un módulo al arrancar. Se suele desarmar:
///
/// ```ignore
/// let Contexto { aparato, avisos, firmware, mut diario, .. } = contexto;
/// let aparato = aparato.pci()?;
/// ```
pub struct Contexto {
    /// Con qué nombre conoce el servicio al aparato (`ethernet0`, `rtl8168@…`).
    pub nombre: String,
    pub aparato: AparatoModulo,
    /// Los identificadores con que se lo eligió.
    pub identidad: Identidad,
    /// El número de la regla que lo eligió (`Regla::dato`).
    pub dato: u64,
    pub avisos: Avisos,
    pub firmware: Firmware,
    pub diario: Diario,
    /// Recursos del núcleo que el servicio de la familia entrega además del
    /// aparato, por su nombre (en `video`, «memoria-fisica»). Los más no traen.
    pub recursos: Vec<(String, Recurso)>,
    /// Lo que el servicio de la familia entrega ya leído, por su nombre (en
    /// `sonido`, «equipo»: un `del_equipo::Leido`). Los más no traen.
    pub datos: Vec<(String, Vec<u8>)>,
    /// Memoria que el servicio de la familia recibió para este módulo, por su
    /// nombre (en `sonido`, «reloj»: la página de registros del PMC). Los más no
    /// traen.
    pub memorias: Vec<(String, Memoria)>,
}

/// Una familia de controladores: cómo se llama y qué trait implementan los
/// suyos. Cada una está en `familias`, como un tipo vacío.
pub trait Familia {
    /// Hasta `LARGO_FAMILIA` bytes; es el nombre de su carpeta.
    const NOMBRE: &'static str;
    /// Lo que devuelve el inicio de un módulo: `Box<dyn Controlador…>`.
    type Controlador: Send + 'static;
}

/// La función con que arranca un módulo de la familia `F`.
pub type Iniciar<F> = fn(Contexto) -> Result<<F as Familia>::Controlador, Fallo>;

/// Lo que la entrada de un módulo le contesta a quien lo cargó.
#[repr(C)]
pub struct Acta {
    pub(crate) cabecera: &'static Cabecera,
    /// La `Iniciar<F>` del módulo, con `F` la familia de la cabecera.
    pub(crate) iniciar: *const (),
    /// Cuántos hilos creó el código del módulo.
    pub(crate) hilos: &'static AtomicUsize,
}

// SEGURIDAD: `iniciar` es la dirección de una función y lo demás son
// referencias a estáticos: se pueden usar desde cualquier hilo.
unsafe impl Send for Acta {}
unsafe impl Sync for Acta {}

/// Firma de la entrada de un módulo (`nuvarok_modulo`).
pub type Entrada = unsafe extern "C" fn(*const (), *mut Acta);

/// El cuerpo de la entrada que pone `modulo!`: adopta los estáticos de la
/// biblioteca del programa y contesta el acta. Solo la llama esa macro.
///
/// # Seguridad
/// `estaticos` es `biblioteca::compartido::direccion()` del programa que carga
/// el módulo, con su misma huella; `salida` apunta a un `Acta` sin iniciar;
/// `iniciar` es la `Iniciar<F>` de la familia que dice `cabecera`.
pub unsafe fn entrar(estaticos: *const (), salida: *mut Acta, cabecera: &'static Cabecera, iniciar: *const ()) {
    // SEGURIDAD: es lo primero que corre del módulo, y lo demás lo exige quien llama.
    unsafe { nv::compartido::adoptar(estaticos) };
    // SEGURIDAD: la exige quien llama.
    unsafe { salida.write(Acta { cabecera, iniciar, hilos: nv::hilo::creados() }) };
}

/// Declara el módulo. Va una vez, en el `main.rs` de su crate:
///
/// ```ignore
/// #![no_std]
/// #![no_main]
/// extern crate alloc;
///
/// controlador::modulo! {
///     nombre: "ctl-red-ejemplo",             // el del crate
///     familia: controlador::familias::red::Red,
///     reglas: &[Regla::pci(0x1234, 0x5678)], // o una tabla: &REGLAS
///     firmware: &["ejemplo/chip-*.bin"],     // o &[]
///     iniciar: iniciar,
/// }
///
/// fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> { … }
/// ```
///
/// Pone la ficha en su sección y la entrada `nuvarok_modulo`, que el `build.rs`
/// de los módulos deja como entrada del archivo. El asignador y el manejador de
/// pánico vienen de `biblioteca` y usan el estado del programa que lo carga.
#[macro_export]
macro_rules! modulo {
    (
        nombre: $nombre:expr,
        familia: $familia:ty,
        reglas: $reglas:expr,
        firmware: $firmware:expr,
        iniciar: $iniciar:expr $(,)?
    ) => {
        const _: () = {
            const REGLAS: &[$crate::Regla] = $reglas;
            const FIRMWARE: &[&str] = $firmware;
            const INICIAR: $crate::modulo::Iniciar<$familia> = $iniciar;
            const CUANTAS: usize = REGLAS.len();
            const BYTES: usize = $crate::ficha::largo_unido(FIRMWARE);

            #[used]
            #[unsafe(link_section = ".nuvarok.modulo")]
            static FICHA: $crate::ficha::Ficha<CUANTAS, BYTES> = $crate::ficha::Ficha::nueva(
                $crate::HUELLA,
                $nombre,
                <$familia as $crate::modulo::Familia>::NOMBRE,
                REGLAS,
                FIRMWARE,
            );

            #[unsafe(no_mangle)]
            unsafe extern "C" fn nuvarok_modulo(estaticos: *const (), salida: *mut $crate::modulo::Acta) {
                // SEGURIDAD: quien llama es el cargador de módulos, que cumple
                // lo que pide `entrar`; `INICIAR` es de la familia de la ficha.
                unsafe { $crate::modulo::entrar(estaticos, salida, FICHA.cabecera(), INICIAR as *const ()) }
            }
        };
    };
}
