//! Lo que manda el chip por cada trama recibida: cabecera PLCP, la trama con su
//! FCS, el estado de la radio y el del MAC. En un agregado, la PLCP va solo en
//! la primera y el estado de la radio solo en la última (I-096).

use alloc::vec::Vec;

use atheros_hal::trama as ieee;
use controlador::familias::wifi::{Ancho, Formato, TASAS_LEGADAS, Tasa, Trama, recibida};

const PLCP: usize = 12;
const RADIO: usize = 20;
const ESTADO: usize = 4;

const POSICION: u8 = 0x30;
const PRIMERA: u8 = 0x20;
const ULTIMA: u8 = 0x10;
const SOLA: u8 = 0x00;

const ERROR_DESCIFRADO: u8 = 0x04;
const ERROR_FCS: u8 = 0x08;
const ERROR_OTRO_DESTINO: u8 = 0x10;
const ERROR_PLCP: u8 = 0x20;
const ERROR_MICHAEL: u8 = 0x40;

const CIFRADO_EQUIPO: u8 = 0x8;
const CIFRADO_TKIP: u8 = 0x2;

/// Lo que se quiere recibir aunque venga mal.
#[derive(Clone, Copy, Default)]
pub struct Admite {
    pub fcs_mal: bool,
    /// Monitor: tramas para otros y sin descifrar.
    pub ajenas: bool,
}

/// Lo que el controlador sabe además de la trama.
#[derive(Clone, Copy)]
pub struct Oido {
    pub mhz: u16,
    /// Ruido de fondo de cada cadena, en dBm.
    pub ruido: [i8; 3],
    pub buscando: bool,
}

#[derive(Default)]
pub struct Recepcion {
    /// La PLCP de la primera del agregado.
    plcp: Option<[u8; PLCP]>,
    ampdu: u32,
    pub descartadas: u64,
}

/// La tasa según la modulación del estado y la PLCP.
fn tasa(estado: u8, plcp: &[u8; PLCP]) -> Option<Tasa> {
    Some(match estado & 0x3 {
        0 => {
            let x100k = match plcp[0] {
                0x0a => 10,
                0x14 => 20,
                0x37 => 55,
                0x6e => 110,
                _ => return None,
            };
            Tasa::Legado { x100k, preambulo_corto: estado & 0x08 != 0 }
        }
        2 => Tasa::Ht {
            mcs: (plcp[3] & 0x7f).min(31),
            ancho: if plcp[3] & 0x80 != 0 { Ancho::M40 } else { Ancho::M20 },
            gi_corto: plcp[6] & 0x80 != 0,
        },
        _ => {
            let i = [0xbu8, 0xf, 0xa, 0xe, 0x9, 0xd, 0x8, 0xc].iter().position(|&c| c == plcp[0] & 0xf)?;
            Tasa::Legado { x100k: TASAS_LEGADAS[4 + i], preambulo_corto: false }
        }
    })
}

/// La potencia de una lectura de la radio, como la entiende el chip.
fn rssi(v: u8) -> i16 {
    if v & 0x80 != 0 { i16::from((!v & 0x7f).wrapping_add(1) & 0x7f) } else { i16::from(v) }
}

fn dbm(ruido: i8, v: u8) -> i8 {
    (i16::from(ruido) + rssi(v)).clamp(-127, 0) as i8
}

impl Recepcion {
    /// Una trama con sus estados, como llega del firmware.
    pub fn abrir(&mut self, d: &[u8], admite: Admite, o: &Oido) -> Option<Trama> {
        let t = self.abrir_dato(d, admite, o);
        if t.is_none() {
            self.descartadas = self.descartadas.wrapping_add(1);
        }
        t
    }

    fn abrir_dato(&mut self, d: &[u8], admite: Admite, o: &Oido) -> Option<Trama> {
        let (cuerpo, mac) = d.split_at_checked(d.len().checked_sub(ESTADO)?)?;
        let (sa, da, error, estado) = (mac[0], mac[1], mac[2], mac[3]);
        let posicion = estado & POSICION;
        let mut desde = 0;
        let mut hasta = cuerpo.len();
        let mut radio = None;
        if posicion == PRIMERA || posicion == SOLA {
            let p: [u8; PLCP] = cuerpo.get(..PLCP)?.try_into().ok()?;
            self.plcp = Some(p);
            desde = PLCP;
        }
        if posicion == PRIMERA {
            self.ampdu = self.ampdu.wrapping_add(1);
        }
        if posicion == ULTIMA || posicion == SOLA {
            hasta = hasta.checked_sub(RADIO)?;
            radio = cuerpo.get(hasta..);
        }
        let plcp = self.plcp?;
        let trama = cuerpo.get(desde..hasta)?;
        if trama.len() < 14 {
            return None;
        }
        if error & ERROR_OTRO_DESTINO != 0 && !admite.ajenas
            || error & (ERROR_PLCP | ERROR_FCS) != 0 && !admite.fcs_mal
            || error & ERROR_DESCIFRADO != 0 && !admite.ajenas
            || error & !(ERROR_MICHAEL | ERROR_FCS | ERROR_OTRO_DESTINO | ERROR_DESCIFRADO | ERROR_PLCP) != 0
        {
            return None;
        }
        let datos = Vec::from(&trama[..trama.len() - 4]);

        let mut marcas = 0;
        let mut indice_clave = None;
        // En los dos bits altos de las direcciones va cómo la descifró.
        let cifrado = (sa & 0xc0) >> 4 | (da & 0xc0) >> 6;
        if cifrado != 0 && cifrado & CIFRADO_EQUIPO == 0 {
            if error & ERROR_DESCIFRADO == 0 {
                marcas |= recibida::DESCIFRADA;
                indice_clave = ieee::largo_cabecera(&datos).and_then(|c| datos.get(c + 3)).map(|b| b >> 6);
            }
            if cifrado == CIFRADO_TKIP && error & ERROR_MICHAEL != 0 {
                marcas |= recibida::MICHAEL_MAL;
            }
        }
        if error & (ERROR_FCS | ERROR_PLCP) != 0 {
            marcas |= recibida::FCS_MAL;
        }
        if posicion != SOLA {
            marcas |= recibida::EN_AMPDU;
        }
        if o.buscando {
            marcas |= recibida::EN_BUSQUEDA;
        }
        let (mut senal, mut senal_antena) = (0i8, [0i8; 4]);
        if let Some(r) = radio {
            senal = dbm(o.ruido[0], *r.get(6)?);
            for i in 0..3 {
                // 0x80: esa cadena no midió.
                if let Some(&v) = r.get(i).filter(|&&v| v != 0x80) {
                    senal_antena[i] = dbm(o.ruido[i], v);
                }
            }
        }
        Some(Trama {
            datos,
            formato: Formato::Dot11,
            interfaz: None,
            enlace: None,
            estacion: None,
            mhz: o.mhz,
            senal,
            senal_antena,
            ruido: o.ruido[0],
            tasa: tasa(estado, &plcp),
            marcas,
            pn: None,
            indice_clave,
            tid: None,
            tsf: 0,
            ampdu: if posicion != SOLA { self.ampdu } else { 0 },
        })
    }
}
