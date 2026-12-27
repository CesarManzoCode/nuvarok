//! El firmware `carl9170-1.fw` describe en una cadena de fichas qué sabe hacer
//! y dónde va en el chip. Se comprueba entero antes de subirlo (I-096).

use alloc::format;

use controlador::Fallo;

/// Los bits de capacidades que se miran.
pub mod puede {
    pub const DE_PRUEBA: u32 = 1 << 0;
    pub const MINICARGADOR: u32 = 1 << 1;
    pub const INICIA_USB: u32 = 1 << 2;
    pub const FLUJO_BAJADA: u32 = 1 << 4;
    pub const FLUJO_SUBIDA: u32 = 1 << 5;
    pub const INSERVIBLE: u32 = 1 << 6;
    pub const PHY: u32 = 1 << 7;
    pub const CLAVES: u32 = 1 << 8;
    pub const GRUPOS_TRAS_BALIZA: u32 = 1 << 9;
    pub const CONTESTA_BAR: u32 = 1 << 10;
    pub const FILTRO: u32 = 1 << 13;
    /// Sabe apagar la radio, y también en 5 GHz.
    pub const AHORRO: u32 = 1 << 12;
    pub const AHORRO_5G: u32 = 1 << 15;
    pub const CONTADORES: u32 = 1 << 16;
}

#[derive(Clone, Copy, Debug)]
pub struct Ficha {
    pub capacidades: u32,
    pub direccion: u32,
    /// Lo que se salta del principio del archivo al subirlo.
    pub salto: usize,
    pub baliza_direccion: u32,
    pub baliza_largo: usize,
    /// Memoria del chip para enviar: cuántos bloques y de qué tamaño.
    pub bloques: usize,
    pub largo_bloque: usize,
    pub largo_rx: usize,
    pub interfaces: u8,
}

/// CRC-32 reflejado sin la inversión final, como lo calcula el firmware.
fn crc32(inicial: u32, datos: &[u8]) -> u32 {
    let mut c = inicial;
    for &b in datos {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = c >> 1 ^ 0xedb8_8320 & 0u32.wrapping_sub(c & 1);
        }
    }
    c
}

fn u16_en(d: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(i..i + 2)?.try_into().ok()?))
}

fn u32_en(d: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(i..i + 4)?.try_into().ok()?))
}

/// Dónde empieza y cuánto mide la ficha `magia` compatible con `version`.
fn buscar(d: &[u8], desde: usize, magia: &[u8; 4], minimo: usize, version: u8) -> Option<(usize, usize)> {
    let mut i = desde;
    loop {
        let cabeza = d.get(i..i + 8)?;
        let largo = usize::from(u16_en(d, i + 4)?);
        let (min, actual) = (cabeza[6], cabeza[7]);
        if &cabeza[..4] == magia && actual >= version && min <= version && largo >= minimo && i + largo <= d.len() {
            return Some((i, largo));
        }
        if &cabeza[..4] == b"LAST" || !(8..8192).contains(&largo) {
            return None;
        }
        i += largo;
    }
}

fn direccion_valida(d: u32) -> bool {
    (0x10_0000..0x11_8000).contains(&d) || (0x20_0000..0x20_8000).contains(&d)
}

pub fn leer(d: &[u8]) -> Result<Ficha, Fallo> {
    let malo = |que: &str| Fallo::protocolo(format!("carl9170-1.fw no sirve: {}", que));
    if !(32..=16384).contains(&d.len()) {
        return Err(malo("tamaño fuera de rango"));
    }
    let inicio = d.windows(4).position(|v| v == b"OTAR").ok_or_else(|| malo("no tiene ficha"))?;
    let (ultima, _) = buscar(d, inicio, b"LAST", 8, 2).ok_or_else(|| malo("la cadena de fichas no termina"))?;
    let (otus, _) = buscar(d, inicio, b"OTAR", 32, 7).ok_or_else(|| malo("la ficha del chip es de otra versión"))?;
    if let Some((comprobacion, _)) = buscar(d, inicio, b"CHK\0", 16, 2) {
        let fichas = (ultima + 8).saturating_sub(otus);
        let largo = d.len().saturating_sub(if fichas < d.len() { fichas } else { 0 });
        let cubierto = d.len().min(comprobacion.saturating_sub(otus));
        let suma = crc32(!0, d.get(..largo).unwrap_or(d));
        let cabecera = d.get(otus..otus + cubierto).ok_or_else(|| malo("fichas cortadas"))?;
        if largo < 256 || u32_en(d, comprobacion + 8) != Some(suma) {
            return Err(malo("la suma del código no coincide"));
        }
        if u32_en(d, comprobacion + 12) != Some(crc32(suma, cabecera)) {
            return Err(malo("la suma de las fichas no coincide"));
        }
    }
    let campo32 = |i: usize| u32_en(d, otus + i).ok_or_else(|| malo("ficha cortada"));
    let campo16 = |i: usize| u16_en(d, otus + i).map(usize::from).ok_or_else(|| malo("ficha cortada"));
    let byte = |i: usize| d.get(otus + i).copied().ok_or_else(|| malo("ficha cortada"));
    let capacidades = campo32(8)?;
    let api = byte(30)?;
    let obligatorias = puede::DE_PRUEBA | puede::INICIA_USB | puede::PHY | puede::CONTESTA_BAR;
    if capacidades & obligatorias != obligatorias || capacidades & puede::INSERVIBLE != 0 {
        return Err(malo("le faltan funciones"));
    }
    if api != 1 {
        return Err(malo(&format!("habla la versión {} de órdenes y se conoce la 1", api)));
    }
    let ficha = Ficha {
        capacidades,
        direccion: campo32(12)?,
        salto: if capacidades & puede::MINICARGADOR != 0 { campo16(22)? } else { 0 },
        baliza_direccion: campo32(16)?,
        baliza_largo: campo16(20)?,
        bloques: usize::from(byte(28)?.min(0xfe)),
        largo_bloque: campo16(24)?,
        largo_rx: campo16(26)?,
        interfaces: byte(31)?,
    };
    if !(1..7).contains(&ficha.interfaces)
        || ficha.bloques < 16
        || byte(29)? == 0
        || !(64..=512).contains(&ficha.largo_bloque)
        || !(4096..=32768).contains(&ficha.largo_rx)
        || !direccion_valida(ficha.direccion)
        || ficha.salto >= d.len()
    {
        return Err(malo("sus medidas no tienen sentido"));
    }
    Ok(ficha)
}
