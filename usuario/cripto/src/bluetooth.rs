//! Las funciones criptográficas del emparejamiento Bluetooth (Core
//! Specification 5.4, volumen 3, parte H, 2.2 y 2.4).
//!
//! La especificación las define con el byte más significativo primero, y por el
//! aire todo viaja al revés. Aquí **todo entra y sale en el orden del aire** (el
//! menos significativo primero): quien las usa pasa los bytes tal como llegan y
//! manda tal cual lo que devuelven.
//!
//! - `e`, `c1` y `s1`: el emparejamiento heredado de LE.
//! - `ah`: las direcciones privadas resolubles.
//! - `f4`, `f5`, `f6` y `g2`: LE Secure Connections.
//! - `h6` y `h7`: derivar la clave de un transporte de la del otro.
//! - `firmar`: las escrituras firmadas de ATT.
//! - `par_de_claves` y `acordar`: ECDH sobre P-256.
//!
//! E1, E21 y E22 (el emparejamiento de BR/EDR con PIN) las calcula el
//! controlador Bluetooth, no el equipo: no están.

use alloc::vec::Vec;

use crate::aes::Aes;
use crate::cmac::cmac;
use crate::ec::{self, Curva};

fn al_reves<const N: usize>(b: &[u8; N]) -> [u8; N] {
    let mut r = *b;
    r.reverse();
    r
}

/// AES-128 de un bloque.
pub fn e(clave: &[u8; 16], datos: &[u8; 16]) -> [u8; 16] {
    let mut bloque = al_reves(datos);
    // Con 16 bytes de clave no hay error posible; si lo hubiera, ceros no
    // autentican nada.
    match Aes::nuevo(&al_reves(clave)) {
        Ok(a) => a.cifrar_bloque(&mut bloque),
        Err(_) => bloque = [0; 16],
    }
    bloque.reverse();
    bloque
}

fn cmac_al_reves(clave: &[u8; 16], partes_aire: &[&[u8]]) -> [u8; 16] {
    // Cada parte va con su byte más significativo primero.
    let mut mensaje = Vec::new();
    for p in partes_aire {
        mensaje.extend(p.iter().rev());
    }
    let mut tag = cmac(&al_reves(clave), &[&mensaje]).unwrap_or([0; 16]);
    crate::borrar(&mut mensaje);
    tag.reverse();
    tag
}

/// El valor de confirmación del emparejamiento heredado. `preq` y `pres` son los
/// PDU de petición y respuesta tal como viajaron (con su código); `iat` y `rat`
/// el tipo de dirección (0 pública, 1 al azar) del que inicia y del que responde.
#[allow(clippy::too_many_arguments)]
pub fn c1(
    k: &[u8; 16],
    r: &[u8; 16],
    preq: &[u8; 7],
    pres: &[u8; 7],
    iat: u8,
    ia: &[u8; 6],
    rat: u8,
    ra: &[u8; 6],
) -> [u8; 16] {
    let mut p1 = [0u8; 16];
    p1[0] = iat;
    p1[1] = rat;
    p1[2..9].copy_from_slice(preq);
    p1[9..16].copy_from_slice(pres);
    let mut p2 = [0u8; 16];
    p2[0..6].copy_from_slice(ra);
    p2[6..12].copy_from_slice(ia);
    let mut x = *r;
    for (x, p) in x.iter_mut().zip(&p1) {
        *x ^= p;
    }
    let mut y = e(k, &x);
    for (y, p) in y.iter_mut().zip(&p2) {
        *y ^= p;
    }
    e(k, &y)
}

/// La clave de corto plazo (STK) del emparejamiento heredado: `r1` es el número
/// al azar del que responde y `r2` el del que inicia.
pub fn s1(k: &[u8; 16], r1: &[u8; 16], r2: &[u8; 16]) -> [u8; 16] {
    let mut r = [0u8; 16];
    r[..8].copy_from_slice(&r2[..8]);
    r[8..].copy_from_slice(&r1[..8]);
    e(k, &r)
}

/// El resumen de 24 bits de una dirección privada resoluble.
pub fn ah(irk: &[u8; 16], prand: &[u8; 3]) -> [u8; 3] {
    let mut r = [0u8; 16];
    r[..3].copy_from_slice(prand);
    let x = e(irk, &r);
    [x[0], x[1], x[2]]
}

/// Si `direccion` (privada resoluble) la generó quien tiene `irk`.
pub fn resuelve(irk: &[u8; 16], direccion: &[u8; 6]) -> bool {
    // Resoluble: los dos bits altos son 01.
    if direccion[5] & 0xc0 != 0x40 {
        return false;
    }
    let prand = [direccion[3], direccion[4], direccion[5]];
    crate::igual_constante(&ah(irk, &prand), &direccion[..3])
}

/// El valor de confirmación de Secure Connections.
pub fn f4(u: &[u8; 32], v: &[u8; 32], x: &[u8; 16], z: u8) -> [u8; 16] {
    cmac_al_reves(x, &[u, v, &[z]])
}

