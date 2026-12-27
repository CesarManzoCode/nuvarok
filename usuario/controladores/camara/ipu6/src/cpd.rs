//! El archivo de firmware del IPU6 (formato CPD): un manifiesto firmado, los
//! metadatos de cada componente y los módulos. De él sale el directorio que
//! verifica el coprocesador de seguridad.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;

const MARCA: u32 = 0x4450_4324; // "$CPD"
const MARCA_DIRECTORIO: u64 = 0x5f49_5550_4b44_525f;
const MAXIMO: usize = 16;
/// 16 entradas de dos palabras de 64 bits.
const DIRECTORIO: usize = MAXIMO * 16;
const EXTENSION: usize = 28;

fn u32_en(d: &[u8], en: usize) -> Result<u32, Fallo> {
    let b = d.get(en..en.saturating_add(4)).and_then(|b| <[u8; 4]>::try_from(b).ok());
    b.map(u32::from_le_bytes).ok_or_else(|| Fallo::protocolo(format!("firmware del IPU6 cortado en {en:#x}")))
}

fn rango(d: &[u8], desde: usize, largo: usize) -> Result<&[u8], Fallo> {
    d.get(desde..desde.saturating_add(largo))
        .ok_or_else(|| Fallo::protocolo(format!("el firmware del IPU6 dice {largo} bytes en {desde:#x} y no los tiene")))
}

/// Las entradas de un directorio CPD: (desplazamiento, largo).
fn entradas(d: &[u8]) -> Result<Vec<(usize, usize)>, Fallo> {
    if u32_en(d, 0)? != MARCA {
        return Err(Fallo::protocolo("el firmware del IPU6 no empieza como un CPD"));
    }
    let cuantas = u32_en(d, 4)? as usize;
    let cabecera = usize::from(*d.get(10).ok_or_else(|| Fallo::protocolo("cabecera CPD cortada"))?);
    if cuantas > 64 {
        return Err(Fallo::protocolo(format!("un CPD de {cuantas} entradas")));
    }
    let mut lista = Vec::with_capacity(cuantas);
    for i in 0..cuantas {
        let base = cabecera + i * 24;
        lista.push((u32_en(d, base + 12)? as usize, u32_en(d, base + 16)? as usize));
    }
    Ok(lista)
}

/// Arma el directorio de paquetes. `direccion` es donde el IPU ve el archivo;
/// `componente` es el largo de cada entrada de metadatos de este chip.
pub fn directorio(archivo: &[u8], direccion: u32, componente: usize) -> Result<Vec<u8>, Fallo> {
    let partes = entradas(archivo)?;
    let [manifiesto, metadatos, modulos, ..] = partes.as_slice() else {
        return Err(Fallo::protocolo("al firmware del IPU6 le faltan partes"));
    };
    let man = rango(archivo, manifiesto.0, manifiesto.1)?;
    let met = rango(archivo, metadatos.0, metadatos.1)?;
    let mods = rango(archivo, modulos.0, modulos.1)?;
    if man.len() > 8192 || met.len() > 65536 || met.len() < EXTENSION {
        return Err(Fallo::protocolo("manifiesto o metadatos del firmware del IPU6 de largo imposible"));
    }
    // Extensión de la unidad de imagen (0x10) con el firmware principal (2).
    if u32_en(met, 0)? != 0x10 || u32_en(met, 8)? != 2 || (met.len() - EXTENSION) % componente != 0 {
        return Err(Fallo::protocolo("los metadatos del firmware no son los de este IPU6"));
    }
    let interno = u32_en(mods, 0)? as usize;
    let lista = entradas(rango(mods, interno, mods.len().saturating_sub(interno))?)?;
    if lista.len() >= MAXIMO {
        return Err(Fallo::protocolo(format!("{} módulos en el firmware del IPU6", lista.len())));
    }
    let base = u64::from(direccion).saturating_add(modulos.0 as u64);
    let mut d = alloc::vec![0u8; DIRECTORIO];
    let mut poner = |n: usize, v: u64| {
        if let Some(c) = d.get_mut(n * 8..n * 8 + 8) {
            c.copy_from_slice(&v.to_le_bytes());
        }
    };
    poner(0, MARCA_DIRECTORIO);
    poner(1, lista.len() as u64 + 1);
    for (i, (desde, largo)) in lista.iter().enumerate() {
        rango(mods, *desde, *largo)?;
        let c = EXTENSION + i * componente;
        let identidad = u32_en(met, c)?;
        let version = u32_en(met, c + 8)?;
        if identidad > 127 || version > 0xffff {
            return Err(Fallo::protocolo(format!("componente {identidad} versión {version:#x} en el firmware del IPU6")));
        }
        poner(2 + 2 * i, base.saturating_add(*desde as u64));
        poner(3 + 2 * i, (*largo as u64 & 0xff_ffff) | u64::from(version) << 32 | u64::from(identidad) << 48);
    }
    d.extend_from_slice(man);
    d.extend_from_slice(met);
    Ok(d)
}
