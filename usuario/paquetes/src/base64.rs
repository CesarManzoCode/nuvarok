//! Base64 (RFC 4648), como lo usan las armaduras OpenPGP y PEM.

use alloc::vec::Vec;

/// Agrega a `salida` lo que codifican las líneas; `None` si hay un carácter
/// que no es del alfabeto o el relleno está mal. Los espacios no cuentan.
pub(crate) fn decodificar(texto: &[u8], salida: &mut Vec<u8>) -> Option<()> {
    let mut acumulado = 0u32;
    let mut bits = 0;
    let mut relleno = 0usize;
    let mut total = 0usize;
    for &c in texto {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => {
                relleno += 1;
                total += 1;
                continue;
            }
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            _ => return None,
        };
        if relleno > 0 {
            return None;
        }
        total += 1;
        acumulado = (acumulado << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            salida.push((acumulado >> bits) as u8);
            acumulado &= (1 << bits) - 1;
        }
    }
    (relleno <= 2 && total % 4 != 1 && acumulado == 0).then_some(())
}