/// Las claves de Secure Connections: `(MacKey, LTK)`. `a1` y `a2` son la
/// dirección seguida de su tipo (0 pública, 1 al azar).
pub fn f5(dhkey: &[u8; 32], n1: &[u8; 16], n2: &[u8; 16], a1: &[u8; 7], a2: &[u8; 7]) -> ([u8; 16], [u8; 16]) {
    const SAL: [u8; 16] = [
        0x6c, 0x88, 0x83, 0x91, 0xaa, 0xf5, 0xa5, 0x38, 0x60, 0x37, 0x0b, 0xdb, 0x5a, 0x60, 0x83, 0xbe,
    ];
    let w = al_reves(dhkey);
    let mut t = cmac(&SAL, &[&w]).unwrap_or([0; 16]);
    let largo = 256u16.to_be_bytes();
    let derivar = |contador: u8| {
        let (n1, n2) = (al_reves(n1), al_reves(n2));
        let (a1, a2) = (al_reves(a1), al_reves(a2));
        let mut r = cmac(&t, &[&[contador], b"btle", &n1, &n2, &a1, &a2, &largo]).unwrap_or([0; 16]);
        r.reverse();
        r
    };
    let claves = (derivar(0), derivar(1));
    crate::borrar(&mut t);
    claves
}

/// La comprobación de la clave DH. `iocap` es `[capacidad, OOB, AuthReq]`.
pub fn f6(
    mackey: &[u8; 16],
    n1: &[u8; 16],
    n2: &[u8; 16],
    r: &[u8; 16],
    iocap: &[u8; 3],
    a1: &[u8; 7],
    a2: &[u8; 7],
) -> [u8; 16] {
    cmac_al_reves(mackey, &[n1, n2, r, iocap, a1, a2])
}

/// El número de seis cifras de la comparación numérica.
pub fn g2(u: &[u8; 32], v: &[u8; 32], x: &[u8; 16], y: &[u8; 16]) -> u32 {
    let tag = cmac_al_reves(x, &[u, v, y]);
    u32::from_le_bytes([tag[0], tag[1], tag[2], tag[3]]) % 1_000_000
}

/// `h6` con un identificador de clave de cuatro letras.
pub fn h6(w: &[u8; 16], id: &[u8; 4]) -> [u8; 16] {
    let mut tag = cmac(&al_reves(w), &[id]).unwrap_or([0; 16]);
    tag.reverse();
    tag
}

/// `h7` con una sal de cuatro letras.
pub fn h7(sal: &[u8; 4], w: &[u8; 16]) -> [u8; 16] {
    let mut s = [0u8; 16];
    s[12..].copy_from_slice(sal);
    let w = al_reves(w);
    let mut tag = cmac(&s, &[&w]).unwrap_or([0; 16]);
    tag.reverse();
    tag
}

/// La clave de enlace de BR/EDR que sale de una LTK de LE. `ct2`: los dos
/// anunciaron `h7`.
pub fn enlace_de_ltk(ltk: &[u8; 16], ct2: bool) -> [u8; 16] {
    let ilk = if ct2 { h7(b"tmp1", ltk) } else { h6(ltk, b"tmp1") };
    h6(&ilk, b"lebr")
}

/// La LTK de LE que sale de una clave de enlace de BR/EDR.
pub fn ltk_de_enlace(clave: &[u8; 16], ct2: bool) -> [u8; 16] {
    let ilk = if ct2 { h7(b"tmp2", clave) } else { h6(clave, b"tmp2") };
    h6(&ilk, b"brle")
}

/// La firma de una escritura firmada de ATT: el contador y los 8 bytes más
/// significativos del CMAC del PDU seguido del contador.
pub fn firmar(csrk: &[u8; 16], pdu: &[u8], contador: u32) -> [u8; 12] {
    let mut mensaje = Vec::with_capacity(pdu.len() + 4);
    mensaje.extend_from_slice(pdu);
    mensaje.extend_from_slice(&contador.to_le_bytes());
    mensaje.reverse();
    let mut tag = cmac(&al_reves(csrk), &[&mensaje]).unwrap_or([0; 16]);
    tag.reverse();
    let mut firma = [0u8; 12];
    firma[..4].copy_from_slice(&contador.to_le_bytes());
    firma[4..].copy_from_slice(&tag[8..]);
    firma
}

/// La parte pública de una clave privada P-256, como viaja: X y Y, cada una
/// con su byte menos significativo primero. `None` si `privada` (también al
/// revés) no está entre 1 y el orden menos 1.
pub fn publica_p256(privada: &[u8; 32]) -> Option<[u8; 64]> {
    let punto = ec::publica(Curva::P256, &al_reves(privada))?;
    let xy = punto.get(1..65)?;
    let mut r = [0u8; 64];
    r.copy_from_slice(xy);
    r[..32].reverse();
    r[32..].reverse();
    Some(r)
}

/// El secreto compartido (DHKey). `None` si la clave pública del otro no está
/// en la curva: hay que abortar el emparejamiento.
pub fn acordar_p256(privada: &[u8; 32], publica: &[u8; 64]) -> Option<[u8; 32]> {
    let mut punto = [0u8; 65];
    punto[0] = 4;
    punto[1..33].copy_from_slice(&publica[..32]);
    punto[33..].copy_from_slice(&publica[32..]);
    punto[1..33].reverse();
    punto[33..].reverse();
    let mut x = ec::acordar(Curva::P256, &al_reves(privada), &punto)?;
    x.reverse();
    let r = <[u8; 32]>::try_from(x.as_slice()).ok();
    crate::borrar(&mut x);
    r
}
