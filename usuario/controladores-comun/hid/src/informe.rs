//! Leer y armar informes: los campos van en bits, el menos significativo primero
//! (HID 1.11, 8.4).

use alloc::vec::Vec;

use crate::descriptor::{Campo, Descriptor, TipoInforme};

/// `bits` bits (1 a 32) desde el bit `inicio`; `None` si no caben en `datos`.
pub fn extraer(datos: &[u8], inicio: u32, bits: u32) -> Option<u32> {
    if bits == 0 || bits > 32 {
        return None;
    }
    let primero = (inicio / 8) as usize;
    let ultimo = ((inicio.checked_add(bits - 1)?) / 8) as usize;
    let trozo = datos.get(primero..=ultimo)?;
    let junto = trozo.iter().rev().fold(0u64, |a, &b| a << 8 | u64::from(b));
    Some(((junto >> (inicio % 8)) & ((1u64 << bits) - 1)) as u32)
}

/// Escribe los `bits` bajos de `valor`; lo que no quepa en `datos` se pierde.
pub fn poner(datos: &mut [u8], inicio: u32, bits: u32, valor: u32) {
    for n in 0..bits.min(32) {
        let Some(bit) = inicio.checked_add(n) else { return };
        let Some(byte) = datos.get_mut((bit / 8) as usize) else { return };
        let mascara = 1u8 << (bit % 8);
        if valor >> n & 1 != 0 {
            *byte |= mascara;
        } else {
            *byte &= !mascara;
        }
    }
}

/// El elemento `i` del campo en el cuerpo de un informe, con signo si su mínimo
/// lo tiene. `None` si el informe llegó corto.
pub fn valor(campo: &Campo, cuerpo: &[u8], i: u32) -> Option<i32> {
    if i >= campo.cuenta {
        return None;
    }
    let inicio = campo.inicio.checked_add(campo.bits.checked_mul(i)?)?;
    let crudo = extraer(cuerpo, inicio, campo.bits)?;
    if campo.minimo < 0 && campo.bits < 32 {
        let sobra = 32 - campo.bits;
        Some(((crudo << sobra) as i32) >> sobra)
    } else {
        Some(crudo as i32)
    }
}

/// Pone el elemento `i`, sin salirse del rango que declara el campo.
pub fn poner_valor(campo: &Campo, cuerpo: &mut [u8], i: u32, v: i32) {
    if i >= campo.cuenta {
        return;
    }
    let v = if campo.maximo >= campo.minimo { v.clamp(campo.minimo, campo.maximo) } else { v };
    let inicio = campo.inicio.saturating_add(campo.bits.saturating_mul(i));
    poner(cuerpo, inicio, campo.bits, v as u32);
}

/// Un informe en cero, listo para escribirle campos: con su byte de número por
/// delante si se numeran. `None` si no existe.
pub fn vacio(d: &Descriptor, tipo: TipoInforme, id: u8) -> Option<Vec<u8>> {
    let largo = d.largo(tipo, id)?;
    let mut bytes = alloc::vec![0u8; largo + usize::from(d.numerados)];
    if d.numerados
        && let Some(primero) = bytes.first_mut()
    {
        *primero = id;
    }
    Some(bytes)
}

/// El cuerpo de un informe completo (sin el byte del número) y su número.
pub fn cuerpo<'a>(d: &Descriptor, informe: &'a [u8]) -> Option<(u8, &'a [u8])> {
    if d.numerados {
        informe.split_first().map(|(&id, resto)| (id, resto))
    } else {
        Some((0, informe))
    }
}
