//! Lo que un controlador antiguo necesita fuera de sus BAR: puertos o registros
//! en direcciones fijas del chipset. Los concede quien tiene el recurso (el
//! servicio `buses`); un módulo no puede pedirlos por su cuenta.
//!
//! El servicio entrega el aparato como `AparatoModulo::Otro { bus: "pci-puertos",
//! conexion }`, con `conexion` un `Box<PciConcedido>`, y lo elige por
//! `Regla::otro("pci-puertos", "vvvv:dddd")`.
//!
//! Lo mismo con un aparato del ACPI cuya descripción sigue en una tabla (un TPM
//! y su TPM2): `bus: "acpi-concedido"`, `conexion` un `Box<AcpiConcedido>`,
//! elegido por `Regla::otro("acpi-concedido", "<_HID o _CID>")`.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::manija::Interrupcion;
use biblioteca::{Aparato, Memoria};

use crate::buses::acpi::{AparatoAcpi, PuertosEs};
use crate::buses::sdio::AparatoSdio;
use crate::buses::usb::AparatoUsb;
use crate::fallo::Fallo;
use crate::smbios::Equipo;

/// Quien puede conceder puertos y memoria fija a un controlador.
pub trait Concesion: Send {
    /// Los puertos `base..base + cuantos`, con desplazamientos desde 0.
    fn puertos(&self, base: u16, cantidad: u16) -> Result<Box<dyn PuertosEs>, Fallo>;
    /// Los registros que están en la dirección física `base`.
    fn memoria(&self, base: u64, largo: u64) -> Result<Memoria, Fallo>;
    /// La interrupción ISA `irq` (la de un canal IDE en modo compatible, que no es
    /// la INTx de la función). Es solo de quien la pide.
    fn interrupcion_isa(&self, irq: u8) -> Result<Interrupcion, Fallo> {
        Err(Fallo::no_soportado(&alloc::format!("conceder la interrupción ISA {}", irq)))
    }
    /// Si el equipo tiene la función PCI `fabricante:aparato`, para los que se
    /// configuran según el puente que tengan al lado.
    fn hay_pci(&self, _fabricante: u16, _aparato: u16) -> Result<bool, Fallo> {
        Err(Fallo::no_soportado("saber qué otras funciones PCI hay"))
    }
    /// Un par índice y dato de dos puertos que comparten varios controladores.
    /// Quien concede hace cada operación entera bajo un cerrojo común.
    fn indexado(&self, base: u16) -> Result<Box<dyn Indexado>, Fallo> {
        Err(Fallo::no_soportado(&alloc::format!("conceder el par índice/dato de {:#x}", base)))
    }
    /// El controlador embebido del equipo, el mismo que usa el ACPI.
    fn embebido(&self) -> Result<Box<dyn Embebido>, Fallo> {
        Err(Fallo::no_soportado("el controlador embebido no se concede a este aparato"))
    }
    /// Evalúa con un entero un método que el fabricante deja en la raíz del
    /// ACPI, fuera de sus aparatos, y devuelve el búfer que contesta. Solo los
    /// que se le conceden a este aparato; `Causa::Ausente` si el equipo no lo
    /// tiene.
    fn metodo_raiz(&self, _nombre: &str, _argumento: u64) -> Result<Vec<u8>, Fallo> {
        Err(Fallo::no_soportado("los métodos de la raíz del ACPI no se conceden a este aparato"))
    }
    /// Lecturas y escrituras seguidas en puertos concedidos sin que el AML
    /// entre en medio, con el mutex `mutex` del controlador embebido libre
    /// (se espera un momento si está tomado). Cada operación: puerto, lo que
    /// se escribe (`None` es leer). Devuelve lo leído, en orden.
    fn puertos_con_ec(&self, _mutex: &str, _operaciones: &[(u16, Option<u8>)]) -> Result<Vec<u8>, Fallo> {
        Err(Fallo::no_soportado("los puertos en exclusiva no se conceden a este aparato"))
    }
    /// Las estructuras SMBIOS 3 del equipo.
    fn smbios(&self) -> Result<Vec<u8>, Fallo> {
        Err(Fallo::no_soportado("los datos del equipo no se conceden a este aparato"))
    }
}

/// Registros de 8 bits detrás de un par índice y dato compartido.
pub trait Indexado: Send {
    fn leer(&self, registro: u8) -> Result<u8, Fallo>;
    /// Quita y pone bits sin que nadie se meta en medio; devuelve lo que había.
    fn cambiar(&self, registro: u8, quitar: u8, poner: u8) -> Result<u8, Fallo>;
}

