//! Los metadatos de Promise, que usan también los chips AMD y ATI anteriores a
//! RAIDXpert2. Cada disco lleva hasta dos registros de 2 KiB cerca del final, uno
//! por volumen, con todos los discos del volumen. Little endian.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun::bloques::AparatoBloques;

use super::{Campos, Disco, Formato, Puesto, Volumen, leer};
use crate::superbloque as sbq;
use crate::{ErrorRaid, Nivel};

const FIRMA: &[u8] = b"Promise Technology, Inc.";
const SECTORES: usize = 4;
/// Sectores desde el final hasta el primer registro, y de uno al otro.
const DESDE_EL_FINAL: u64 = 63;
const PASO: u64 = 14;
const REGISTROS: u64 = 2;
const MAXIMO_DISCOS: usize = 8;
const DISCOS: usize = 564;
const LARGO_DISCO: usize = 12;

const INTEGRO: u32 = 0x80;
const DISCO_EN_LINEA: u8 = 0x02;
const DISCO_ASIGNADO: u8 = 0x04;
const DISCO_REHACIENDO: u8 = 0x20;
const DISCO_CAIDO: u8 = 0x40;
const VOLUMEN_MARCADO: u8 = 0x20;
const VOLUMEN_MIGRANDO: u8 = 0x40;

/// Los registros válidos de un disco.
fn cargar<D: AparatoBloques + ?Sized>(ap: &mut D, disco: usize) -> Result<Vec<Vec<u8>>, ErrorRaid> {
    let mut hay = Vec::new();
    let Some(base) = sbq::sectores(ap).checked_sub(DESDE_EL_FINAL).filter(|_| ap.tamano_bloque() == 512) else { return Ok(hay) };
    for k in 0..REGISTROS {
        let b = leer(ap, disco, base + k * PASO, SECTORES)?;
        let c = Campos(&b);
        let suma = (0..511).fold(0u32, |s, i| s.wrapping_add(c.u32(i * 4)));
        if !b.starts_with(FIRMA) || suma != c.u32(2044) || c.u32(512) & INTEGRO == 0 {
            break;
        }
        hay.push(b);
    }
    Ok(hay)
}

pub fn reconocer<D: AparatoBloques + ?Sized>(ap: &mut D) -> Result<bool, ErrorRaid> {
    Ok(!cargar(ap, 0)?.is_empty())
}

/// La mitad alta de un sector, que los registros viejos traen con un relleno.
fn alto(c: &Campos<'_>, en: usize) -> u64 {
    let viejo = c.u32(882) == 0x8b8c_8d8e && c.u32(886) == 0x8788_898a && c.u32(890) == 0x8384_8586;
    if viejo { 0 } else { u64::from(c.u32(en)) << 32 }
}

