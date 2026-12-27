//! Qué presenta el firmware: discos sueltos, cajas y volúmenes.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::almacenamiento::{InfoUnidad, Limites, Lugar, Transporte, estado as en, sabe};
use hba::Hallado;
use hba::mapa::nivel;
use hba::util::{be32, u8_en};
use scsi::Rarezas;

use crate::adaptador::Pqi;
use crate::registros::ciss;

const MAXIMO_LUN: usize = 1024;
const ENTRADA: usize = 24;

/// Las entradas de REPORT PHYSICAL/LOGICAL LUNS, de 24 bytes cada una.
fn informe(p: &mut Pqi, codigo: u8, formato: u8) -> Result<Vec<u8>, Fallo> {
    let largo = 8 + MAXIMO_LUN * ENTRADA;
    let mut b = vec![0u8; largo];
    let mut cdb = [0u8; 16];
    cdb[0] = codigo;
    cdb[1] = formato;
    cdb[6..10].copy_from_slice(&(largo as u32).to_be_bytes());
    p.leer(&[0; 8], &cdb, &mut b)?;
    let bytes = be32(&b, 0) as usize;
    if bytes > largo - 8 {
        return Err(Fallo::no_soportado(&format!("un informe de {} bytes, más de {} unidades", bytes, MAXIMO_LUN)));
    }
    b.truncate(8 + bytes);
    b.drain(..8);
    Ok(b)
}

/// Una página VPD de un LUN; `None` si no la tiene.
fn vpd(p: &mut Pqi, lun: &[u8; 8], pagina: u8) -> Option<[u8; 64]> {
    let mut b = [0u8; 64];
    let mut cdb = [0u8; 16];
    cdb[..6].copy_from_slice(&[0x12, 1, pagina, 0, 64, 0]);
    p.leer(lun, &cdb, &mut b).ok()?;
    (b[1] == pagina).then_some(b)
}

fn lun_de(entrada: &[u8]) -> [u8; 8] {
    let mut l = [0; 8];
    if let Some(t) = entrada.get(..8) {
        l.copy_from_slice(t);
    }
    l
}

fn identificador(b: &[u8]) -> Vec<u8> {
    if b.iter().any(|&x| x != 0) { b.to_vec() } else { Vec::new() }
}

fn base(p: &Pqi, transporte: Transporte, lun: &[u8; 8]) -> InfoUnidad {
    InfoUnidad {
        transporte,
        lugar: Lugar { puerto: u32::from(lun[7] & 0x3f), objetivo: u32::from(lun[6]), unidad: u64::from_le_bytes(*lun) },
        limites: Limites {
            sectores: p.sectores_maximos(),
            tramos: p.tramos_maximos(),
            bytes_tramo: 1 << 20,
            alineacion: 4,
            frontera: 0,
            sin_huecos: 0,
            profundidad: u32::from(p.ranuras_de_datos()),
        },
        sabe: sabe::COLA,
        ..InfoUnidad::default()
    }
}

/// Estado de un volumen (página 0xc3): `(texto, bits)` si no está sano.
fn estado_volumen(estado: u8, banderas: u32) -> Option<(String, u32)> {
    let (texto, bits) = match estado {
        0 => ("", 0),
        1 => ("falló", en::CAIDA),
        2 => ("sin configurar", en::CAIDA),
        3 => ("degradado", en::DEGRADADA),
        4 => ("listo para reconstruirse", en::DEGRADADA),
        5 => ("reconstruyéndose", en::DEGRADADA),
        6 => ("se puso un disco equivocado", en::DEGRADADA),
        7 => ("un disco tiene mala conexión", en::DEGRADADA),
        11 => ("no está disponible", en::CAIDA),
        14 => ("expulsado", en::CAIDA),
        20 => ("cifrado sin clave", en::CAIDA),
        _ => ("en un estado especial", 0),
    };
    // Bit 0: el volumen no admite órdenes del equipo.
    let bits = if banderas & 1 != 0 { bits | en::CAIDA } else { bits };
    (estado != 0 || bits != 0).then(|| (format!("volumen: {} (estado {})", texto, estado), bits))
}

fn volumen(p: &mut Pqi, lun: [u8; 8], id: &[u8]) -> Hallado {
    let mut info = base(p, Transporte::Raid, &lun);
    info.identificador = identificador(id);
    let mut estado = 0;
    if let Some(b) = vpd(p, &lun, 0xc1) {
        info.notas.push(String::from(nivel::nombre(b[8])));
    }
    if let Some(b) = vpd(p, &lun, 0xc3)
        && let Some((texto, bits)) = estado_volumen(b[4], be32(&b, 8))
    {
        info.notas.push(texto);
        estado = bits;
    }
    Hallado { clave: u64::from_le_bytes(lun), base: info, rarezas: Rarezas::default(), estado }
}

/// Todo lo que hay. Deja en el adaptador la dirección de cada cosa.
pub fn listar(p: &mut Pqi) -> Result<Vec<Hallado>, Fallo> {
    let fisicas = informe(p, ciss::INFORMAR_FISICAS, ciss::FISICAS_FORMATO_2)
        .map_err(|f| f.en("informar los discos físicos"))?;
    let logicas = informe(p, ciss::INFORMAR_LOGICAS, ciss::LOGICAS_CON_IDENTIFICADOR)
        .map_err(|f| f.en("informar los volúmenes"))?;
    let mut hallados = Vec::new();
    let mut destinos = BTreeMap::new();
    for e in fisicas.chunks_exact(ENTRADA) {
        let lun = lun_de(e);
        let tipo = u8_en(e, 16);
        // La dirección nula y el tipo 7 son el controlador; el 5, un expansor.
        // Los ocultos son miembros de un volumen: no se tocan.
        if lun == [0; 8] || tipo == 7 || tipo == 5 || lun[3] & 0xc0 != 0 {
            continue;
        }
        let transporte = match tipo {
            1 => Transporte::Sata,
            9 => Transporte::Nvme,
            _ => Transporte::Sas,
        };
        let clave = u64::from_le_bytes(lun);
        let mut info = base(p, transporte, &lun);
        info.identificador = identificador(e.get(8..16).unwrap_or(&[]));
        info.sabe |= sabe::ENCHUFABLE;
        hallados.push(Hallado { clave, base: info, rarezas: Rarezas::default(), estado: 0 });
        destinos.insert(clave, lun);
    }
    for e in logicas.chunks_exact(ENTRADA) {
        let lun = lun_de(e);
        if lun == [0; 8] {
            continue;
        }
        // Se registra antes de preguntarle su nivel y su estado.
        destinos.insert(u64::from_le_bytes(lun), lun);
        hallados.push(volumen(p, lun, e.get(8..24).unwrap_or(&[])));
    }
    p.poner_destinos(destinos);
    Ok(hallados)
}