/// La memoria del controlador embebido, byte a byte. Cada operación entra entera
/// entre las del firmware. Una escritura equivocada puede apagar ventiladores:
/// solo en modelos reconocidos.
pub trait Embebido: Send {
    fn leer(&self, direccion: u8) -> Result<u8, Fallo>;
    fn escribir(&self, direccion: u8, valor: u8) -> Result<(), Fallo>;
    /// Cambia solo los bits de `mascara`.
    fn cambiar(&self, direccion: u8, mascara: u8, valor: u8) -> Result<(), Fallo>;
}

/// La función PCI junto con lo que se le puede conceder.
pub struct PciConcedido {
    pub aparato: Aparato,
    pub concesion: Box<dyn Concesion>,
}

/// Un aparato del ACPI con las tablas que lo completan y quien le concede lo que
/// esas tablas dicen y su `_CRS` no.
pub struct AcpiConcedido {
    pub aparato: Box<dyn AparatoAcpi>,
    /// Cada una por su firma (`TPM2`), entera.
    pub tablas: Vec<(String, Vec<u8>)>,
    pub concesion: Box<dyn Concesion>,
}

/// La temperatura del procesador que lee el núcleo, para un módulo: va como
/// `AparatoModulo::Otro { bus: "temperatura-nucleo", conexion }`.
pub trait Termometro: Send {
    /// Milésimas de °C.
    fn medir(&self) -> Result<i32, Fallo>;
    /// La de cada CPU con sensor propio: (CPU, milésimas de °C).
    fn nucleos(&self) -> Vec<(u32, i32)> {
        Vec::new()
    }
    /// La energía gastada por cada dominio de RAPL del primer paquete, en µJ
    /// (paquete, núcleos, gráficos, memoria, plataforma); `None` el que no hay.
    fn energia_uj(&self) -> Result<[Option<u64>; 5], Fallo> {
        Ok([None; 5])
    }
}

/// Un aparato USB con lo que SMBIOS dice del equipo, para el módulo que cambia
/// según la placa (las luces de MSI). `bus: "usb-con-equipo"`.
pub struct UsbConEquipo {
    pub usb: Box<dyn AparatoUsb>,
    pub equipo: Equipo,
}

/// Una función PCI con lo que el firmware del equipo dice de ella: su aparato del
/// ACPI, que solo alcanza sus propios métodos, y las variables de UEFI con que el
/// fabricante la configura (los límites de potencia de un wifi). Va como
/// `AparatoModulo::Otro { bus: PCI_CON_FIRMWARE, conexion }`, con `conexion` un
/// `Box<PciConFirmware>`, solo al módulo que lo pide con
/// `Regla::otro(PCI_CON_FIRMWARE, "vvvv:dddd")`.
pub struct PciConFirmware {
    pub aparato: Aparato,
    /// `None` si el ACPI no la describe.
    pub acpi: Option<Box<dyn AparatoAcpi>>,
    pub equipo: Equipo,
    /// Las que quien entrega sabe leer, por su nombre.
    pub variables: Vec<(String, VariableEquipo)>,
    /// Lo que impidió leer algo de lo anterior.
    pub fallos: Vec<String>,
}

pub const PCI_CON_FIRMWARE: &str = "pci-con-firmware";

/// Una función SDIO con lo que SMBIOS dice del equipo, para el módulo cuyos
/// archivos de firmware llevan el nombre de la placa (las Wi-Fi de Broadcom). Va
/// como `AparatoModulo::Otro { bus: SDIO_CON_EQUIPO, conexion }`, con
/// `conexion` un `Box<SdioConEquipo>`, solo al módulo que lo pide con
/// `Regla::otro(SDIO_CON_EQUIPO, "vvvv:dddd")`.
pub struct SdioConEquipo {
    pub sdio: Box<dyn AparatoSdio>,
    pub equipo: Equipo,
}

pub const SDIO_CON_EQUIPO: &str = "sdio-con-equipo";

/// Una variable de UEFI ya leída.
#[derive(Clone, Debug)]
pub enum VariableEquipo {
    Datos(Vec<u8>),
    /// El equipo no la tiene.
    Falta,
    /// La hay, o puede haberla, y no se pudo leer.
    Fallo(String),
}

pub struct TemperaturaNucleo(pub Box<dyn Termometro>);
/// El equipo mismo, sin un aparato del ACPI: para lo que se elige por el
/// fabricante. `bus: "equipo"`, `conexion` un `Box<EquipoConcedido>`, elegido
/// por `Regla::otro("equipo", "<principio del fabricante>*")`.
pub struct EquipoConcedido {
    pub concesion: Box<dyn Concesion>,
}
