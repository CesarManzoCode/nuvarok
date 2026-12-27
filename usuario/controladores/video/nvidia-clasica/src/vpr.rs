//! GP102 y siguientes (también GV100) arrancan con parte de la VRAM cerrada
//! (VPR) hasta que un microcódigo firmado, que corre en el falcon de NVDEC, la
//! limpia y la abre. Se hace al arrancar, antes de usar la VRAM. Fuentes: I-091.

use alloc::format;
use alloc::vec::Vec;

use controlador::pci::mmio::Registros;
use controlador::{Causa, Fallo, Firmware, espera};

use crate::chip::Chip;

/// Las carpetas del firmware, por conjunto de chips.
fn carpeta(conjunto: u16) -> Option<&'static str> {
    Some(match conjunto {
        0x132 => "gp102",
        0x134 => "gp104",
        0x136 => "gp106",
        0x137 => "gp107",
        0x138 => "gp108",
        0x140 => "gv100",
        _ => return None,
    })
}

/// Si la memoria protegida sigue cerrada.
fn cerrada(regs: &Registros) -> bool {
    regs.escribir32(0x10_0cd0, 2);
    regs.leer32(0x10_0cd0) & 0x10 != 0
}

/// Dónde está NVDEC y su bit en `NV_PMC_ENABLE`, según la tabla de motores del
/// chip (`NV_PTOP_DEVICE_INFO`).
fn nvdec(regs: &Registros) -> Option<(usize, u32)> {
    let (mut tipo, mut base, mut reinicio) = (u32::MAX, 0usize, None);
    for i in 0..64usize {
        let d = regs.leer32(0x02_2700 + i * 4);
        match d & 3 {
            0 => continue,
            1 => base = (d & 0x00ff_f000) as usize,
            2 => {
                if d & 0x04 != 0 {
                    reinicio = Some((d & 0x0000_3e00) >> 9);
                }
            }
            _ => tipo = (d & 0x7fff_fffc) >> 2,
        }
        if d & 0x8000_0000 != 0 {
            continue;
        }
        if tipo == 0x10
            && base != 0
            && let Some(r) = reinicio
        {
            return Some((base, 1u32.checked_shl(r)?));
        }
        (tipo, base, reinicio) = (u32::MAX, 0, None);
    }
    None
}

/// El microcódigo con su firma puesta, ya partido como se carga.
struct Microcodigo {
    imagen: Vec<u8>,
    /// Sin firmar: dónde en la imagen y en el falcon, y cuánto.
    abierto: (usize, usize),
    /// Firmado: dónde en la imagen, dónde en el falcon y cuánto.
    seguro: (usize, u32, usize),
    /// Sus datos: dónde en la imagen y cuánto.
    datos: (usize, usize),
}

/// Lee el archivo: cabecera común, cabecera de firma y reparto de la carga.
fn leer(archivo: &[u8]) -> Option<Microcodigo> {
    let palabra = |d: usize| -> Option<u32> {
        let b = archivo.get(d..d.checked_add(4)?)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let trozo = |d: usize, l: usize| archivo.get(d..d.checked_add(l)?);
    let campo = |base: usize, i: usize| palabra(base.checked_add(i * 4)?).map(|v| v as usize);
    let magia = palabra(0)?;
    let cabecera = campo(0, 3)?;
    let mut imagen = trozo(campo(0, 4)?, campo(0, 5)?)?.to_vec();
    let produccion = (campo(cabecera, 2)?, campo(cabecera, 3)?);
    let (mut lugar, mut corrida) = (campo(cabecera, 4)?, campo(cabecera, 5)?);
    match magia {
        // En los de NVIDIA estos dos dicen dónde leer el dato.
        0x0000_10de => (lugar, corrida) = (palabra(lugar)? as usize, palabra(corrida)? as usize),
        0x3b1d_14f0 => {}
        _ => return None,
    }
    let firma = trozo(produccion.0.checked_add(corrida)?, produccion.1)?;
    imagen.get_mut(lugar..lugar.checked_add(firma.len())?)?.copy_from_slice(firma);
    let carga = campo(cabecera, 6)?;
    let apps = campo(carga, 4)?;
    if apps == 0 || apps > 16 {
        return None;
    }
    let abierto = (campo(carga, 0)?, campo(carga, 1)?);
    let desde = campo(carga, 5)?;
    let medida = campo(carga, 5 + apps)?;
    let donde = u32::try_from(desde.checked_next_multiple_of(0x100)?).ok()?;
    let datos = (campo(carga, 2)?, campo(carga, 3)?);
    let dentro = |(d, l): (usize, usize)| d.checked_add(l).is_some_and(|f| f <= imagen.len());
    if !dentro(abierto) || !dentro((desde, medida)) || !dentro(datos) || abierto.0 % 0x100 != 0 {
        return None;
    }
    Some(Microcodigo { imagen, abierto, seguro: (desde, donde, medida), datos })
}

/// Los bytes de cuatro en cuatro, completados con ceros.
fn palabras(datos: &[u8]) -> impl Iterator<Item = u32> + '_ {
    datos.chunks(4).map(|p| {
        let mut b = [0u8; 4];
        b[..p.len()].copy_from_slice(p);
        u32::from_le_bytes(b)
    })
}

