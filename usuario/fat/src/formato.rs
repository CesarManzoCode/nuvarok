//! Un volumen FAT32 nuevo y vacío, con la disposición que piden las
//! particiones de sistema EFI.

use alloc::vec;
use alloc::vec::Vec;

use comun::bloques::AparatoBloques;

use crate::volumen::MAX_CLUSTERES_FAT16;
use crate::{ErrorFat, atributo};

const RESERVADOS: u64 = 32;
const COPIAS: u64 = 2;
const SECTOR_FSINFO: u64 = 1;
const SECTOR_RESPALDO: u64 = 6;
const BYTES_CLUSTER: u64 = 4096;
/// Lo que se pone en cero de una vez.
const BYTES_CEROS: u64 = 64 * 1024;

/// Deja el aparato entero como un FAT32 vacío con esa etiqueta (ASCII, hasta
/// 11 letras) y ese número de serie. El sector de arranque va al final: un
/// formateo a medias no se reconoce como volumen.
pub fn formatear<A: AparatoBloques>(aparato: &mut A, etiqueta: &str, serie: u32) -> Result<(), ErrorFat> {
    let tamano = aparato.tamano_bloque() as u64;
    if !(512..=4096).contains(&tamano) {
        return Err(ErrorFat::Formato("FAT32 pide sectores de 512 a 4096 bytes"));
    }
    let total = aparato.cantidad_bloques().min(u64::from(u32::MAX));
    let mut por_cluster = (BYTES_CLUSTER / tamano).max(1);
    let sectores_fat = loop {
        // De más en unos pocos sectores: no descuenta lo que ocupan las FAT.
        let fat = ((total.saturating_sub(RESERVADOS) / por_cluster + 2) * 4).div_ceil(tamano);
        let datos = total.saturating_sub(RESERVADOS + COPIAS * fat);
        if datos / por_cluster >= u64::from(MAX_CLUSTERES_FAT16) {
            break fat;
        }
        if por_cluster == 1 {
            return Err(ErrorFat::Formato("el tramo es demasiado chico para FAT32"));
        }
        por_cluster /= 2;
    };
    let inicio_datos = RESERVADOS + COPIAS * sectores_fat;
    let clusteres = (total - inicio_datos) / por_cluster;

    let fin = inicio_datos + por_cluster;
    let ceros = vec![0u8; BYTES_CEROS as usize];
    let mut desde = 0;
    while desde < fin {
        let n = (fin - desde).min(BYTES_CEROS / tamano);
        aparato.escribir(desde, &ceros[..(n * tamano) as usize])?;
        desde += n;
    }

    let mut nombre = [b' '; 11];
    for (d, o) in nombre.iter_mut().zip(etiqueta.bytes()) {
        *d = o.to_ascii_uppercase();
    }
    let sector = || -> Vec<u8> { vec![0u8; tamano as usize] };

    // Las dos entradas reservadas y la raíz, de un solo clúster.
    let mut fat = sector();
    for (k, v) in [0x0FFF_FFF8u32, 0x0FFF_FFFF, 0x0FFF_FFFF].into_iter().enumerate() {
        fat[4 * k..4 * k + 4].copy_from_slice(&v.to_le_bytes());
    }
    for copia in 0..COPIAS {
        aparato.escribir(RESERVADOS + copia * sectores_fat, &fat)?;
    }
    let mut raiz = sector();
    raiz[..11].copy_from_slice(&nombre);
    raiz[11] = atributo::ETIQUETA;
    aparato.escribir(inicio_datos, &raiz)?;

    let mut info = sector();
    info[0..4].copy_from_slice(&0x4161_5252u32.to_le_bytes());
    info[484..488].copy_from_slice(&0x6141_7272u32.to_le_bytes());
    info[488..492].copy_from_slice(&(clusteres as u32 - 1).to_le_bytes());
    info[492..496].copy_from_slice(&3u32.to_le_bytes());
    info[508..512].copy_from_slice(&0xAA55_0000u32.to_le_bytes());

    let mut b = sector();
    b[0..3].copy_from_slice(&[0xEB, 0x58, 0x90]);
    b[3..11].copy_from_slice(b"NUVAROK ");
    b[11..13].copy_from_slice(&(tamano as u16).to_le_bytes());
    b[13] = por_cluster as u8;
    b[14..16].copy_from_slice(&(RESERVADOS as u16).to_le_bytes());
    b[16] = COPIAS as u8;
    b[21] = 0xF8;
    b[24..26].copy_from_slice(&63u16.to_le_bytes());
    b[26..28].copy_from_slice(&255u16.to_le_bytes());
    b[32..36].copy_from_slice(&(total as u32).to_le_bytes());
    b[36..40].copy_from_slice(&(sectores_fat as u32).to_le_bytes());
    b[44..48].copy_from_slice(&2u32.to_le_bytes());
    b[48..50].copy_from_slice(&(SECTOR_FSINFO as u16).to_le_bytes());
    b[50..52].copy_from_slice(&(SECTOR_RESPALDO as u16).to_le_bytes());
    b[64] = 0x80;
    b[66] = 0x29;
    b[67..71].copy_from_slice(&serie.to_le_bytes());
    b[71..82].copy_from_slice(&nombre);
    b[82..90].copy_from_slice(b"FAT32   ");
    b[510] = 0x55;
    b[511] = 0xAA;

    aparato.escribir(SECTOR_RESPALDO + SECTOR_FSINFO, &info)?;
    aparato.escribir(SECTOR_RESPALDO, &b)?;
    aparato.escribir(SECTOR_FSINFO, &info)?;
    aparato.vaciar()?;
    aparato.escribir(0, &b)?;
    aparato.vaciar()?;
    Ok(())
}
