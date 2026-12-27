//! BER-TLV como lo usan las tarjetas: etiquetas de uno a tres bytes y largos
//! definidos.

use alloc::vec::Vec;

/// El primer objeto de `b`: `(etiqueta, valor, resto)`. Salta el relleno `00`.
pub fn siguiente(mut b: &[u8]) -> Option<(u32, &[u8], &[u8])> {
    while let Some((&0x00, r)) = b.split_first() {
        b = r;
    }
    let (&t, mut b) = b.split_first()?;
    let mut etiqueta = u32::from(t);
    if t & 0x1f == 0x1f {
        loop {
            let (&x, r) = b.split_first()?;
            b = r;
            if etiqueta > 0xffff {
                return None;
            }
            etiqueta = etiqueta << 8 | u32::from(x);
            if x & 0x80 == 0 {
                break;
            }
        }
    }
    let (&l, mut b) = b.split_first()?;
    let largo = if l < 0x80 {
        usize::from(l)
    } else {
        let n = usize::from(l & 0x7f);
        if n == 0 || n > 3 {
            return None;
        }
        let (bytes, r) = b.split_at_checked(n)?;
        b = r;
        bytes.iter().fold(0, |v, &x| v << 8 | usize::from(x))
    };
    let (valor, resto) = b.split_at_checked(largo)?;
    Some((etiqueta, valor, resto))
}

/// El valor del primer objeto con esa etiqueta, en este nivel.
pub fn buscar(mut b: &[u8], etiqueta: u32) -> Option<&[u8]> {
    while let Some((t, v, r)) = siguiente(b) {
        if t == etiqueta {
            return Some(v);
        }
        b = r;
    }
    None
}

/// Un objeto escrito.
pub fn objeto(etiqueta: u32, valor: &[u8]) -> Vec<u8> {
    let mut s: Vec<u8> = etiqueta.to_be_bytes().iter().copied().skip_while(|&x| x == 0).collect();
    match valor.len() {
        n if n < 0x80 => s.push(n as u8),
        n if n <= 0xff => s.extend_from_slice(&[0x81, n as u8]),
        n if n <= 0xffff => {
            s.push(0x82);
            s.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            s.push(0x83);
            s.extend_from_slice(&(n as u32).to_be_bytes()[1..]);
        }
    }
    s.extend_from_slice(valor);
    s
}
