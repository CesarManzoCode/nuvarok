//! El nombre pedido contra los del certificado (RFC 6125) y las restricciones
//! de nombres de las autoridades (RFC 5280, 4.2.1.10).

use alloc::vec::Vec;

use super::der::{Der, SECUENCIA};
use super::{Certificado, ErrorCert};

#[derive(Clone)]
pub(crate) struct Restriccion {
    excluye: bool,
    /// La etiqueta del nombre: dNSName, directoryName o iPAddress.
    clase: u8,
    base: Vec<u8>,
}

const DNS: u8 = 0x82;
const DIRECTORIO: u8 = 0xa4;
const DIRECCION: u8 = 0x87;

pub(super) fn restricciones(mut d: Der<'_>) -> Option<Vec<Restriccion>> {
    let mut s = d.secuencia()?;
    let mut r = Vec::new();
    while !s.vacio() {
        let lado = s.siguiente()?;
        let excluye = match lado.etiqueta {
            0xa0 => false,
            0xa1 => true,
            _ => return None,
        };
        let mut arboles = Der(lado.contenido);
        while !arboles.vacio() {
            let v = arboles.secuencia()?.siguiente()?;
            let base = match v.etiqueta {
                DNS => v.contenido.to_ascii_lowercase(),
                // Lo de dentro de la secuencia de nombres relativos.
                DIRECTORIO => Der(v.contenido).esperar(SECUENCIA)?.to_vec(),
                DIRECCION => v.contenido.to_vec(),
                // Correos y demás: no se usan para identificar al servidor.
                _ => continue,
            };
            if r.len() >= 4096 {
                return None;
            }
            r.push(Restriccion { excluye, clase: v.etiqueta, base });
        }
    }
    Some(r)
}

/// Si `nombre` está bajo el dominio `base`.
fn bajo(nombre: &[u8], base: &[u8]) -> bool {
    if base.is_empty() {
        return true;
    }
    if base.first() == Some(&b'.') {
        return nombre.ends_with(base);
    }
    nombre.strip_suffix(base).is_some_and(|r| r.is_empty() || r.last() == Some(&b'.'))
}

/// Si la dirección está en la red (dirección seguida de máscara).
fn en_red(direccion: &[u8], red: &[u8]) -> bool {
    let n = direccion.len();
    red.len() == 2 * n && (0..n).all(|i| (direccion[i] ^ red[i]) & red[n + i] == 0)
}

/// Comprueba los nombres del certificado del servidor contra `r`.
pub(super) fn permite(r: &[Restriccion], hoja: &Certificado) -> Result<(), ErrorCert> {
    let de = |excluye: bool, clase: u8| r.iter().filter(move |x| x.excluye == excluye && x.clase == clase);
    // Un nombre vale si ninguna exclusión lo toca y, si hay permitidos de su
    // clase, alguno lo cubre.
    let vale = |clase: u8, cubre: &dyn Fn(&[u8]) -> bool, toca: &dyn Fn(&[u8]) -> bool| {
        !de(true, clase).any(|x| toca(&x.base))
            && (de(false, clase).next().is_none() || de(false, clase).any(|x| cubre(&x.base)))
    };
    let dns = hoja.dns.iter().all(|n| {
        let comodin = n.strip_prefix(b"*.");
        vale(DNS, &|b| bajo(comodin.unwrap_or(n), b), &|b| {
            // Un comodín también toca lo excluido que podría cubrir.
            bajo(n, b) || comodin.is_some_and(|c| bajo(b, c))
        })
    });
    let direcciones = hoja.direcciones.iter().all(|d| vale(DIRECCION, &|b| en_red(d, b), &|b| en_red(d, b)));
    let sujeto = hoja.sujeto.is_empty() || vale(DIRECTORIO, &|b| hoja.sujeto.starts_with(b), &|b| hoja.sujeto.starts_with(b));
    if dns && direcciones && sujeto { Ok(()) } else { Err(ErrorCert::Restriccion) }
}

fn ipv4(t: &str) -> Option<[u8; 4]> {
    let mut r = [0; 4];
    let mut partes = t.split('.');
    for b in &mut r {
        let p = partes.next()?;
        if p.is_empty() || !p.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        *b = p.parse().ok()?;
    }
    partes.next().is_none().then_some(r)
}

fn ipv6(t: &str) -> Option<[u8; 16]> {
    let grupos = |t: &str, r: &mut Vec<u8>| -> Option<()> {
        if t.is_empty() {
            return Some(());
        }
        let mut partes = t.split(':').peekable();
        while let Some(p) = partes.next() {
            if p.contains('.') && partes.peek().is_none() {
                r.extend_from_slice(&ipv4(p)?);
            } else if p.is_empty() || p.len() > 4 || !p.bytes().all(|c| c.is_ascii_hexdigit()) || r.len() > 16 {
                return None;
            } else {
                r.extend_from_slice(&u16::from_str_radix(p, 16).ok()?.to_be_bytes());
            }
        }
        Some(())
    };
    let (mut antes, mut despues) = (Vec::new(), Vec::new());
    match t.split_once("::") {
        Some((a, b)) => {
            grupos(a, &mut antes)?;
            grupos(b, &mut despues)?;
            if antes.len() + despues.len() > 14 {
                return None;
            }
            antes.resize(16 - despues.len(), 0);
            antes.append(&mut despues);
        }
        None => grupos(t, &mut antes)?,
    }
    antes.try_into().ok()
}

/// La dirección, si `nombre` es una y no un dominio.
pub(crate) fn direccion(nombre: &str) -> Option<Vec<u8>> {
    ipv4(nombre).map(|d| d.to_vec()).or_else(|| ipv6(nombre).map(|d| d.to_vec()))
}

pub(super) fn coincide(hoja: &Certificado, nombre: &str) -> bool {
    if let Some(d) = direccion(nombre) {
        return hoja.direcciones.contains(&d);
    }
    let nombre = nombre.strip_suffix('.').unwrap_or(nombre).as_bytes().to_ascii_lowercase();
    if nombre.is_empty() || nombre.contains(&b'*') {
        return false;
    }
    hoja.dns.iter().any(|patron| match patron.strip_prefix(b"*.") {
        // El comodín es una etiqueta entera y deja al menos dos detrás.
        Some(resto) => {
            resto.contains(&b'.')
                && nombre
                    .strip_suffix(resto)
                    .and_then(|r| r.strip_suffix(b"."))
                    .is_some_and(|r| !r.is_empty() && !r.contains(&b'.'))
        }
        None => *patron == nombre,
    })
}
