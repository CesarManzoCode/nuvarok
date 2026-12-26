//! Conexiones de varios enlaces (802.11be): el elemento Multi-Link y sus perfiles.

use alloc::vec::Vec;

use controlador::familias::wifi::{MAX_ENLACES, Mac};

use crate::elementos::{Elementos, ext, id, poner_extendido};
use crate::{canales, mac_en, red, u16le};

/// Bits de presencia de la variante básica.
const CON_ENLACE: u16 = 0x0010;
const CON_CUENTA: u16 = 0x0020;
const CON_MEDIO: u16 = 0x0040;
const CON_EML: u16 = 0x0080;
const CON_MLD: u16 = 0x0100;
/// Los del perfil de un enlace.
const COMPLETO: u16 = 0x0010;
const CON_MAC: u16 = 0x0020;
/// Los subelementos: el perfil y la continuación de uno partido.
const PERFIL: u8 = 0;
const SIGUE: u8 = 254;

/// Un elemento extendido entero, con sus trozos (elementos 242) juntos.
pub fn juntar(elementos: &[u8], cual: u8) -> Option<Vec<u8>> {
    let mut e = Elementos(elementos);
    let (_, cuerpo, _) = e.find(|e| e.0 == 255 && e.1.first() == Some(&cual))?;
    Some(seguir(cuerpo.get(1..)?, cuerpo.len(), e, id::TROZO))
}

fn seguir(primero: &[u8], largo: usize, resto: Elementos<'_>, sigue: u8) -> Vec<u8> {
    let mut r = primero.to_vec();
    let mut lleno = largo == 255;
    for (i, c, _) in resto {
        if !lleno || i != sigue {
            break;
        }
        r.extend_from_slice(c);
        lleno = c.len() == 255;
    }
    r
}