/// Código en `donde` de la IMEM, en bloques de 256 bytes con su etiqueta.
fn cargar_codigo(regs: &Registros, base: usize, donde: u32, datos: &[u8], seguro: bool) {
    regs.escribir32(base + 0x180, u32::from(seguro) << 28 | 1 << 24 | donde);
    for (i, bloque) in datos.chunks(0x100).enumerate() {
        regs.escribir32(base + 0x188, (donde >> 8).wrapping_add(i as u32));
        for p in palabras(bloque).chain(core::iter::repeat(0)).take(0x40) {
            regs.escribir32(base + 0x184, p);
        }
    }
}

/// Reinicia NVDEC y espera a que limpie sus memorias.
fn reiniciar(regs: &Registros, base: usize, bit: u32) -> Result<(), Fallo> {
    regs.cambiar32(base + 0x048, 3, 0);
    regs.escribir32(base + 0x014, u32::MAX);
    regs.cambiar32(0x00_0200, bit, 0);
    regs.asentar(0x00_0200);
    regs.cambiar32(0x00_0200, bit, bit);
    regs.asentar(0x00_0200);
    espera::bits("NVDEC no termina de limpiar su memoria", 10_000, 6, 0, || regs.leer32(base + 0x10c))?;
    // El falcon quiere saber en qué chip está.
    regs.escribir32(base + 0x084, regs.leer32(0));
    Ok(())
}

/// Abre la memoria protegida si está cerrada; `true` si hizo falta.
pub fn abrir(regs: &Registros, chip: &Chip, fw: &Firmware) -> Result<bool, Fallo> {
    let Some(carpeta) = carpeta(chip.conjunto) else { return Ok(false) };
    if !cerrada(regs) {
        return Ok(false);
    }
    let nombre = format!("nvidia/{carpeta}/nvdec/scrubber.bin");
    let archivo = fw.leer(&nombre)?;
    let m = leer(&archivo).ok_or_else(|| Fallo::protocolo(format!("el firmware «{nombre}» no se entiende")))?;
    let (base, bit) = nvdec(regs).ok_or_else(|| Fallo::protocolo("la tabla del chip no tiene NVDEC"))?;
    reiniciar(regs, base, bit)?;
    // Sin espacio de direcciones: solo lo que se le carga.
    regs.cambiar32(base + 0x624, 0x80, 0x80);
    regs.escribir32(base + 0x10c, 0);
    let parte = |(d, l): (usize, usize)| m.imagen.get(d..d + l).unwrap_or(&[]);
    let entrada = m.abierto.0 as u32;
    cargar_codigo(regs, base, entrada, parte(m.abierto), false);
    cargar_codigo(regs, base, m.seguro.1, parte((m.seguro.0, m.seguro.2)), true);
    regs.escribir32(base + 0x1c0, 1 << 24);
    for p in palabras(parte(m.datos)) {
        regs.escribir32(base + 0x1c4, p);
    }
    regs.escribir32(base + 0x040, 0xcafe_beef);
    regs.escribir32(base + 0x104, entrada);
    regs.escribir32(base + 0x100, 2);
    let detenido = espera::hasta(2_000_000, || regs.leer32(base + 0x100) & 0x10 != 0);
    let buzon = regs.leer32(base + 0x040);
    if !detenido || buzon != 0 || cerrada(regs) {
        return Err(Fallo::nuevo(
            if detenido { Causa::Protocolo } else { Causa::PlazoVencido },
            format!("la memoria protegida no se abrió: NVDEC devolvió {buzon:#010x}"),
        ));
    }
    Ok(true)
}
