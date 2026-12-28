//! ConnectTech WhiteHEAT: cuatro puertos, cada uno con su par de puntos, y un
//! quinto par por el que van las órdenes y sus respuestas. Se le sube el
//! firmware y vuelve a aparecer.

use alloc::string::String;
use alloc::sync::Arc;

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{Flujo, InfoSerie, LineasSerie, ModoSerial, Paradas, Paridad};
use controlador::{Causa, Fallo};

const ABRIR: u8 = 1;
const CERRAR: u8 = 2;
const PROGRAMAR: u8 = 3;
const PONER_RTS: u8 = 4;
const PONER_DTR: u8 = 5;
const CORTE: u8 = 6;
const PURGAR: u8 = 9;
const LEER_DTR_RTS: u8 = 10;
const DATOS_DEL_EQUIPO: u8 = 11;
const AVISAR_ENVIADO: u8 = 12;
const EVENTO: u8 = 13;
const HECHO: u8 = 16;
const FALLO: u8 = 17;
const PLAZO_MS: u32 = 2_000;
const MAXIMO: u32 = 460_800;

/// El par de puntos de las órdenes.
pub struct Mandos {
    salida: u8,
    entrada: u8,
    turno: Mutex<()>,
}

impl Mandos {
    pub fn nuevo(entrada: u8, salida: u8) -> Mandos {
        Mandos { salida, entrada, turno: Mutex::new(()) }
    }

    /// Manda una orden y espera su respuesta; devuelve el segundo byte de ella.
    fn orden(&self, usb: &Usb, orden: u8, datos: &[u8]) -> Result<u8, Fallo> {
        let _turno = self.turno.tomar();
        let mut pedido = alloc::vec![orden];
        pedido.extend_from_slice(datos);
        usb.aparato().escribir(self.salida, &pedido, PLAZO_MS).map_err(|f| f.en("mandar una orden al WhiteHEAT"))?;
        // Entre la orden y su respuesta pueden venir avisos de los puertos.
        for _ in 0..8 {
            let mut r = [0u8; 64];
            let n = usb.aparato().leer(self.entrada, &mut r, PLAZO_MS).map_err(|f| f.en("la respuesta del WhiteHEAT"))?;
            match r.get(..n).and_then(<[u8]>::first) {
                Some(&HECHO) => return Ok(if n > 1 { r[1] } else { 0 }),
                Some(&LEER_DTR_RTS) if orden == LEER_DTR_RTS && n > 1 => return Ok(r[1]),
                Some(&c) if c == orden && orden == DATOS_DEL_EQUIPO && n > 3 => return Ok(r[2]),
                Some(&FALLO) => {
                    return Err(Fallo::nuevo(Causa::Rechazado, alloc::format!("el WhiteHEAT rechazó la orden {}", orden)));
                }
                Some(&EVENTO) | None => {}
                Some(&otra) => return Err(Fallo::protocolo(alloc::format!("el WhiteHEAT contestó {} a la orden {}", otra, orden))),
            }
        }
        Err(Fallo::plazo("la respuesta del WhiteHEAT"))
    }

    /// Comprueba que el firmware contesta; devuelve su versión mayor.
    pub fn comprobar(&self, usb: &Usb) -> Result<u8, Fallo> {
        self.orden(usb, DATOS_DEL_EQUIPO, &[0])
    }
}

pub struct Whiteheat {
    /// El puerto, desde 1.
    puerto: u8,
    mandos: Arc<Mandos>,
}

impl Whiteheat {
    pub fn nuevo(indice: usize, mandos: Arc<Mandos>) -> Whiteheat {
        Whiteheat { puerto: indice as u8 + 1, mandos }
    }

    fn orden(&self, usb: &Usb, orden: u8, resto: &[u8]) -> Result<(), Fallo> {
        let mut datos = alloc::vec![self.puerto];
        datos.extend_from_slice(resto);
        self.mandos.orden(usb, orden, &datos).map(|_| ())
    }
}

impl Chip for Whiteheat {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from("ConnectTech WhiteHEAT"),
            baudios_minimos: 50,
            baudios_maximos: MAXIMO,
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        self.orden(usb, ABRIR, &[])?;
        self.orden(usb, PURGAR, &[0x03])
    }

    fn cerrar(&self, usb: &Usb) {
        let _ = self.orden(usb, AVISAR_ENVIADO, &[]);
        let _ = self.orden(usb, CERRAR, &[]);
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        if !(50..=MAXIMO).contains(&modo.baudios) {
            return Err(Fallo::nuevo(Causa::Argumento, "el WhiteHEAT genera de 50 a 460800 baudios"));
        }
        if modo.paradas == Paradas::UnaYMedia || modo.flujo == Flujo::DtrDsr {
            return Err(Fallo::no_soportado("ese formato en el WhiteHEAT"));
        }
        let paridad = match modo.paridad {
            Paridad::Ninguna => b'n',
            Paridad::Par => b'e',
            Paridad::Impar => b'o',
            Paridad::Espacio => b'0',
            Paridad::Marca => b'1',
        };
        let [a, b, c, d] = modo.baudios.to_le_bytes();
        let paradas = if modo.paradas == Paradas::Dos { 2 } else { 1 };
        let por_letras = if modo.flujo == Flujo::XonXoff { b'b' } else { b'n' };
        let por_cables = if modo.flujo == Flujo::RtsCts { 0x88 } else { 0 };
        self.orden(usb, PROGRAMAR, &[a, b, c, d, modo.bits, paradas, paridad, por_letras, 0x13, 0x11, por_cables, 0])?;
        Ok(*modo)
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        self.orden(usb, PONER_DTR, &[u8::from(dtr)])?;
        self.orden(usb, PONER_RTS, &[u8::from(rts)])
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        self.orden(usb, CORTE, &[u8::from(activo)])
    }

    fn lineas(&self, _usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        Err(Fallo::no_soportado("leer las líneas del WhiteHEAT"))
    }
}
