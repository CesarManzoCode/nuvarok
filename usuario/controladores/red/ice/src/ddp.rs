//! El paquete DDP: un archivo con segmentos; los de firma dicen qué tramo de
//! búferes de 4 KiB del segmento de configuración va con cada firma, y el
//! firmware los comprueba. Formato cotejado con los encabezados de datos de
//! Intel (I-077).

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;

pub const BUFER_DDP: usize = 4096;
const SEG_FIRMA: u32 = 0x1001;
const METADATOS: u32 = 0x8000_0000;

/// Un búfer por cargar; `ultimo` cierra la descarga.
pub struct Paso<'a> {
    pub bufer: &'a [u8],
    pub ultimo: bool,
}

fn u32_de(b: &[u8], d: usize) -> Result<u32, Fallo> {
    d.checked_add(4)
        .and_then(|h| b.get(d..h))
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| Fallo::protocolo(format!("el paquete DDP está cortado en {d:#x}")))
}

/// La tabla de búferes que empieza en `d`: su cuenta y luego los búferes.
fn tabla(b: &[u8], d: usize) -> Result<Vec<&[u8]>, Fallo> {
    let cuantos = u32_de(b, d)? as usize;
    let datos = b.get(d + 4..).unwrap_or(&[]);
    if cuantos > datos.len() / BUFER_DDP {
        return Err(Fallo::protocolo(format!("el paquete DDP declara {cuantos} búferes que no caben")));
    }
    Ok(datos.chunks_exact(BUFER_DDP).take(cuantos).collect())
}

fn es_de_metadatos(b: &[u8]) -> bool {
    // El tipo de la primera sección.
    u32_de(b, 4).is_ok_and(|t| t & METADATOS != 0)
}

fn segmento(p: &[u8], i: usize) -> Result<&[u8], Fallo> {
    let d = u32_de(p, 8 + i * 4)? as usize;
    let tamano = u32_de(p, d.saturating_add(8))? as usize;
    d.checked_add(tamano)
        .and_then(|h| p.get(d..h))
        .ok_or_else(|| Fallo::protocolo(format!("el segmento {i} del paquete DDP se sale del archivo")))
}

/// Los búferes del segmento de configuración: tras la cabecera (44 bytes) van
/// la tabla de aparatos, la de versiones de la NVM y la de búferes.
fn configuracion(seg: &[u8]) -> Result<Vec<&[u8]>, Fallo> {
    let aparatos = u32_de(seg, 44)? as usize;
    let nvm = aparatos.saturating_mul(8).saturating_add(48);
    let versiones = u32_de(seg, nvm)? as usize;
    tabla(seg, versiones.saturating_mul(4).saturating_add(nvm + 4))
}

fn anadir<'a>(pasos: &mut Vec<Paso<'a>>, bufers: &[&'a [u8]], cerrar: bool) {
    // Los de metadatos no se cargan, ni nada que les siga.
    for (i, &b) in bufers.iter().enumerate() {
        if i == 0 && es_de_metadatos(b) {
            return;
        }
        let ultimo = cerrar && bufers.get(i + 1).is_none_or(|s| es_de_metadatos(s));
        pasos.push(Paso { bufer: b, ultimo });
        if ultimo {
            return;
        }
    }
}

/// Lo que hay que cargar, en orden, para un chip cuyo segmento de
/// configuración es `tipo` y cuya firma es `firma`.
pub fn pasos(p: &[u8], tipo: u32, firma: u32) -> Result<Vec<Paso<'_>>, Fallo> {
    if p.first() != Some(&1) {
        return Err(Fallo::no_soportado("esta versión del formato del paquete DDP"));
    }
    let cuantos = (u32_de(p, 4)? as usize).min(64);
    let mut pasos = Vec::new();
    for i in 0..cuantos {
        let seg = segmento(p, i)?;
        // Firma: para qué chip (44), su tipo (48), segmento firmado (52),
        // primer búfer (56), cuántos (60), banderas (64), 40 reservados y la
        // tabla de búferes de la firma.
        if u32_de(seg, 0)? != SEG_FIRMA || u32_de(seg, 44)? != tipo || u32_de(seg, 48)? != firma {
            continue;
        }
        anadir(&mut pasos, &tabla(seg, 108)?, false);
        let (cual, desde, n, banderas) = (u32_de(seg, 52)? as usize, u32_de(seg, 56)? as usize, u32_de(seg, 60)? as usize, u32_de(seg, 64)?);
        let ultima = banderas & 0x8000_0000 == 0 || banderas & 1 != 0;
        if n == 0 {
            continue;
        }
        let todos = configuracion(segmento(p, cual)?)?;
        let tramo = desde
            .checked_add(n)
            .and_then(|h| todos.get(desde..h))
            .ok_or_else(|| Fallo::protocolo("la firma del paquete DDP señala búferes que no existen"))?;
        anadir(&mut pasos, tramo, ultima);
    }
    if pasos.is_empty() {
        return Err(Fallo::no_soportado(&format!("el paquete DDP no trae la firma de este chip (segmento {tipo:#x}, firma {firma})")));
    }
    Ok(pasos)
}

/// Las secciones de tipo `id` del segmento de configuración `tipo`.
pub fn secciones(p: &[u8], tipo: u32, id: u32) -> Result<Vec<&[u8]>, Fallo> {
    let mut hallan = Vec::new();
    for i in 0..(u32_de(p, 4)? as usize).min(64) {
        let seg = segmento(p, i)?;
        if u32_de(seg, 0)? != tipo {
            continue;
        }
        for b in configuracion(seg)? {
            // Cuántas secciones; cada entrada: tipo, dónde y cuánto.
            let cuantas = (u32_de(b, 0)? & 0xffff) as usize;
            for k in 0..cuantas.min(511) {
                if u32_de(b, 4 + k * 8)? != id {
                    continue;
                }
                let donde = u32_de(b, 8 + k * 8)?;
                let (desde, largo) = ((donde & 0xffff) as usize, (donde >> 16) as usize);
                if let Some(s) = b.get(desde..desde + largo) {
                    hallan.push(s);
                }
            }
        }
    }
    Ok(hallan)
}
