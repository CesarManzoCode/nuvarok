//! Lo que un controlador de puerto (TCPC o equivalente) sabe hacer con CC,
//! VBUS, VCONN y los mensajes. La política va arriba (`Puerto`).

use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::buses::i2c::AparatoI2c;
use usb_pd::{Datos, Energia, Mensaje, Rp};

/// Lo que se ve en una patilla CC.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cc {
    #[default]
    Abierta,
    /// Con Rp propia: un cable con chip.
    Ra,
    /// Con Rp propia: un sumidero.
    Rd,
    /// Con Rd propia: una fuente, y lo que anuncia.
    Rp(Rp),
}

/// Qué resistencias se ponen en CC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Terminacion {
    Sumidero,
    Fuente(Rp),
    /// Alternar entre las dos hasta que aparezca algo.
    Doble,
}

#[derive(Debug)]
pub enum Evento {
    Cc,
    Vbus,
    Recibido(Mensaje),
    /// Terminó el envío: llegó su GoodCRC o no.
    Enviado(bool),
    ReinicioDuro,
    Fallo(String),
}

pub trait Fisico: Send {
    fn nombre(&self) -> String;
    /// El aparato de I²C por el que se habla: su interrupción y su ACPI.
    fn aparato(&self) -> &dyn AparatoI2c;
    /// Puede encender VBUS.
    fn puede_ser_fuente(&self) -> bool;
    /// Puede encender VCONN.
    fn puede_dar_vconn(&self) -> bool;

    /// Pone esas resistencias y queda mirando.
    fn presentar(&mut self, terminacion: Terminacion) -> Result<(), Fallo>;
    /// Lo que se ve en CC1 y CC2.
    fn leer_cc(&mut self) -> Result<(Cc, Cc), Fallo>;
    /// La clavija está en CC2 (`true`) o en CC1: por dónde se habla.
    fn orientar(&mut self, cc2: bool) -> Result<(), Fallo>;
    fn vbus(&mut self) -> Result<bool, Fallo>;
    fn vconn(&mut self, encender: bool) -> Result<(), Fallo>;
    fn fuente_vbus(&mut self, encender: bool) -> Result<(), Fallo>;
    /// Abre el camino de consumo para ese contrato, o lo cierra.
    fn consumir(&mut self, contrato: Option<(u32, u32)>) -> Result<(), Fallo>;
    fn papeles(&mut self, energia: Energia, datos: Datos, revision: u8) -> Result<(), Fallo>;
    /// Empieza o deja de recibir mensajes (con GoodCRC automático).
    fn recibir(&mut self, si: bool) -> Result<(), Fallo>;
    fn transmitir(&mut self, mensaje: &Mensaje) -> Result<(), Fallo>;
    fn reinicio_duro(&mut self) -> Result<(), Fallo>;
    /// Lee y limpia lo que el chip tenga pendiente.
    fn atender(&mut self) -> Result<Vec<Evento>, Fallo>;
    /// Deja al chip quieto, presentando solo Rd si puede.
    fn apagar(&mut self) -> Result<(), Fallo>;
    /// Vuelve a programar el chip entero.
    fn iniciar(&mut self) -> Result<(), Fallo>;
    fn describir(&mut self) -> String;
}
