//! Lectura y escritura de enteros pequeños en búferes, sin pánico: una lectura
//! fuera del búfer da cero (quien parsea valida los largos antes de fiarse del
//! valor) y una escritura fuera del búfer no hace nada.

#[inline]
pub fn l16(b: &[u8], o: usize) -> u16 {
    match o.checked_add(2).and_then(|f| b.get(o..f)) {
        Some(s) => u16::from_le_bytes([s[0], s[1]]),
        None => 0,
    }
}

#[inline]
pub fn l32(b: &[u8], o: usize) -> u32 {
    match o.checked_add(4).and_then(|f| b.get(o..f)) {
        Some(s) => u32::from_le_bytes([s[0], s[1], s[2], s[3]]),
        None => 0,
    }
}

#[inline]
pub fn l64(b: &[u8], o: usize) -> u64 {
    match o.checked_add(8).and_then(|f| b.get(o..f)) {
        Some(s) => u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]),
        None => 0,
    }
}

#[inline]
pub fn e16(b: &mut [u8], o: usize, v: u16) {
    if let Some(d) = o.checked_add(2).and_then(|f| b.get_mut(o..f)) {
        d.copy_from_slice(&v.to_le_bytes());
    }
}

#[inline]
pub fn e32(b: &mut [u8], o: usize, v: u32) {
    if let Some(d) = o.checked_add(4).and_then(|f| b.get_mut(o..f)) {
        d.copy_from_slice(&v.to_le_bytes());
    }
}

#[inline]
pub fn e64(b: &mut [u8], o: usize, v: u64) {
    if let Some(d) = o.checked_add(8).and_then(|f| b.get_mut(o..f)) {
        d.copy_from_slice(&v.to_le_bytes());
    }
}

/// Redondea hacia arriba a múltiplo de 8.
#[inline]
pub const fn alinear8(n: usize) -> usize {
    (n + 7) & !7
}

/// Redondea `n` hacia arriba a múltiplo de `m` (potencia de dos).
#[inline]
pub const fn alinear(n: u64, m: u64) -> u64 {
    (n + m - 1) & !(m - 1)
}

/// Unidades UTF-16 en little endian a partir de `b[o..o + 2 * n]`; vacío si no caben.
pub fn unidades(b: &[u8], o: usize, n: usize) -> alloc::vec::Vec<u16> {
    let mut v = alloc::vec::Vec::new();
    let fin = match n.checked_mul(2).and_then(|x| x.checked_add(o)) {
        Some(f) if f <= b.len() => f,
        _ => return v,
    };
    let mut i = o;
    while i < fin {
        v.push(u16::from_le_bytes([b[i], b[i + 1]]));
        i += 2;
    }
    v
}

