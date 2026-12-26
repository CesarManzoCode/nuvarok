//! MSCHAPv2 (RFC 2759) y las claves que salen de él (RFC 3079).

use alloc::vec::Vec;

use cripto::{des, igual_constante, md, sha1};

use crate::primeros;

const FIRMA_1: &[u8] = b"Magic server to client signing constant";
const FIRMA_2: &[u8] = b"Pad to make it do more than one iteration";
const MAESTRA: &[u8] = b"This is the MPPE Master Key";
const DE_ENVIO: &[u8] = b"On the client side, this is the send key; on the server side, it is the receive key.";
const DE_RECEPCION: &[u8] = b"On the client side, this is the receive key; on the server side, it is the send key.";

/// Una respuesta a un reto, con lo que hace falta para comprobar al servidor.
pub struct Respuesta {
    pub reto_propio: [u8; 16],
    pub nt: [u8; 24],
    resumen_doble: [u8; 16],
    reto: [u8; 8],
}

impl Drop for Respuesta {
    fn drop(&mut self) {
        cripto::borrar(&mut self.resumen_doble);
    }
}

/// El usuario sin el dominio de Windows que lleve delante.
fn sin_dominio(usuario: &[u8]) -> &[u8] {
    usuario.iter().position(|&b| b == b'\\').map_or(usuario, |i| &usuario[i + 1..])
}

impl Respuesta {
    /// `None` si la contraseña no es UTF-8 o no hay azar.
    pub fn nueva(usuario: &[u8], contrasena: &[u8], reto_servidor: &[u8; 16]) -> Option<Respuesta> {
        let reto_propio: [u8; 16] = crate::azar()?;
        let mut ancha: Vec<u8> = core::str::from_utf8(contrasena).ok()?.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut resumen = md::md4(&[&ancha]);
        cripto::borrar(&mut ancha);
        let junto = sha1(&[&reto_propio[..], reto_servidor, sin_dominio(usuario)].concat());
        let reto: [u8; 8] = primeros(&junto);
        // Tres claves de 7 bytes: el resumen con cinco ceros detrás.
        let mut z = [0u8; 21];
        z[..16].copy_from_slice(&resumen);
        let mut nt = [0u8; 24];
        for (k, parte) in z.as_chunks::<7>().0.iter().zip(nt.chunks_exact_mut(8)) {
            parte.copy_from_slice(&des::cifrar_con_56(k, &reto));
        }
        let resumen_doble = md::md4(&[&resumen]);
        cripto::borrar(&mut z);
        cripto::borrar(&mut resumen);
        Some(Respuesta { reto_propio, nt, resumen_doble, reto })
    }

    /// Si `mensaje` (`S=` y 40 cifras hexadecimales) lo hizo quien sabe la
    /// contraseña.
    pub fn servidor_bueno(&self, mensaje: &[u8]) -> bool {
        let primera = sha1(&[&self.resumen_doble[..], &self.nt, FIRMA_1].concat());
        let esperado = sha1(&[&primera[..], &self.reto, FIRMA_2].concat());
        let Some(cifras) = mensaje.strip_prefix(b"S=").and_then(|m| m.get(..40)) else { return false };
        let mut suyo = [0u8; 20];
        for (b, par) in suyo.iter_mut().zip(cifras.as_chunks::<2>().0) {
            let (Some(a), Some(c)) = ((par[0] as char).to_digit(16), (par[1] as char).to_digit(16)) else { return false };
            *b = (a << 4 | c) as u8;
        }
        igual_constante(&esperado, &suyo)
    }

    /// Las claves de envío y de recepción, en el orden de la MSK que calcula el
    /// servidor.
    pub fn claves(&self) -> [u8; 32] {
        let maestra: [u8; 16] = primeros(&sha1(&[&self.resumen_doble[..], &self.nt, MAESTRA].concat()));
        let mut r = [0u8; 32];
        for (que, parte) in [DE_ENVIO, DE_RECEPCION].into_iter().zip(r.chunks_exact_mut(16)) {
            let k = sha1(&[&maestra[..], &[0; 40], que, &[0xf2; 40]].concat());
            parte.copy_from_slice(&k[..16]);
        }
        r
    }
}
