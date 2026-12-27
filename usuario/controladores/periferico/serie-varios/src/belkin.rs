//! Belkin F5U103 y los Peracom, GoHubs y HandyLink iguales. Cada ajuste es un
//! pedido de fabricante con el valor; el estado llega por interrupción.

use alloc::string::String;

use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::uart;
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{Flujo, InfoSerie, ModoSerial, Paradas, Paridad};
use controlador::{Causa, Fallo};

const VELOCIDAD: u8 = 0;
const PARADAS: u8 = 1;
const BITS: u8 = 2;
const PARIDAD: u8 = 3;
const DTR: u8 = 10;
const RTS: u8 = 11;
const CORTE: u8 = 12;
const CONTROL_DE_FLUJO: u8 = 16;

const FLUJO_CTS: u16 = 0x0001;
const FLUJO_DSR: u16 = 0x0002;
const FLUJO_DTR: u16 = 0x0008;
const FLUJO_RTS: u16 = 0x0010;
const FLUJO_XON_AL_ENVIAR: u16 = 0x0080;
const FLUJO_XON_AL_RECIBIR: u16 = 0x0100;

pub struct Belkin;

fn poner(usb: &Usb, pedido: u8, valor: u16) -> Result<(), Fallo> {
    usb.fabricante_salida(pedido, valor, 0, &[])
}

impl Chip for Belkin {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from("Belkin USB serie"),
            baudios_minimos: 4,
            baudios_maximos: 230_400,
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        if !(4..=230_400).contains(&modo.baudios) {
            return Err(Fallo::nuevo(Causa::Argumento, "el adaptador Belkin genera de 4 a 230400 baudios"));
        }
        if !(5..=8).contains(&modo.bits) || modo.paradas == Paradas::UnaYMedia {
            return Err(Fallo::no_soportado("ese formato en el adaptador Belkin"));
        }
        let divisor = (230_400 / modo.baudios).max(1);
        poner(usb, VELOCIDAD, divisor as u16)?;
        let paridad = match modo.paridad {
            Paridad::Ninguna => 0,
            Paridad::Par => 1,
            Paridad::Impar => 2,
            Paridad::Marca => 3,
            Paridad::Espacio => 4,
        };
        poner(usb, PARIDAD, paridad)?;
        poner(usb, BITS, u16::from(modo.bits - 5))?;
        poner(usb, PARADAS, u16::from(modo.paradas == Paradas::Dos))?;
        let flujo = match modo.flujo {
            Flujo::Ninguno => 0,
            Flujo::RtsCts => FLUJO_CTS | FLUJO_RTS,
            Flujo::DtrDsr => FLUJO_DSR | FLUJO_DTR,
            Flujo::XonXoff => FLUJO_XON_AL_ENVIAR | FLUJO_XON_AL_RECIBIR,
        };
        poner(usb, CONTROL_DE_FLUJO, flujo)?;
        Ok(ModoSerial { baudios: 230_400 / divisor, ..*modo })
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        poner(usb, DTR, u16::from(dtr))?;
        poner(usb, RTS, u16::from(rts))
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        poner(usb, CORTE, u16::from(activo))
    }

    /// El byte 2 es el estado de la línea y el 3 el del módem.
    fn estado(&self, paquete: &[u8], recibido: &mut Recibido) {
        let &[_, _, lsr, msr, ..] = paquete else { return };
        recibido.lineas = Some(uart::lineas(msr));
        uart::anotar(lsr, recibido);
    }
}
