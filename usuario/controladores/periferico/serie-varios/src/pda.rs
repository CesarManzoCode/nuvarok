//! Keyspan PDA y el Xircom PGSDB9 (y el Entrega igual): un EZ-USB que sin
//! firmware no hace nada. 8N1, velocidades fijas, y antes de mandar hay que
//! preguntar cuánto cabe.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{
    Flujo, InfoSerie, LineasSerie, ModoSerial, Paradas, Paridad,
};
use controlador::{Causa, Fallo};

// Pedidos de fabricante a la interfaz.
const VELOCIDAD: u8 = 0;
const PATAS: u8 = 3;
const CORTE: u8 = 4;
const SITIO: u8 = 6;

const P_DTR: u8 = 1 << 7;
const P_CD: u8 = 1 << 6;
const P_RI: u8 = 1 << 5;
const P_DSR: u8 = 1 << 4;
const P_CTS: u8 = 1 << 3;
const P_RTS: u8 = 1 << 2;

/// Las velocidades que sabe, en el orden de su índice.
const VELOCIDADES: [u32; 10] = [110, 300, 1200, 2400, 4800, 9600, 19_200, 38_400, 57_600, 115_200];

/// El firmware que le toca a un adaptador sin él.
pub fn firmware_de(vendedor: u16) -> &'static str {
    if vendedor == 0x06cd { "keyspan_pda/keyspan_pda.fw" } else { "keyspan_pda/xircom_pgs.fw" }
}

#[derive(Default)]
pub struct Pda {
    /// Lo último que se puso en las patas.
    patas: Mutex<u8>,
}

impl Pda {
    fn orden(&self, usb: &Usb, pedido: u8, valor: u16) -> Result<(), Fallo> {
        usb.control_salida(0x41, pedido, valor, 0, &[])
    }

    fn preguntar(&self, usb: &Usb, pedido: u8) -> Result<u8, Fallo> {
        let mut b = [0u8; 1];
        if usb.control_entrada(0xc1, pedido, 0, 0, &mut b)? != 1 {
            return Err(Fallo::protocolo("el Keyspan PDA no contestó"));
        }
        Ok(b[0])
    }
}

impl Chip for Pda {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from("Keyspan PDA"),
            baudios_minimos: 110,
            baudios_maximos: 115_200,
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        if modo.bits != 8 || modo.paridad != Paridad::Ninguna || modo.paradas != Paradas::Una || modo.flujo != Flujo::Ninguno {
            return Err(Fallo::no_soportado("otra cosa que 8N1 sin control de flujo en el Keyspan PDA"));
        }
        let indice = VELOCIDADES
            .iter()
            .position(|v| *v == modo.baudios)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "el Keyspan PDA solo tiene las velocidades usuales de 110 a 115200"))?;
        self.orden(usb, VELOCIDAD, indice as u16)?;
        Ok(*modo)
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        let mut patas = self.patas.tomar();
        let nuevo = if dtr { P_DTR } else { 0 } | if rts { P_RTS } else { 0 };
        self.orden(usb, PATAS, u16::from(nuevo))?;
        *patas = nuevo;
        Ok(())
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        self.orden(usb, CORTE, u16::from(activo))
    }

    fn lineas(&self, usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        let p = self.preguntar(usb, PATAS)?;
        Ok(LineasSerie { cts: p & P_CTS != 0, dsr: p & P_DSR != 0, ri: p & P_RI != 0, cd: p & P_CD != 0 })
    }

    /// Cada paquete dice si son datos (0) o un aviso (1).
    fn datos(&self, paquete: &mut Vec<u8>, _recibido: &mut Recibido) {
        if paquete.first() == Some(&0) {
            paquete.remove(0);
        } else {
            paquete.clear();
        }
    }

    fn sitio(&self, usb: &Usb) -> Result<Option<usize>, Fallo> {
        Ok(Some(usize::from(self.preguntar(usb, SITIO)?)))
    }
}
