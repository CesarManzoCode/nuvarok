//! KLSI KL5KUSB105 (PalmConnect): lo que va y lo que viene lleva su largo en
//! los dos primeros bytes. No maneja DTR ni RTS.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{Flujo, InfoSerie, LineasSerie, ModoSerial, Paradas, Paridad};
use controlador::{Causa, Fallo};

const PONER: u8 = 1;
const PREGUNTAR: u8 = 2;
const CONFIGURAR: u8 = 3;
const LEER_SI: u16 = 3;
const LEER_NO: u16 = 2;
/// Datos por transferencia: un paquete de 64 menos el largo.
const DATOS: usize = 62;

const RITMOS: [(u32, u8); 10] = [
    (600, 0x0b),
    (1200, 0x0a),
    (2400, 0x09),
    (4800, 0x08),
    (9600, 0x06),
    (14400, 0x05),
    (19200, 0x04),
    (38400, 0x02),
    (57600, 0x01),
    (115_200, 0x00),
];

#[derive(Default)]
pub struct Klsi {
    turno: Mutex<()>,
}

impl Chip for Klsi {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from("KL5KUSB105, sin DTR ni RTS"),
            baudios_minimos: 600,
            baudios_maximos: 115_200,
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        usb.control_salida(0x41, CONFIGURAR, LEER_SI, 0, &[])
    }

    fn cerrar(&self, usb: &Usb) {
        let _ = usb.control_salida(0x41, CONFIGURAR, LEER_NO, 0, &[]);
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        let Some(&(_, ritmo)) = RITMOS.iter().find(|(b, _)| *b == modo.baudios) else {
            return Err(Fallo::nuevo(Causa::Argumento, "el KL5KUSB105 solo genera los ritmos normales de 600 a 115200"));
        };
        if !(7..=8).contains(&modo.bits)
            || modo.paridad != Paridad::Ninguna
            || modo.paradas != Paradas::Una
            || modo.flujo != Flujo::Ninguno
        {
            return Err(Fallo::no_soportado("otro formato que 7N1 u 8N1 en el KL5KUSB105"));
        }
        let _turno = self.turno.tomar();
        usb.control_salida(0x41, PONER, 0, 0, &[5, ritmo, modo.bits, 0, 1])?;
        Ok(*modo)
    }

    fn dtr_rts(&self, _usb: &Usb, _dtr: bool, _rts: bool) -> Result<(), Fallo> {
        Ok(())
    }

    fn corte(&self, _usb: &Usb, _activo: bool) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("mandar un corte con el KL5KUSB105"))
    }

    fn lineas(&self, usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        let mut b = [0u8; 2];
        if usb.control_entrada(0xc0, PREGUNTAR, 0, 0, &mut b)? != 2 {
            return Err(Fallo::protocolo("el KL5KUSB105 no contestó sus líneas"));
        }
        // La fuente usa los mismos dos bits para CTS y DSR.
        let alta = u16::from_le_bytes(b) & 0x30 != 0;
        Ok(LineasSerie { cts: alta, dsr: alta, ri: false, cd: false })
    }

    fn datos(&self, paquete: &mut Vec<u8>, _recibido: &mut Recibido) {
        let largo = match paquete.get(..2) {
            Some(c) => usize::from(u16::from_le_bytes([c[0], c[1]])),
            None => {
                paquete.clear();
                return;
            }
        };
        paquete.drain(..2);
        paquete.truncate(largo);
    }

    fn sitio(&self, _usb: &Usb) -> Result<Option<usize>, Fallo> {
        Ok(Some(DATOS))
    }

    fn enmarcar_trozo(&self, trozo: &[u8]) -> Option<Vec<u8>> {
        let mut m = Vec::with_capacity(trozo.len() + 2);
        m.extend_from_slice(&(trozo.len() as u16).to_le_bytes());
        m.extend_from_slice(trozo);
        Some(m)
    }

    fn largo_de_escritura(&self) -> usize {
        DATOS + 2
    }
}
