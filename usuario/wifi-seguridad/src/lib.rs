//! La seguridad de las redes Wi-Fi, sin tocar ningún aparato: quien la usa le da
//! los bytes que llegan y ella dice qué contestar y qué claves poner.
//! Declaración: `docs/declaraciones/wifi-seguridad.md`.
//!
//! - `rsn`: los elementos RSN, WPA y RSNXE, y la elección de método y cifrado.
//! - `derivar`: las claves de cada método (PTK, PMKID, PSK).
//! - `llave`: la trama EAPOL-Key y sus datos.
//! - `suplicante` y `autenticador`: el saludo de 4 vías y el de grupo, por el
//!   lado de la estación y por el del punto de acceso.
//! - `sae` (WPA3), `owe` (redes abiertas cifradas) y `ft` (cambio rápido).
//! - `eap`: 802.1X con TLS, TTLS, PEAP, MSCHAPv2, GTC y MD5.
//! - `pmksa`: lo que se recuerda para no repetir la autenticación.
//! - `proteccion`: cifrar y descifrar tramas (WEP, TKIP, CCMP, GCMP y BIP).

#![no_std]

extern crate alloc;

pub mod autenticador;
pub mod derivar;
pub mod eap;
pub mod ft;
pub mod llave;
pub mod owe;
pub mod pmksa;
pub mod proteccion;
pub mod rsn;
pub mod sae;
pub mod suplicante;

pub use controlador::familias::wifi::{Akm, Cifrado, Mac, Seguridad};

/// Bytes nuevos del azar del sistema. `None` solo si el núcleo no los da: quien
/// llama abandona lo que hacía, porque sin azar no hay seguridad.
pub fn azar<const N: usize>() -> Option<[u8; N]> {
    let mut b = [0u8; N];
    biblioteca::llamada::azar_obtener(&mut b).ok()?;
    Some(b)
}

/// Las dos direcciones, la menor primero.
fn en_orden<'a>(a: &'a [u8], b: &'a [u8]) -> (&'a [u8], &'a [u8]) {
    if a <= b { (a, b) } else { (b, a) }
}

/// Copia los primeros `N` bytes; ceros donde no alcancen.
fn primeros<const N: usize>(d: &[u8]) -> [u8; N] {
    let mut r = [0u8; N];
    for (r, d) in r.iter_mut().zip(d) {
        *r = *d;
    }
    r
}

/// Recorre elementos `id, largo, cuerpo`; se detiene en el primero cortado.
pub struct Elementos<'a>(pub &'a [u8]);

impl<'a> Iterator for Elementos<'a> {
    /// El id, el cuerpo y el elemento entero.
    type Item = (u8, &'a [u8], &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let (&[id, largo], resto) = self.0.split_first_chunk::<2>()?;
        let (cuerpo, despues) = resto.split_at_checked(usize::from(largo))?;
        let entero = self.0.get(..2 + cuerpo.len())?;
        self.0 = despues;
        Some((id, cuerpo, entero))
    }
}

/// El cuerpo del primer elemento con ese id.
pub fn elemento(datos: &[u8], id: u8) -> Option<&[u8]> {
    Elementos(datos).find(|e| e.0 == id).map(|e| e.1)
}

/// El cuerpo, sin la extensión, del primer elemento extendido (255) con ese id.
pub fn elemento_extendido(datos: &[u8], id: u8) -> Option<&[u8]> {
    Elementos(datos).find(|e| e.0 == 255 && e.1.first() == Some(&id)).and_then(|e| e.1.get(1..))
}

/// Agrega un elemento. Un cuerpo de más de 255 bytes no cabe y no se agrega.
pub fn poner_elemento(salida: &mut alloc::vec::Vec<u8>, id: u8, cuerpo: &[u8]) {
    if let Ok(largo) = u8::try_from(cuerpo.len()) {
        salida.extend_from_slice(&[id, largo]);
        salida.extend_from_slice(cuerpo);
    }
}

pub fn poner_extendido(salida: &mut alloc::vec::Vec<u8>, id: u8, cuerpo: &[u8]) {
    if let Ok(largo) = u8::try_from(cuerpo.len() + 1) {
        salida.extend_from_slice(&[255, largo, id]);
        salida.extend_from_slice(cuerpo);
    }
}
