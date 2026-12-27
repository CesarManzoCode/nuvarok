//! El transporte de APDU sobre T=0 (ISO/IEC 7816-3 y -4) para los lectores que
//! solo llevan TPDU: GET RESPONSE, el `6Cxx` y ENVELOPE para lo extendido.

use alloc::vec::Vec;

use controlador::{Causa, Fallo};

const INS_GET_RESPONSE: u8 = 0xc0;
const INS_ENVELOPE: u8 = 0xc2;
const MAX_RESPUESTA: usize = 65_536 + 2;

/// Manda una TPDU y trae los datos con SW1 SW2.
pub type Canal<'a> = dyn FnMut(&[u8]) -> Result<Vec<u8>, Fallo> + 'a;

/// Los datos y las dos palabras de estado.
fn partir(mut r: Vec<u8>) -> Result<(Vec<u8>, u8, u8), Fallo> {
    match (r.pop(), r.pop()) {
        (Some(sw2), Some(sw1)) => Ok((r, sw1, sw2)),
        _ => Err(Fallo::protocolo("la tarjeta contestó sin palabras de estado")),
    }
}

fn entero(mut datos: Vec<u8>, sw1: u8, sw2: u8) -> Vec<u8> {
    datos.extend_from_slice(&[sw1, sw2]);
    datos
}

/// Pide lo que la tarjeta anuncia con `61xx`, hasta `quiere` bytes.
fn recoger(cla: u8, respuesta: Vec<u8>, quiere: usize, canal: &mut Canal<'_>) -> Result<Vec<u8>, Fallo> {
    let (mut datos, mut sw1, mut sw2) = partir(respuesta)?;
    while sw1 == 0x61 && datos.len() < quiere {
        // 00 pide 256.
        let hay = if sw2 == 0 { 256 } else { usize::from(sw2) };
        let p3 = hay.min(quiere - datos.len()) as u8;
        let (mas, a, b) = partir(canal(&[cla & 0x03, INS_GET_RESPONSE, 0, 0, p3])?)?;
        if datos.len() + mas.len() > MAX_RESPUESTA || (mas.is_empty() && a == 0x61) {
            return Err(Fallo::protocolo("la tarjeta no termina de contestar"));
        }
        datos.extend_from_slice(&mas);
        (sw1, sw2) = (a, b);
    }
    Ok(entero(datos, sw1, sw2))
}

/// Una orden que solo pide datos (caso 2).
fn pedir(cabecera: [u8; 4], le: usize, canal: &mut Canal<'_>) -> Result<Vec<u8>, Fallo> {
    let [cla, ins, p1, p2] = cabecera;
    let p3 = if le >= 256 { 0 } else { le as u8 };
    let mut r = canal(&[cla, ins, p1, p2, p3])?;
    // Largo equivocado: la tarjeta dice cuál.
    if let [.., 0x6c, justo] = r[..] {
        r = canal(&[cla, ins, p1, p2, justo])?;
    }
    recoger(cla, r, le, canal)
}

/// Una orden con datos de hasta 255 bytes (casos 3 y 4).
fn mandar(cabecera: [u8; 4], datos: &[u8], le: Option<usize>, canal: &mut Canal<'_>) -> Result<Vec<u8>, Fallo> {
    let mut t = Vec::with_capacity(5 + datos.len());
    t.extend_from_slice(&cabecera);
    t.push(datos.len() as u8);
    t.extend_from_slice(datos);
    let r = canal(&t)?;
    match le {
        Some(le) => recoger(cabecera[0], r, le, canal),
        None => Ok(r),
    }
}

/// Una APDU que no cabe en una TPDU va entera, a trozos, dentro de ENVELOPE.
fn sobre(apdu: &[u8], le: usize, canal: &mut Canal<'_>) -> Result<Vec<u8>, Fallo> {
    let cla = apdu.first().copied().unwrap_or(0) & 0x03;
    for trozo in apdu.chunks(255) {
        let (_, sw1, sw2) = partir(mandar([cla, INS_ENVELOPE, 0, 0], trozo, None, canal)?)?;
        if (sw1, sw2) != (0x90, 0x00) {
            return Ok(alloc::vec![sw1, sw2]);
        }
    }
    // Un ENVELOPE vacío dice que terminó.
    let r = canal(&[cla, INS_ENVELOPE, 0, 0, 0])?;
    recoger(cla, r, le.max(256), canal)
}

fn largo(a: u8, b: u8, cero: usize) -> usize {
    match u16::from_be_bytes([a, b]) {
        0 => cero,
        n => usize::from(n),
    }
}

pub fn transmitir(apdu: &[u8], canal: &mut Canal<'_>) -> Result<Vec<u8>, Fallo> {
    let mal = || Fallo::nuevo(Causa::Argumento, "la APDU no tiene ninguno de los largos de la ISO/IEC 7816-4");
    let [cla, ins, p1, p2, ref resto @ ..] = *apdu else { return Err(mal()) };
    let cabecera = [cla, ins, p1, p2];
    let corto = |b: u8| if b == 0 { 256 } else { usize::from(b) };
    match *resto {
        [] => canal(&[cla, ins, p1, p2, 0]),
        [le] => pedir(cabecera, corto(le), canal),
        [0, a, b] => pedir(cabecera, largo(a, b, 65_536), canal),
        [0, a, b, ref cuerpo @ ..] => {
            let lc = largo(a, b, 0);
            let (datos, le) = match cuerpo.len().checked_sub(lc) {
                Some(0) if lc > 0 => (cuerpo, None),
                Some(2) if lc > 0 => {
                    let (d, le) = cuerpo.split_at(lc);
                    (d, Some(largo(le[0], le[1], 65_536)))
                }
                _ => return Err(mal()),
            };
            if datos.len() <= 255 {
                mandar(cabecera, datos, le, canal)
            } else {
                sobre(apdu, le.unwrap_or(0), canal)
            }
        }
        [lc, ref cuerpo @ ..] => {
            let lc = usize::from(lc);
            if lc == 0 || (cuerpo.len() != lc && cuerpo.len() != lc + 1) {
                return Err(mal());
            }
            let (datos, le) = cuerpo.split_at(lc);
            mandar(cabecera, datos, le.first().map(|&b| corto(b)), canal)
        }
    }
}