/// Parte un cuerpo largo en el elemento y sus continuaciones.
fn partir(salida: &mut Vec<u8>, primero: u8, sigue: u8, cuerpo: &[u8]) {
    for (n, t) in cuerpo.chunks(255).enumerate() {
        salida.extend_from_slice(&[if n == 0 { primero } else { sigue }, t.len() as u8]);
        salida.extend_from_slice(t);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OtroEnlace {
    pub enlace: u8,
    pub bssid: Mac,
    pub mhz: u16,
}

/// Lo que un punto anuncia de su MLD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Anuncio {
    pub mld: Mac,
    /// El enlace de la red que lo dijo.
    pub enlace: u8,
    pub eml: u16,
    pub capacidades: u16,
    pub otros: Vec<OtroEnlace>,
}

struct Comun {
    mld: Mac,
    enlace: Option<u8>,
    eml: u16,
    capacidades: u16,
    /// Dónde empiezan los perfiles.
    perfiles: usize,
}

fn comun(e: &[u8]) -> Option<Comun> {
    let control = u16le(e, 0)?;
    // Solo la variante básica.
    if control & 7 != 0 {
        return None;
    }
    let largo = usize::from(*e.get(2)?);
    let c = e.get(2..2 + largo)?;
    let mld = mac_en(c, 1)?;
    let mut en = 7;
    let mut tomar = |hay: u16, n: usize| {
        let v = (control & hay != 0).then_some(en);
        if v.is_some() {
            en += n;
        }
        v
    };
    let enlace = tomar(CON_ENLACE, 1);
    tomar(CON_CUENTA, 1);
    tomar(CON_MEDIO, 2);
    let eml = tomar(CON_EML, 2);
    let capacidades = tomar(CON_MLD, 2);
    Some(Comun {
        mld,
        enlace: match enlace {
            Some(n) => Some(*c.get(n)? & 0xf),
            None => None,
        },
        eml: eml.and_then(|n| u16le(c, n)).unwrap_or(0),
        capacidades: capacidades.and_then(|n| u16le(c, n)).unwrap_or(0),
        perfiles: 2 + largo,
    })
}

impl Anuncio {
    pub fn leer(elementos: &[u8]) -> Option<Anuncio> {
        let c = comun(&juntar(elementos, ext::MULTIENLACE)?)?;
        Some(Anuncio { mld: c.mld, enlace: c.enlace?, eml: c.eml, capacidades: c.capacidades, otros: otros(elementos) })
    }
}

/// Los demás enlaces del mismo MLD, que van en Reduced Neighbor Report.
fn otros(elementos: &[u8]) -> Vec<OtroEnlace> {
    let mut r: Vec<OtroEnlace> = Vec::new();
    for (i, mut d, _) in Elementos(elementos) {
        if i != id::VECINOS_REDUCIDOS {
            continue;
        }
        while let &[cuantos, largo, clase, canal, ref resto @ ..] = d {
            let (n, l) = (usize::from(cuantos >> 4) + 1, usize::from(largo));
            let Some((mios, despues)) = resto.split_at_checked(n * l) else { break };
            d = despues;
            // Los parámetros del MLD están en los registros de 16 bytes o más.
            let (Some(mhz), true) = (canales::mhz_de_clase(clase, canal), l >= 16) else { continue };
            for t in mios.chunks_exact(l) {
                let (Some(bssid), Some(p)) = (mac_en(t, 1), u16le(t, 13)) else { continue };
                let enlace = (p >> 8 & 0xf) as u8;
                // MLD 0 es el que manda la baliza; un enlace apagado no se usa.
                if p & 0xff == 0 && t[15] & 0x20 == 0 && usize::from(enlace) < MAX_ENLACES && !r.iter().any(|o| o.enlace == enlace) {
                    r.push(OtroEnlace { enlace, bssid, mhz });
                }
            }
        }
    }
    r
}

/// El de las tramas de autenticación: solo la dirección del MLD.
pub fn de_autenticacion(mld: &Mac) -> Vec<u8> {
    let mut c = alloc::vec![0, 0, 7];
    c.extend_from_slice(mld);
    let mut r = Vec::new();
    poner_extendido(&mut r, ext::MULTIENLACE, &c);
    r
}

/// La dirección del MLD que trae una trama.
pub fn mld_de(elementos: &[u8]) -> Option<Mac> {
    comun(&juntar(elementos, ext::MULTIENLACE)?).map(|c| c.mld)
}

/// Lo que se pide de cada enlace además de por el que va la petición.
pub struct Pedido {
    pub enlace: u8,
    pub mac: Mac,
    pub capacidad: u16,
    /// Sus elementos propios; los de la petición que no estén aquí se declaran no
    /// heredados.
    pub elementos: Vec<u8>,
}

/// El de la petición de asociación.
pub fn de_peticion(mld: &Mac, eml: u16, capacidades: u16, peticion: &[u8], pedidos: &[Pedido]) -> Vec<u8> {
    let control = CON_MLD | if eml != 0 { CON_EML } else { 0 };
    let mut c = Vec::from(control.to_le_bytes());
    c.push(if eml != 0 { 11 } else { 9 });
    c.extend_from_slice(mld);
    if eml != 0 {
        c.extend_from_slice(&eml.to_le_bytes());
    }
    c.extend_from_slice(&capacidades.to_le_bytes());
    for p in pedidos {
        let mut s = Vec::from((u16::from(p.enlace & 0xf) | COMPLETO | CON_MAC).to_le_bytes());
        s.push(7);
        s.extend_from_slice(&p.mac);
        s.extend_from_slice(&p.capacidad.to_le_bytes());
        s.extend_from_slice(&p.elementos);
        s.extend_from_slice(&no_heredados(peticion, &p.elementos));
        partir(&mut c, PERFIL, SIGUE, &s);
    }
    c.insert(0, ext::MULTIENLACE);
    let mut r = Vec::new();
    partir(&mut r, 255, id::TROZO, &c);
    r
}

/// El elemento que dice qué no se hereda. El nombre y la seguridad son de todo el
/// MLD y se heredan.
fn no_heredados(base: &[u8], perfil: &[u8]) -> Vec<u8> {
    let (mut ids, mut exts) = (Vec::new(), Vec::new());
    for (i, c, _) in Elementos(base) {
        let e = if i == 255 { c.first().copied() } else { None };
        let esta = Elementos(perfil).any(|p| p.0 == i && (i != 255 || p.1.first().copied() == e));
        let de_radio = matches!(i, id::TASAS | id::TASAS_MAS | id::HT | id::VHT | id::POTENCIA | id::CANALES | id::CLASES)
            || matches!(e, Some(ext::HE | ext::HE_6GHZ | ext::EHT));
        if !esta && de_radio {
            match e {
                Some(e) => exts.push(e),
                None => ids.push(i),
            }
        }
    }
    let mut r = Vec::new();
    if !ids.is_empty() || !exts.is_empty() {
        let mut c = alloc::vec![ids.len() as u8];
        c.append(&mut ids);
        c.push(exts.len() as u8);
        c.append(&mut exts);
        poner_extendido(&mut r, ext::NO_HEREDA, &c);
    }
    r
}

/// Un perfil de la petición o de la respuesta.
#[derive(Clone, Debug)]
pub struct Perfil {
    pub enlace: u8,
    pub mac: Mac,
    pub capacidad: u16,
    /// Solo en la respuesta.
    pub estado: u16,
    /// Con los heredados.
    pub elementos: Vec<u8>,
}

/// Los perfiles completos de una trama de asociación.
pub fn perfiles(elementos: &[u8], respuesta: bool) -> Vec<Perfil> {
    let mut r = Vec::new();
    let Some(e) = juntar(elementos, ext::MULTIENLACE) else { return r };
    let Some(sub) = comun(&e).and_then(|c| e.get(c.perfiles..)) else { return r };
    let mut it = Elementos(sub);
    while let Some((i, cuerpo, _)) = it.next() {
        if i != PERFIL {
            continue;
        }
        let entero = seguir(cuerpo, cuerpo.len(), Elementos(it.0), SIGUE);
        r.extend(perfil(&entero, elementos, respuesta));
    }
    r
}

fn perfil(p: &[u8], base: &[u8], respuesta: bool) -> Option<Perfil> {
    let control = u16le(p, 0)?;
    if control & (COMPLETO | CON_MAC) != COMPLETO | CON_MAC {
        return None;
    }
    let mac = mac_en(p, 3)?;
    let mut en = 2 + usize::from(*p.get(2)?);
    let capacidad = u16le(p, en)?;
    en += 2;
    let estado = if respuesta { u16le(p, en)? } else { 0 };
    if respuesta {
        en += 2;
    }
    Some(Perfil { enlace: (control & 0xf) as u8, mac, capacidad, estado, elementos: red::heredar(base, p.get(en..)?) })
}
