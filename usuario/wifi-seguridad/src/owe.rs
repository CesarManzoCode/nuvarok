//! OWE (RFC 8110): redes abiertas que aun así cifran, con un Diffie-Hellman
//! metido en la asociación. Protege de quien solo escucha; no dice quién es el
//! punto de acceso.

use alloc::vec::Vec;

use cripto::ec::{Curva, GrupoEc};
use cripto::hash::Hash;
use cripto::hkdf;

use crate::primeros;

/// La extensión del elemento `Diffie-Hellman Parameter`.
pub const ELEMENTO: u8 = 32;
/// El estado con que el punto rechaza un grupo.
pub const GRUPO_NO_ADMITIDO: u16 = 77;
pub const GRUPOS: [u16; 2] = [19, 20];

pub struct Owe {
    grupo: u16,
    privada: Vec<u8>,
    /// La x de la pública.
    publica: Vec<u8>,
}

fn curva_de(grupo: u16) -> Option<(Curva, Hash)> {
    match grupo {
        19 => Some((Curva::P256, Hash::Sha256)),
        20 => Some((Curva::P384, Hash::Sha384)),
        _ => None,
    }
}

impl Owe {
    pub fn nuevo(grupo: u16) -> Option<Owe> {
        let (curva, _) = curva_de(grupo)?;
        let g = GrupoEc::nuevo(curva);
        let privada = g.escalar_de(&crate::azar::<64>()?)?;
        let publica = cripto::ec::publica(curva, &privada)?.get(1..1 + g.largo())?.to_vec();
        Some(Owe { grupo, privada, publica })
    }

    /// El elemento entero para la asociación.
    pub fn elemento(&self) -> Vec<u8> {
        let mut e = Vec::new();
        crate::poner_extendido(&mut e, ELEMENTO, &[&self.grupo.to_le_bytes()[..], &self.publica].concat());
        e
    }

    /// El grupo que nombra el elemento del otro (su cuerpo sin la extensión).
    pub fn grupo_de(cuerpo: &[u8]) -> Option<u16> {
        cuerpo.first_chunk::<2>().map(|g| u16::from_le_bytes(*g))
    }

    /// La PMK y su PMKID con lo que mandó el otro. `estacion`: si esta parte es la
    /// estación (el orden de las públicas cambia).
    pub fn terminar(&self, cuerpo: &[u8], estacion: bool) -> Option<(Vec<u8>, [u8; 16])> {
        if Owe::grupo_de(cuerpo)? != self.grupo {
            return None;
        }
        let (curva, h) = curva_de(self.grupo)?;
        let g = GrupoEc::nuevo(curva);
        let suya = &cuerpo[2..];
        let punto = g.de_sec1(suya)?;
        // Si mandó el punto entero, en los resúmenes solo cuenta la x.
        let x = punto.get(..g.largo())?;
        let mut z = g.multiplicar(&self.privada, &punto)?;
        let (c, a) = if estacion { (&self.publica[..], x) } else { (x, &self.publica[..]) };
        let sal = [c, a, &self.grupo.to_le_bytes()].concat();
        let mut prk = hkdf::extraer(h, &sal, &z[..g.largo()]);
        let pmk = hkdf::expandir(h, &prk, b"OWE Key Generation", h.largo()).ok()?;
        cripto::borrar(&mut z);
        cripto::borrar(&mut prk);
        Some((pmk, primeros(&h.resumir(&[c, a]))))
    }
}

impl Drop for Owe {
    fn drop(&mut self) {
        cripto::borrar(&mut self.privada);
    }
}
