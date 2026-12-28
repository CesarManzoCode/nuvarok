//! Quatech SSU-100 (un puerto) y la segunda generación (SSU2, DSU2, QSU2 y
//! ESU2, de 1 a 8 puertos). Los de segunda generación mandan lo de todos sus
//! puertos por un mismo punto, con marcas que dicen de cuál es lo que sigue.

use alloc::sync::Arc;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::uart;
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{Flujo, InfoSerie, LineasSerie, ModoSerial, Paradas, Paridad};
use controlador::{Causa, Fallo};

const ABRIR_CERRAR: u8 = 0xca;
const APARATO: u8 = 0xc2;
const REGISTRO: u8 = 0xc0;
const NIVEL_PREVIO: u8 = 0xcc;
const AUTOMATICO: u8 = 0xcd;
const PONER_UART: u8 = 0xc1;
const VACIAR: u8 = 0xc4;
const FLUJO_POR_CABLES: u8 = 0xc5;
const FLUJO_POR_LETRAS: u8 = 0xc6;
const CORTE: u8 = 0xc8;
const MODO_ELECTRICO: u8 = 0xe1;
const RS232: u16 = 0x40;
/// El byte que se repite al empezar una marca.
const MARCA: u8 = 0x1b;
const MAX_PUERTOS: usize = 8;
/// Datos por transferencia de la segunda generación: 512 menos el encabezado.
const DATOS: usize = 507;

fn orden(usb: &Usb, pedido: u8, valor: u16, indice: u16) -> Result<(), Fallo> {
    usb.control_salida(0x40, pedido, valor, indice, &[])
}

/// Enciende la segunda generación.
pub fn encender(usb: &Usb) -> Result<(), Fallo> {
    orden(usb, APARATO, 0x8000, 0).map_err(|f| f.en("encender el Quatech"))
}

/// Deja el SSU-100 en RS-232.
pub fn preparar_ssu(usb: &Usb) -> Result<(), Fallo> {
    fn leer(usb: &Usb) -> Result<[u8; 3], Fallo> {
        let mut b = [0u8; 3];
        if usb.control_entrada(0xc0, APARATO, 0, 0, &mut b)? != 3 {
            return Err(Fallo::protocolo("el SSU-100 no contestó su configuración"));
        }
        Ok(b)
    }
    let poner = |b: [u8; 3]| orden(usb, APARATO, u16::from_le_bytes([b[0], b[1]]), 0);
    let mut b = leer(usb)?;
    b[1] &= !0x80;
    poner(b)?;
    orden(usb, NIVEL_PREVIO, 128, 0)?;
    orden(usb, AUTOMATICO, 0, 0)?;
    let mut b = leer(usb)?;
    b[0] &= !(0x03 | 0xc0);
    b[0] |= 0x02;
    b[1] &= !0x41;
    poner(b)
}

/// Lo que comparten los puertos de un aparato de segunda generación.
#[derive(Default)]
pub struct Compartido {
    estado: Mutex<Estado>,
}

#[derive(Default)]
struct Estado {
    /// De qué puerto es lo que está llegando.
    actual: usize,
    /// Errores que llegaron por la transferencia de otro puerto.
    errores: [u8; MAX_PUERTOS],
}

pub struct Quatech {
    puerto: usize,
    /// `None` en el SSU-100.
    comun: Option<Arc<Compartido>>,
}

impl Quatech {
    pub fn ssu() -> Quatech {
        Quatech { puerto: 0, comun: None }
    }

    pub fn de_segunda(puerto: usize, comun: Arc<Compartido>) -> Quatech {
        Quatech { puerto: puerto.min(MAX_PUERTOS - 1), comun: Some(comun) }
    }

    fn maximo(&self) -> u32 {
        if self.comun.is_some() { 921_600 } else { 460_800 }
    }

    fn leer_registro(&self, usb: &Usb, registro: u16) -> Result<u8, Fallo> {
        let mut b = [0u8; 1];
        if usb.control_entrada(0xc0, REGISTRO, registro, self.puerto as u16, &mut b)? != 1 {
            return Err(Fallo::protocolo("el Quatech no contestó un registro"));
        }
        Ok(b[0])
    }

    fn programar(&self, usb: &Usb, divisor: u16, lcr: u8) -> Result<(), Fallo> {
        orden(usb, PONER_UART, divisor, u16::from(lcr) << 8 | self.puerto as u16)
    }
}

