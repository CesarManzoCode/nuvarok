//! La trama EAPOL-Key (IEEE 802.11, 12.7.2) y los trozos (KDE) que lleva dentro.

use alloc::vec::Vec;

use cripto::envoltura;
use cripto::rc4::Rc4;

use crate::derivar::Forma;
use crate::{Cifrado, Elementos, Mac, primeros};

/// Bits de `Key Information`.
pub mod info {
    pub const VERSION: u16 = 7;
    pub const PAREJA: u16 = 1 << 3;
    /// El índice de la de grupo, solo en WPA.
    pub const INDICE: u16 = 3 << 4;
    pub const INSTALAR: u16 = 1 << 6;
    pub const ACUSAR: u16 = 1 << 7;
    pub const MIC: u16 = 1 << 8;
    pub const SEGURA: u16 = 1 << 9;
    pub const ERROR: u16 = 1 << 10;
    pub const PIDE: u16 = 1 << 11;
    pub const DATOS_CIFRADOS: u16 = 1 << 12;
}

const DESCRIPTOR_RSN: u8 = 2;
const DESCRIPTOR_WPA: u8 = 254;
/// Hasta el MIC: la cabecera de 802.1X (4) y los campos fijos (77).
const HASTA_MIC: usize = 81;

/// Una EAPOL-Key leída. Los datos siguen como llegaron, quizá cifrados.
#[derive(Clone, Debug)]
pub struct Llave<'a> {
    pub wpa1: bool,
    pub info: u16,
    pub largo_clave: u16,
    pub contador: u64,
    pub nonce: [u8; 32],
    pub iv: [u8; 16],
    pub rsc: u64,
    pub datos: &'a [u8],
    /// Toda la trama, hasta donde dice medir.
    entera: &'a [u8],
    mic: usize,
}

