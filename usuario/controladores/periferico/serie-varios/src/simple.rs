//! Los que ya vienen programados: solo llevan datos por sus dos puntos bulk.
//! La velocidad y las líneas las fija el aparato.

use alloc::string::String;

use comun_periferico::serie::Chip;
use comun_periferico::usb::Usb;
use controlador::Fallo;
use controlador::familias::periferico::{InfoSerie, ModoSerial};

pub struct Simple(pub &'static str);

impl Chip for Simple {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from(self.0),
            baudios_minimos: 1,
            baudios_maximos: u32::MAX,
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    /// Se acepta cualquiera: no hay línea que programar.
    fn fijar_modo(&self, _usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        Ok(*modo)
    }

    fn dtr_rts(&self, _usb: &Usb, _dtr: bool, _rts: bool) -> Result<(), Fallo> {
        Ok(())
    }

    fn corte(&self, _usb: &Usb, _activo: bool) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("mandar un corte en un aparato que ya viene programado"))
    }
}