impl Chip for Quatech {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from(if self.comun.is_some() { "Quatech de segunda generación" } else { "Quatech SSU-100" }),
            baudios_minimos: 50,
            baudios_maximos: self.maximo(),
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        let puerto = self.puerto as u16;
        let mut b = [0u8; 2];
        let valor = if self.comun.is_some() {
            orden(usb, MODO_ELECTRICO, RS232, puerto)?;
            0
        } else {
            1
        };
        if usb.control_entrada(0xc0, ABRIR_CERRAR, valor, puerto, &mut b)? != 2 {
            return Err(Fallo::protocolo("el Quatech no abrió el canal"));
        }
        // 9600 8N1.
        self.programar(usb, (self.maximo() / 9600) as u16, 3)
    }

    fn cerrar(&self, usb: &Usb) {
        if self.comun.is_some() {
            let puerto = self.puerto as u16;
            let _ = orden(usb, VACIAR, 1, puerto);
            let _ = orden(usb, VACIAR, 0, puerto);
            let _ = orden(usb, ABRIR_CERRAR, 0, puerto);
        }
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        let maximo = self.maximo();
        if !(50..=maximo).contains(&modo.baudios) {
            return Err(Fallo::nuevo(Causa::Argumento, "velocidad fuera de lo que genera el Quatech"));
        }
        let paridad = match modo.paridad {
            Paridad::Ninguna => 0x00,
            Paridad::Impar => uart::LCR_PARIDAD,
            Paridad::Par => uart::LCR_PARIDAD | uart::LCR_PAR,
            Paridad::Marca | Paridad::Espacio => return Err(Fallo::no_soportado("esa paridad en el Quatech")),
        };
        if modo.paradas != Paradas::Una || modo.flujo == Flujo::DtrDsr {
            return Err(Fallo::no_soportado("ese formato en el Quatech"));
        }
        let mut divisor = maximo / modo.baudios;
        if (maximo % modo.baudios) * 2 >= modo.baudios && modo.baudios != 110 {
            divisor += 1;
        }
        let divisor = divisor.clamp(1, 0xffff);
        let lcr = modo.bits.saturating_sub(5) & 0x03 | paridad;
        self.programar(usb, divisor as u16, lcr)?;
        let puerto = self.puerto as u16;
        let cables = if modo.flujo == Flujo::RtsCts { 0x0210 } else { 0 };
        orden(usb, FLUJO_POR_CABLES, cables, puerto)?;
        let letras = if modo.flujo == Flujo::XonXoff { 0x1113 } else { 0 };
        orden(usb, FLUJO_POR_LETRAS, letras, puerto)?;
        Ok(ModoSerial { baudios: maximo / divisor, ..*modo })
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        let mcr = if dtr { uart::MCR_DTR } else { 0 } | if rts { uart::MCR_RTS } else { 0 };
        orden(usb, REGISTRO, u16::from(mcr) << 8 | uart::MCR, self.puerto as u16)
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        if self.comun.is_none() {
            return Err(Fallo::no_soportado("mandar un corte con el SSU-100"));
        }
        orden(usb, CORTE, u16::from(activo), self.puerto as u16)
    }

    fn lineas(&self, usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        Ok(uart::lineas(self.leer_registro(usb, uart::MSR)?))
    }

    /// El SSU-100: un estado puede venir al principio del paquete.
    fn datos(&self, paquete: &mut Vec<u8>, recibido: &mut Recibido) {
        let &[MARCA, MARCA, que @ (0 | 1), valor, ..] = paquete.as_slice() else { return };
        if que == 0 {
            uart::anotar(valor, recibido);
        } else {
            recibido.lineas = Some(uart::lineas(valor));
        }
        paquete.drain(..4);
    }

    fn repartir(&self, paquete: &mut Vec<u8>, recibido: &mut Recibido) -> Vec<(usize, Vec<u8>)> {
        let Some(comun) = &self.comun else {
            self.datos(paquete, recibido);
            return Vec::new();
        };
        let mut e = comun.estado.tomar();
        let todo = core::mem::take(paquete);
        let mut salidas: [Vec<u8>; MAX_PUERTOS] = Default::default();
        let mut resto = todo.as_slice();
        while let Some((&primero, sigue)) = resto.split_first() {
            let actual = e.actual;
            match resto {
                [MARCA, MARCA, 0, lsr, cola @ ..] => {
                    // Con un corte, lo demás no vale.
                    let lsr = if lsr & uart::LSR_CORTE != 0 { lsr & (uart::LSR_CORTE | uart::LSR_DESBORDE) } else { *lsr };
                    e.errores[actual] |= lsr;
                    resto = cola;
                }
                // Las líneas se le preguntan al aparato cuando se piden.
                [MARCA, MARCA, 1, _, cola @ ..] => resto = cola,
                [MARCA, MARCA, 2, _, _, cola @ ..] => resto = cola,
                [MARCA, MARCA, 3, nuevo, cola @ ..] => {
                    if usize::from(*nuevo) < MAX_PUERTOS {
                        e.actual = usize::from(*nuevo);
                    }
                    resto = cola;
                }
                [MARCA, MARCA, 4 | 5, cola @ ..] => resto = cola,
                // La marca escapada: eran datos.
                [MARCA, MARCA, 0xff, cola @ ..] => {
                    salidas[actual].extend_from_slice(&[MARCA, MARCA]);
                    resto = cola;
                }
                _ => {
                    salidas[actual].push(primero);
                    resto = sigue;
                }
            }
        }
        let errores = core::mem::take(&mut e.errores[self.puerto]);
        uart::anotar(errores, recibido);
        let mut ajenos = Vec::new();
        for (i, datos) in salidas.into_iter().enumerate() {
            if i == self.puerto {
                *paquete = datos;
            } else if !datos.is_empty() {
                ajenos.push((i, datos));
            }
        }
        ajenos
    }

    fn sitio(&self, _usb: &Usb) -> Result<Option<usize>, Fallo> {
        Ok(self.comun.as_ref().map(|_| DATOS))
    }

    fn enmarcar_trozo(&self, trozo: &[u8]) -> Option<Vec<u8>> {
        self.comun.as_ref()?;
        let mut m = Vec::with_capacity(trozo.len() + 5);
        m.extend_from_slice(&[MARCA, MARCA, self.puerto as u8]);
        m.extend_from_slice(&(trozo.len() as u16).to_le_bytes());
        m.extend_from_slice(trozo);
        Some(m)
    }
}
