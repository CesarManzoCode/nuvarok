//! Ours Technology OTi-6858. Todo su estado (divisor, formato, DTR y RTS, pines)
//! es un bloque de 8 bytes que se lee y se escribe entero.

use alloc::string::String;

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{Flujo, InfoSerie, LineasSerie, ModoSerial, Paradas, Paridad};
use controlador::{Causa, Fallo};

/// Divisor, formato, algo sin nombre, control, transmisor, pines y lo que hay
/// por leer.
const BLOQUE: usize = 8;
const FORMATO: usize = 2;
const CONTROL: usize = 4;
const TRANSMISOR: usize = 5;
const PINES: usize = 6;
const CONTROL_DTR: u8 = 0x08;
const CONTROL_RTS: u8 = 0x04;
const TRANSMISOR_VACIO: u8 = 0x09;
/// Lo que se pregunta si cabe antes de mandar.
const TROZO: u16 = 64;
const MAXIMO: u32 = 3_000_000;
/// El divisor es de 16 bits sobre 6 MHz.
const MINIMO: u32 = 92;

#[derive(Default)]
pub struct Oti {
    /// Un cambio del bloque a la vez.
    turno: Mutex<()>,
}

impl Oti {
    fn cambiar(&self, usb: &Usb, f: impl FnOnce(&mut [u8; BLOQUE])) -> Result<(), Fallo> {
        let _turno = self.turno.tomar();
        let mut b = [0u8; BLOQUE];
        if usb.control_entrada(0xc0, 1, 0, 0, &mut b)? != BLOQUE {
            return Err(Fallo::protocolo("el OTi-6858 no contestó su estado entero"));
        }
        f(&mut b);
        usb.control_salida(0x40, 0, 0, 0, &b)
    }
}

impl Chip for Oti {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from("OTi-6858"),
            baudios_minimos: MINIMO,
            baudios_maximos: MAXIMO,
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        if !(MINIMO..=MAXIMO).contains(&modo.baudios) {
            return Err(Fallo::nuevo(Causa::Argumento, "el OTi-6858 genera de 92 a 3000000 baudios"));
        }
        if modo.paradas == Paradas::UnaYMedia || !matches!(modo.flujo, Flujo::Ninguno | Flujo::RtsCts) {
            return Err(Fallo::no_soportado("ese formato en el OTi-6858"));
        }
        let divisor = ((96_000_000 + 8 * modo.baudios) / (16 * modo.baudios)).clamp(1, 0xffff);
        let mut formato = modo.bits.saturating_sub(5) & 0x03;
        formato |= match modo.paridad {
            Paridad::Ninguna => 0x00,
            Paridad::Impar => 0x08,
            Paridad::Par => 0x18,
            Paridad::Marca => 0x28,
            Paridad::Espacio => 0x38,
        };
        if modo.paradas == Paradas::Dos {
            formato |= 0x40;
        }
        self.cambiar(usb, |b| {
            [b[0], b[1]] = (divisor as u16).to_le_bytes();
            b[FORMATO] = formato;
            if modo.flujo == Flujo::RtsCts {
                b[CONTROL] |= CONTROL_DTR | CONTROL_RTS;
            }
        })?;
        Ok(ModoSerial { baudios: 96_000_000 / (16 * divisor), ..*modo })
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        self.cambiar(usb, |b| {
            b[CONTROL] &= !(CONTROL_DTR | CONTROL_RTS);
            b[CONTROL] |= if dtr { CONTROL_DTR } else { 0 } | if rts { CONTROL_RTS } else { 0 };
        })
    }

    fn corte(&self, _usb: &Usb, _activo: bool) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("mandar un corte con el OTi-6858"))
    }

    fn sitio(&self, usb: &Usb) -> Result<Option<usize>, Fallo> {
        let mut r = [0u8; 1];
        if usb.control_entrada(0xc1, 0, TROZO, 0, &mut r)? != 1 {
            return Err(Fallo::protocolo("el OTi-6858 no dijo si cabe lo que se manda"));
        }
        Ok(Some(if r[0] == 0 { usize::from(TROZO) } else { 0 }))
    }

    fn estado(&self, paquete: &[u8], recibido: &mut Recibido) {
        if paquete.len() != BLOQUE {
            return;
        }
        let p = paquete[PINES];
        recibido.lineas = Some(LineasSerie { cts: p & 0x10 != 0, dsr: p & 0x08 != 0, ri: p & 0x02 != 0, cd: p & 0x01 != 0 });
        recibido.vacio = Some(paquete[TRANSMISOR] == TRANSMISOR_VACIO);
    }
}