impl<'a> Llave<'a> {
    /// `mic`: cuánto mide el MIC en el método que se usa.
    pub fn leer(trama: &'a [u8], mic: usize) -> Option<Llave<'a>> {
        let largo = usize::from(u16::from_be_bytes([*trama.get(2)?, *trama.get(3)?]));
        let t = trama.get(..4 + largo)?;
        if t[1] != 3 || t.len() < HASTA_MIC + mic + 2 {
            return None;
        }
        let wpa1 = match t[4] {
            DESCRIPTOR_RSN => false,
            DESCRIPTOR_WPA => true,
            _ => return None,
        };
        let n = usize::from(u16::from_be_bytes([t[HASTA_MIC + mic], t[HASTA_MIC + mic + 1]]));
        let datos = t.get(HASTA_MIC + mic + 2..)?.get(..n)?;
        let mut rsc = [0u8; 8];
        rsc[..6].copy_from_slice(&t[65..71]);
        Some(Llave {
            wpa1,
            info: u16::from_be_bytes([t[5], t[6]]),
            largo_clave: u16::from_be_bytes([t[7], t[8]]),
            contador: u64::from_be_bytes(primeros(&t[9..17])),
            nonce: primeros(&t[17..49]),
            iv: primeros(&t[49..65]),
            rsc: u64::from_le_bytes(rsc),
            datos,
            entera: t,
            mic,
        })
    }

    pub fn tiene(&self, bit: u16) -> bool {
        self.info & bit != 0
    }

    /// Si la firma es la de esa KCK.
    pub fn firma_buena(&self, forma: &Forma, kck: &[u8]) -> bool {
        const CEROS: [u8; 32] = [0; 32];
        let fin = HASTA_MIC + self.mic;
        let (Some(antes), Some(marca), Some(despues)) =
            (self.entera.get(..HASTA_MIC), self.entera.get(HASTA_MIC..fin), self.entera.get(fin..))
        else {
            return false;
        };
        self.tiene(info::MIC)
            && self.mic == forma.mic
            && !marca.is_empty()
            && cripto::igual_constante(&forma.firmar(kck, &[antes, &CEROS[..self.mic.min(32)], despues]), marca)
    }

    /// Los datos en claro. En WPA los de la clave de pareja nunca van cifrados y
    /// los de la de grupo siempre; en RSN lo dice un bit.
    pub fn abrir(&self, kek: &[u8]) -> Option<Vec<u8>> {
        let cifrados = if self.wpa1 { !self.tiene(info::PAREJA) } else { self.tiene(info::DATOS_CIFRADOS) };
        if !cifrados {
            return Some(self.datos.to_vec());
        }
        if self.info & info::VERSION == 1 {
            let mut d = self.datos.to_vec();
            let mut r = Rc4::nuevo(&[&self.iv[..], kek].concat());
            r.saltar(256);
            r.aplicar(&mut d);
            return Some(d);
        }
        envoltura::desenvolver(kek, self.datos)
    }
}

/// Lo que se quiere decir en una EAPOL-Key.
#[derive(Clone, Debug, Default)]
pub struct Armar {
    pub wpa1: bool,
    /// Sin la versión ni los bits de MIC y de datos cifrados.
    pub info: u16,
    pub largo_clave: u16,
    pub contador: u64,
    pub nonce: [u8; 32],
    pub rsc: u64,
    pub datos: Vec<u8>,
}

impl Armar {
    /// La trama entera. `kck`: con qué firmarla; `kek`: con qué cifrar los datos
    /// (con su IV nuevo). `None` si los datos no se pueden cifrar.
    pub fn hacer(&self, forma: &Forma, kck: Option<&[u8]>, kek: Option<(&[u8], [u8; 16])>) -> Option<Vec<u8>> {
        let mut marca = self.info | forma.version;
        let mut iv = [0u8; 16];
        let mut datos = self.datos.clone();
        if let Some((kek, nuevo)) = kek {
            if !self.wpa1 {
                marca |= info::DATOS_CIFRADOS;
            }
            if forma.version == 1 {
                iv = nuevo;
                let mut r = Rc4::nuevo(&[&iv[..], kek].concat());
                r.saltar(256);
                r.aplicar(&mut datos);
            } else {
                rellenar(&mut datos);
                let envuelta = envoltura::envolver(kek, &datos).ok()?;
                cripto::borrar(&mut datos);
                datos = envuelta;
            }
        }
        if kck.is_some() {
            marca |= info::MIC;
        }
        let largo = u16::try_from(HASTA_MIC - 4 + forma.mic + 2 + datos.len()).ok()?;
        // 802.1X-2001 en WPA, 2004 en lo demás; el otro lado acepta cualquiera.
        let mut t = Vec::with_capacity(4 + usize::from(largo));
        t.extend_from_slice(&[if self.wpa1 { 1 } else { 2 }, 3]);
        t.extend_from_slice(&largo.to_be_bytes());
        t.push(if self.wpa1 { DESCRIPTOR_WPA } else { DESCRIPTOR_RSN });
        t.extend_from_slice(&marca.to_be_bytes());
        t.extend_from_slice(&self.largo_clave.to_be_bytes());
        t.extend_from_slice(&self.contador.to_be_bytes());
        t.extend_from_slice(&self.nonce);
        t.extend_from_slice(&iv);
        t.extend_from_slice(&self.rsc.to_le_bytes());
        t.extend_from_slice(&[0; 8]);
        t.resize(HASTA_MIC + forma.mic, 0);
        t.extend_from_slice(&(datos.len() as u16).to_be_bytes());
        t.extend_from_slice(&datos);
        if let Some(kck) = kck {
            let m = forma.firmar(kck, &[&t]);
            t.get_mut(HASTA_MIC..HASTA_MIC + m.len())?.copy_from_slice(&m);
        }
        Some(t)
    }
}

/// El relleno que pide la envoltura: `0xdd` y ceros hasta un múltiplo de 8, con
/// 16 bytes por lo menos.
pub(crate) fn rellenar(datos: &mut Vec<u8>) {
    if datos.len() % 8 != 0 || datos.len() < 16 {
        datos.push(0xdd);
        datos.resize(datos.len().next_multiple_of(8).max(16), 0);
    }
}

/// Los tipos de KDE (`00-0f-ac`).
mod kde {
    pub const GTK: u8 = 1;
    pub const MAC: u8 = 3;
    pub const PMKID: u8 = 4;
    pub const IGTK: u8 = 9;
    pub const BIGTK: u8 = 14;
    pub const GTK_MLO: u8 = 16;
    pub const IGTK_MLO: u8 = 17;
    pub const BIGTK_MLO: u8 = 18;
    pub const ENLACE_MLO: u8 = 19;
}

/// Una clave de grupo tal como se reparte. El índice dice para qué es: 1 a 3 los
/// datos, 4 y 5 la gestión, 6 y 7 las balizas.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaveGrupo {
    /// El enlace, si hay varios; si no, 0.
    pub enlace: u8,
    pub indice: u8,
    pub clave: Vec<u8>,
    /// El número del último paquete mandado con ella.
    pub rsc: u64,
    /// El otro lado también manda con ella.
    pub transmite: bool,
}

/// Lo que dice el saludo de un enlace de un punto con varios.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnlaceMlo {
    pub id: u8,
    pub mac: Mac,
    pub rsne: Vec<u8>,
    pub rsnxe: Vec<u8>,
}

/// Los datos de una EAPOL-Key, separados.
#[derive(Clone, Debug, Default)]
pub struct Trozos {
    /// Los elementos enteros. De RSN puede venir un segundo, con el que el punto
    /// corrige el cifrado de pareja.
    pub rsne: Vec<Vec<u8>>,
    pub rsnxe: Vec<u8>,
    pub wpa: Vec<u8>,
    pub mde: Vec<u8>,
    pub fte: Vec<u8>,
    pub pmkid: Option<[u8; 16]>,
    pub mac: Option<Mac>,
    pub claves: Vec<ClaveGrupo>,
    pub enlaces: Vec<EnlaceMlo>,
}

fn de_seis(b: &[u8]) -> u64 {
    b.iter().take(6).rev().fold(0, |a, &x| (a << 8) | u64::from(x))
}

fn seis(n: u64) -> [u8; 6] {
    primeros(&n.to_le_bytes())
}

