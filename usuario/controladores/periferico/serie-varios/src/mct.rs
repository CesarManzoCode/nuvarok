//! MCT U232 (Magic Control Technology, y los D-Link, Sitecom y Belkin F5U109
//! que lo llevan). Los datos que llegan vienen por el primer punto de
//! interrupción y el estado por el segundo.

use alloc::string::String;

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::uart;
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{Flujo, InfoSerie, LineasSerie, ModoSerial, Paradas, Paridad};
use controlador::{Causa, Fallo};

const LEER_MODEM: u8 = 2;
const PONER_VELOCIDAD: u8 = 5;
const PONER_FORMATO: u8 = 7;
const PONER_MODEM: u8 = 10;
/// El controlador del fabricante lo manda tras cada cambio de velocidad.
const DESCONOCIDO: u8 = 11;
const PONER_CTS: u8 = 12;

const CORTE: u8 = 0x40;
const MCR_NINGUNA: u8 = 0x08;

/// Los ritmos y el código que usan Sitecom y Belkin.
const CODIGOS: [(u32, u32); 10] = [
    (300, 0x01),
    (600, 0x02),
    (1200, 0x03),
    (2400, 0x04),
    (4800, 0x06),
    (9600, 0x08),
    (19200, 0x09),
    (38400, 0x0a),
    (57600, 0x0b),
    (115_200, 0x0c),
];

pub struct Mct {
    /// El Sitecom no admite más de 16 bytes por transferencia de salida.
    sitecom: bool,
    /// Los que reciben un código en vez del divisor de 115200.
    por_codigo: bool,
    lcr: Mutex<u8>,
}

impl Mct {
    pub fn nuevo(producto: u16) -> Mct {
        Mct { sitecom: producto == 0x0230, por_codigo: matches!(producto, 0x0230 | 0x0109), lcr: Mutex::new(3) }
    }

    fn poner(&self, usb: &Usb, pedido: u8, datos: &[u8]) -> Result<(), Fallo> {
        usb.control_salida(0x40, pedido, 0, 0, datos)
    }
}

impl Chip for Mct {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from("MCT U232"),
            baudios_minimos: 300,
            baudios_maximos: 115_200,
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn largo_de_escritura(&self) -> usize {
        if self.sitecom { 16 } else { 4096 }
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        let Some(&(_, codigo)) = CODIGOS.iter().find(|(b, _)| *b == modo.baudios) else {
            return Err(Fallo::nuevo(Causa::Argumento, "el MCT U232 solo genera los ritmos normales de 300 a 115200"));
        };
        if !(5..=8).contains(&modo.bits) || modo.paradas == Paradas::UnaYMedia {
            return Err(Fallo::no_soportado("ese formato en el MCT U232"));
        }
        if !matches!(modo.flujo, Flujo::Ninguno | Flujo::RtsCts) {
            return Err(Fallo::no_soportado("control de flujo que no sea RTS/CTS en el MCT U232"));
        }
        let divisor = if self.por_codigo { codigo } else { 115_200 / modo.baudios };
        self.poner(usb, PONER_VELOCIDAD, &divisor.to_le_bytes())?;
        self.poner(usb, DESCONOCIDO, &[0])?;
        self.poner(usb, PONER_CTS, &[u8::from(modo.flujo == Flujo::RtsCts)])?;
        let mut v = modo.bits - 5;
        v |= match modo.paridad {
            Paridad::Ninguna => 0x00,
            Paridad::Impar => 0x08,
            Paridad::Par => 0x18,
            Paridad::Marca => 0x28,
            Paridad::Espacio => 0x38,
        };
        if modo.paradas == Paradas::Dos {
            v |= 0x04;
        }
        self.poner(usb, PONER_FORMATO, &[v])?;
        *self.lcr.tomar() = v;
        Ok(*modo)
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        let mut v = MCR_NINGUNA;
        if dtr {
            v |= 0x01;
        }
        if rts {
            v |= 0x02;
        }
        self.poner(usb, PONER_MODEM, &[v])
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        let v = *self.lcr.tomar();
        self.poner(usb, PONER_FORMATO, &[if activo { v | CORTE } else { v }])
    }

    fn lineas(&self, usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        let mut b = [0u8; 1];
        if usb.control_entrada(0xc0, LEER_MODEM, 0, 0, &mut b)? != 1 {
            return Err(Fallo::protocolo("el MCT U232 no contestó sus líneas"));
        }
        Ok(uart::lineas(b[0]))
    }

    /// El byte 0 es el estado del módem y el 1 el de la línea.
    fn estado(&self, paquete: &[u8], recibido: &mut Recibido) {
        let &[msr, lsr, ..] = paquete else { return };
        recibido.lineas = Some(uart::lineas(msr));
        uart::anotar(lsr, recibido);
    }
}
