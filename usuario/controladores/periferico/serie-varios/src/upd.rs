//! Renesas uPD78F0730: cada orden es un pedido de control con su código en el
//! primer byte.

use alloc::string::String;

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{Flujo, InfoSerie, LineasSerie, ModoSerial, Paradas, Paridad};
use controlador::{Causa, Fallo};

const FORMATO: u8 = 0x00;
const SENALES: u8 = 0x01;
const ABRIR: u8 = 0x03;
const RTS: u8 = 0x01;
const DTR: u8 = 0x02;
const CORTE: u8 = 0x04;
const RITMOS: [u32; 8] = [2400, 4800, 9600, 19200, 38400, 57600, 115_200, 153_600];

#[derive(Default)]
pub struct Upd {
    senales: Mutex<u8>,
}

fn orden(usb: &Usb, datos: &[u8]) -> Result<(), Fallo> {
    usb.control_salida(0x40, 0, 0, 0, datos)
}

impl Upd {
    fn senalar(&self, usb: &Usb, quitar: u8, poner: u8) -> Result<(), Fallo> {
        let mut s = self.senales.tomar();
        *s = *s & !quitar | poner;
        orden(usb, &[SENALES, *s])
    }
}

impl Chip for Upd {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from("uPD78F0730"),
            baudios_minimos: 2400,
            baudios_maximos: 153_600,
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        orden(usb, &[ABRIR, 1])
    }

    fn cerrar(&self, usb: &Usb) {
        let _ = orden(usb, &[ABRIR, 0]);
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        if !RITMOS.contains(&modo.baudios) {
            return Err(Fallo::nuevo(Causa::Argumento, "el uPD78F0730 solo genera los ritmos normales de 2400 a 153600"));
        }
        let paridad = match modo.paridad {
            Paridad::Ninguna => 0x00,
            Paridad::Par => 0x04,
            Paridad::Impar => 0x08,
            Paridad::Marca | Paridad::Espacio => return Err(Fallo::no_soportado("esa paridad en el uPD78F0730")),
        };
        if !(7..=8).contains(&modo.bits) || modo.paradas == Paradas::UnaYMedia || modo.flujo != Flujo::Ninguno {
            return Err(Fallo::no_soportado("ese formato en el uPD78F0730"));
        }
        let parametros = u8::from(modo.bits == 8) | if modo.paradas == Paradas::Dos { 0x02 } else { 0 } | paridad;
        let [a, b, c, d] = modo.baudios.to_le_bytes();
        orden(usb, &[FORMATO, a, b, c, d, parametros])?;
        Ok(*modo)
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        self.senalar(usb, DTR | RTS, if dtr { DTR } else { 0 } | if rts { RTS } else { 0 })
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        let (quitar, poner) = if activo { (0, CORTE) } else { (CORTE, 0) };
        self.senalar(usb, quitar, poner)
    }

    fn lineas(&self, _usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        Err(Fallo::no_soportado("leer las líneas del uPD78F0730"))
    }
}