impl Trozos {
    /// `rsc`: el de la trama, que es el de la clave de datos sin varios enlaces.
    pub fn leer(datos: &[u8], rsc: u64) -> Trozos {
        let mut t = Trozos::default();
        for (id, cuerpo, entero) in Elementos(datos) {
            match id {
                48 => t.rsne.push(entero.to_vec()),
                244 => t.rsnxe = entero.to_vec(),
                54 => t.mde = entero.to_vec(),
                55 => t.fte = entero.to_vec(),
                221 => {
                    // El relleno es un 221 de largo 0: no pasa de aquí.
                    if let Some((&tipo, d)) = cuerpo.strip_prefix(&[0x00, 0x0f, 0xac]).and_then(<[u8]>::split_first) {
                        t.trozo(tipo, d, rsc);
                    } else if cuerpo.starts_with(&[0x00, 0x50, 0xf2, 0x01]) {
                        t.wpa = entero.to_vec();
                    }
                }
                _ => {}
            }
        }
        t
    }

    fn trozo(&mut self, tipo: u8, d: &[u8], rsc: u64) {
        let mut poner = |enlace, indice, rsc, transmite, clave: Option<&[u8]>| {
            if let Some(clave) = clave.filter(|c| (5..=32).contains(&c.len())) {
                self.claves.push(ClaveGrupo { enlace, indice, clave: clave.to_vec(), rsc, transmite });
            }
        };
        match (tipo, d) {
            (kde::GTK, [a, _, ..]) => poner(0, a & 3, rsc, a & 4 != 0, d.get(2..)),
            (kde::GTK_MLO, [a, pn @ ..]) => poner(a >> 4, a & 3, de_seis(pn), a & 4 != 0, d.get(7..)),
            (kde::IGTK | kde::BIGTK, [a, b, pn @ ..]) => {
                let (i, valen) = (u16::from_le_bytes([*a, *b]), if tipo == kde::IGTK { 4..=5 } else { 6..=7 });
                if valen.contains(&i) {
                    poner(0, i as u8, de_seis(pn), false, d.get(8..));
                }
            }
            (kde::IGTK_MLO | kde::BIGTK_MLO, [a, b, pn @ ..]) if d.len() > 9 => {
                let (i, valen) = (u16::from_le_bytes([*a, *b]), if tipo == kde::IGTK_MLO { 4..=5 } else { 6..=7 });
                if valen.contains(&i) {
                    poner(d[8] >> 4, i as u8, de_seis(pn), false, d.get(9..));
                }
            }
            (kde::PMKID, p) if p.len() == 16 => self.pmkid = Some(primeros(p)),
            (kde::MAC, m) if m.len() == 6 => self.mac = Some(primeros(m)),
            (kde::ENLACE_MLO, [que, resto @ ..]) if resto.len() >= 6 => {
                let (mac, elementos) = resto.split_at(6);
                let buscar = |cual: u8| Elementos(elementos).find(|e| e.0 == cual).map(|e| e.2.to_vec()).unwrap_or_default();
                self.enlaces.push(EnlaceMlo { id: que & 0xf, mac: primeros(mac), rsne: buscar(48), rsnxe: buscar(244) });
            }
            _ => {}
        }
    }
}

fn poner_kde(salida: &mut Vec<u8>, tipo: u8, partes: &[&[u8]]) {
    let mut c = alloc::vec![0x00, 0x0f, 0xac, tipo];
    for p in partes {
        c.extend_from_slice(p);
    }
    crate::poner_elemento(salida, 221, &c);
}

pub(crate) fn poner_pmkid(salida: &mut Vec<u8>, pmkid: &[u8; 16]) {
    poner_kde(salida, kde::PMKID, &[pmkid]);
}

pub(crate) fn poner_mac(salida: &mut Vec<u8>, mac: &Mac) {
    poner_kde(salida, kde::MAC, &[mac]);
}

pub(crate) fn poner_enlace(salida: &mut Vec<u8>, e: &EnlaceMlo) {
    let que = (e.id & 0xf) | (u8::from(!e.rsne.is_empty()) << 4) | (u8::from(!e.rsnxe.is_empty()) << 5);
    poner_kde(salida, kde::ENLACE_MLO, &[&[que], &e.mac, &e.rsne, &e.rsnxe]);
}

/// Una clave de grupo como KDE, para un punto de acceso de un solo enlace.
pub(crate) fn poner_clave(salida: &mut Vec<u8>, c: &ClaveGrupo) {
    match c.indice {
        0..=3 => poner_kde(salida, kde::GTK, &[&[c.indice | (u8::from(c.transmite) << 2), 0], &c.clave]),
        4 | 5 => poner_kde(salida, kde::IGTK, &[&[c.indice, 0], &seis(c.rsc), &c.clave]),
        _ => poner_kde(salida, kde::BIGTK, &[&[c.indice, 0], &seis(c.rsc), &c.clave]),
    }
}

/// El cifrado que corresponde a una clave por su índice.
pub fn cifrado_de(indice: u8, grupo: Option<Cifrado>, gestion: Option<Cifrado>) -> Option<Cifrado> {
    if indice < 4 { grupo } else { gestion }
}
