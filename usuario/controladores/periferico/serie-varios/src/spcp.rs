//! Sunplus SPCP825 y SPCP8x5.

use alloc::string::String;

use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::uart;
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{Flujo, InfoSerie, LineasSerie, ModoSerial, Paradas, Paridad};
use controlador::{Causa, Fallo};

const PONER_FORMATO: u8 = 0x21;
const LEER_ESTADO: u8 = 0x22;
const PONER_MODEM: u8 = 0x23;
const PONER_MODO: u8 = 0x24;

const RITMOS: [(u32, u8); 15] = [
    (300, 0x00),
    (600, 0x01),
    (1200, 0x02),
    (2400, 0x03),
    (4800, 0x04),
    (9600, 0x05),
    (19200, 0x07),
    (38400, 0x09),
    (57600, 0x0a),
    (115_200, 0x0b),
    (230_400, 0x0c),
    (460_800, 0x0d),
    (921_600, 0x0e),
    (1_000_000, 0x0b),
    (3_000_000, 0x11),
];

pub struct Spcp {
    /// El 04fc:0201 no tiene líneas de módem ni modos de trabajo.
    pub sin_modem: bool,
}

impl Chip for Spcp {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from(if self.sin_modem { "SPCP825, sin líneas de módem" } else { "SPCP8x5" }),
            baudios_minimos: 300,
            baudios_maximos: 3_000_000,
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        // El código de 1000000 es el de 115200 en la fuente: no se ofrece.
        let Some(&(_, ritmo)) = RITMOS.iter().find(|(b, _)| *b == modo.baudios && *b != 1_000_000) else {
            return Err(Fallo::nuevo(Causa::Argumento, "el SPCP8x5 solo genera los ritmos normales de 300 a 3000000"));
        };
        let paridad = match modo.paridad {
            Paridad::Ninguna => 0x00,
            Paridad::Impar => 0x10,
            Paridad::Par => 0x30,
            Paridad::Marca | Paridad::Espacio => return Err(Fallo::no_soportado("esa paridad en el SPCP8x5")),
        };
        if modo.paradas == Paradas::UnaYMedia || !matches!(modo.flujo, Flujo::Ninguno | Flujo::RtsCts) {
            return Err(Fallo::no_soportado("ese formato en el SPCP8x5"));
        }
        if modo.flujo == Flujo::RtsCts && self.sin_modem {
            return Err(Fallo::no_soportado("control de flujo en este SPCP825"));
        }
        let formato = modo.bits.saturating_sub(5) & 0x03 | paridad | if modo.paradas == Paradas::Dos { 0x04 } else { 0 };
        usb.control_salida(0x40, PONER_FORMATO, u16::from(ritmo) | u16::from(formato) << 8, 0, &[])?;
        if modo.flujo == Flujo::RtsCts {
            usb.control_salida(0x40, PONER_MODO, 0x000a, 0, &[])?;
        }
        Ok(*modo)
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        if self.sin_modem {
            return Ok(());
        }
        let mcr = if dtr { uart::MCR_DTR } else { 0 } | if rts { uart::MCR_RTS } else { 0 };
        usb.control_salida(0x40, PONER_MODEM, u16::from(mcr), 4, &[])
    }

    fn corte(&self, _usb: &Usb, _activo: bool) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("mandar un corte con el SPCP8x5"))
    }

    fn lineas(&self, usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        if self.sin_modem {
            return Err(Fallo::no_soportado("leer las líneas de este SPCP825"));
        }
        let mut b = [0u8; 1];
        if usb.control_entrada(0xc0, LEER_ESTADO, 0, 6, &mut b)? != 1 {
            return Err(Fallo::protocolo("el SPCP8x5 no contestó sus líneas"));
        }
        Ok(uart::lineas(b[0]))
    }
}
