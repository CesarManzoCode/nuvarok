//! La armadura de texto (base64 con CRC-24) y el mensaje firmado en claro.

use alloc::borrow::Cow;
use alloc::vec::Vec;

use super::Motivo;
use crate::base64;

const EMPIEZA: &[u8] = b"-----BEGIN PGP ";
const MAL: Motivo = Motivo::Formato("armadura OpenPGP inválida");

fn crc24(datos: &[u8]) -> u32 {
    let mut c = 0xb7_04ceu32;
    for &b in datos {
        c ^= u32::from(b) << 16;
        for _ in 0..8 {
            c <<= 1;
            if c & 0x100_0000 != 0 {
                c ^= 0x186_4cfb;
            }
        }
    }
    c & 0xff_ffff
}

/// Las líneas sin su final ni los espacios que lo preceden.
fn lineas(d: &[u8]) -> impl Iterator<Item = &[u8]> {
    d.split(|&c| c == b'\n').map(|mut l| {
        while let [resto @ .., b'\r' | b' ' | b'\t'] = l {
            l = resto;
        }
        l
    })
}

/// El contenido binario: tal cual si ya lo es, o el de sus bloques de armadura
/// uno tras otro (lo de fuera de los bloques se ignora).
pub(super) fn desarmar(d: &[u8]) -> Result<Cow<'_, [u8]>, Motivo> {
    if d.first().is_some_and(|b| b & 0x80 != 0) {
        return Ok(Cow::Borrowed(d));
    }
    let mut salida = Vec::new();
    let mut hubo = false;
    let mut l = lineas(d);
    while let Some(linea) = l.next() {
        if !linea.starts_with(EMPIEZA) {
            continue;
        }
        // Encabezados «Nombre: valor» hasta la línea vacía.
        let mut cuerpo = l.next().ok_or(MAL)?;
        while cuerpo.contains(&b':') {
            cuerpo = l.next().ok_or(MAL)?;
        }
        let mut b64 = Vec::new();
        let mut suma = None;
        loop {
            if cuerpo.starts_with(b"-----END PGP ") {
                break;
            }
            match cuerpo {
                [b'=', resto @ ..] if resto.len() == 4 => suma = Some(resto),
                _ if suma.is_some() => return Err(MAL),
                _ => b64.extend_from_slice(cuerpo),
            }
            cuerpo = l.next().ok_or(MAL)?;
        }
        let inicio = salida.len();
        base64::decodificar(&b64, &mut salida).ok_or(MAL)?;
        if let Some(s) = suma {
            let mut esperada = Vec::new();
            base64::decodificar(s, &mut esperada).ok_or(MAL)?;
            if esperada != crc24(&salida[inicio..]).to_be_bytes()[1..] {
                return Err(Motivo::Formato("la suma CRC-24 de la armadura no coincide"));
            }
        }
        hubo = true;
    }
    if !hubo {
        return Err(Motivo::Formato("no hay ningún bloque OpenPGP"));
    }
    Ok(Cow::Owned(salida))
}

pub(super) struct Claro {
    /// Lo que entra en la firma: líneas unidas con CR LF.
    pub canonico: Vec<u8>,
    /// Lo mismo con LF. El último salto, el de antes de la firma, no es del texto.
    pub texto: Vec<u8>,
    /// El bloque de firma, con su armadura.
    pub firma: Vec<u8>,
}

pub(super) fn claro(d: &[u8]) -> Result<Claro, Motivo> {
    let mal = Motivo::Formato("mensaje firmado en claro inválido");
    // Sin recortar: los finales se tratan línea por línea.
    let mut l = d.split(|&c| c == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l));
    let recortada = |mut l: &[u8]| {
        while let [resto @ .., b' ' | b'\t' | b'\r'] = l {
            l = resto;
        }
        l.len()
    };
    let primera = l.find(|x| recortada(x) != 0).ok_or(mal)?;
    if &primera[..recortada(primera)] != b"-----BEGIN PGP SIGNED MESSAGE-----" {
        return Err(mal);
    }
    loop {
        let x = l.next().ok_or(mal)?;
        if recortada(x) == 0 {
            break;
        }
        if !x.starts_with(b"Hash: ") {
            return Err(mal);
        }
    }
    let mut canonico = Vec::new();
    let mut texto = Vec::new();
    let mut primera = true;
    let mut firma = Vec::new();
    loop {
        let x = l.next().ok_or(mal)?;
        if &x[..recortada(x)] == b"-----BEGIN PGP SIGNATURE-----" {
            firma.extend_from_slice(x);
            firma.push(b'\n');
            break;
        }
        let x = match x.strip_prefix(b"- ") {
            Some(resto) => resto,
            None if x.first() == Some(&b'-') => return Err(mal),
            None => x,
        };
        let x = &x[..recortada(x)];
        if !primera {
            canonico.extend_from_slice(b"\r\n");
            texto.push(b'\n');
        }
        primera = false;
        canonico.extend_from_slice(x);
        texto.extend_from_slice(x);
    }
    let mut cerrada = false;
    for x in l {
        if cerrada {
            // Después de la firma no puede venir nada.
            if recortada(x) != 0 {
                return Err(mal);
            }
            continue;
        }
        cerrada = &x[..recortada(x)] == b"-----END PGP SIGNATURE-----";
        firma.extend_from_slice(x);
        firma.push(b'\n');
    }
    if !cerrada {
        return Err(mal);
    }
    Ok(Claro { canonico, texto, firma })
}