pub fn volumenes<D: AparatoBloques + ?Sized>(discos: &mut [Disco<D>]) -> Result<Vec<Volumen>, ErrorRaid> {
    let mut registros: Vec<(usize, Vec<u8>)> = Vec::new();
    for (i, d) in discos.iter_mut().enumerate() {
        // Los que no están asignados son de un repuesto.
        registros.extend(cargar(&mut *d.ap, i)?.into_iter().filter(|b| b[516] & DISCO_ASIGNADO != 0).map(|b| (i, b)));
    }
    let mut ids: Vec<u64> = Vec::new();
    for (_, b) in &registros {
        let id = Campos(b).u64(556);
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids.iter().map(|&id| volumen(&registros, id)).collect()
}

fn volumen(registros: &[(usize, Vec<u8>)], id: u64) -> Result<Volumen, ErrorRaid> {
    let suyos: Vec<(usize, Campos<'_>)> = registros.iter().map(|(i, b)| (*i, Campos(b))).filter(|(_, c)| c.u64(556) == id).collect();
    let generacion = |c: &Campos<'_>| c.u16(540);
    let Some((_, c)) = suyos.iter().max_by_key(|(_, c)| generacion(c)) else {
        return Err(ErrorRaid::NoArma(String::from("un volumen de Promise sin registros")));
    };
    let nombre = c.texto(660, 32);
    let (estado, tipo, n) = (c.u8(542), c.u8(543), usize::from(c.u8(544)));
    if n == 0 || n > MAXIMO_DISCOS {
        return Err(ErrorRaid::NoArma(format!("«{}» dice tener {} discos", nombre, n)));
    }
    // El byte dice de cuántos sectores es el bloque; fuera de 1 a 8 no dice nada.
    if estado & VOLUMEN_MIGRANDO != 0 || (2..=8).contains(&c.u8(749)) {
        return Err(ErrorRaid::NoSoportado(format!("«{}» está cambiando de forma o usa bloques de más de 512 bytes", nombre)));
    }
    let (nivel, disposicion) = match (tipo, c.u8(546), n) {
        (0x00, _, _) => (Nivel::Raid0, 0),
        (0x01, 1, _) => (Nivel::Raid1, 0),
        (0x01, 2, 4) => (Nivel::Raid10, 0x102),
        // Izquierda asimétrica.
        (0x04, _, 3..) => (Nivel::Raid5, 0),
        (0x08, _, _) | (0x10, _, 1) => (Nivel::Lineal, 0),
        (t, ancho, _) => return Err(ErrorRaid::NoSoportado(format!("«{}» es de tipo {:#04x} con {} discos y {} franjas", nombre, t, n, ancho))),
    };
    let area = |c: &Campos<'_>| (u64::from(c.u32(528)) | alto(c, 882), u64::from(c.u32(532)) | alto(c, 886));
    let mut puestos: Vec<Puesto> = (0..n)
        .map(|_| Puesto { disco: None, falta: String::from("no se dio su disco"), desde: 0, sectores: area(c).1, malos: Vec::new() })
        .collect();
    for (i, x) in &suyos {
        let propio = x.u64(520);
        let Some(k) = (0..n).find(|k| c.u64(DISCOS + k * LARGO_DISCO + 4) == propio) else { continue };
        // Las dos mitades del espejo van una tras otra; en md, cada par junto.
        let lugar = if nivel == Nivel::Raid10 { k / 2 + k % 2 * 2 } else { k };
        let marcas = c.u8(DISCOS + k * LARGO_DISCO);
        let p = &mut puestos[lugar];
        if generacion(x) != generacion(c) {
            p.falta = format!("el disco {} está atrasado: va en {} y el volumen en {}", i, generacion(x), generacion(c));
        } else if marcas & (DISCO_CAIDO | DISCO_REHACIENDO) != 0 || marcas & DISCO_EN_LINEA == 0 {
            p.falta = format!("el firmware da el disco {} por caído o a medio reconstruir (marcas {:#04x})", i, marcas);
        } else if p.disco.is_some() {
            return Err(ErrorRaid::NoArma(format!("«{}»: dos discos dicen ocupar el lugar {}", nombre, lugar)));
        } else {
            (p.desde, p.sectores) = area(x);
            p.disco = Some(*i);
        }
    }
    let total_alto = c.u32(744);
    let sectores = u64::from(c.u32(548)) | if total_alto < 256 { u64::from(total_alto) << 32 } else { 0 };
    let mut uuid = [0u8; 16];
    uuid[..8].copy_from_slice(&id.to_le_bytes());
    uuid[8..16].copy_from_slice(b"PROMISE\0");
    Ok(Volumen {
        formato: Formato::Promise,
        nombre,
        uuid,
        nivel,
        disposicion,
        trozo: if matches!(nivel, Nivel::Raid1 | Nivel::Lineal) { 0 } else { 1u64.checked_shl(u32::from(c.u8(545))).unwrap_or(0) },
        sectores,
        sucio: estado & VOLUMEN_MARCADO != 0,
        puestos,
    })
}
