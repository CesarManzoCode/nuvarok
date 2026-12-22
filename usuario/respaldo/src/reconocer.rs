//! Reconoce lo que ya hay en un aparato antes de escribir en él: preparar un
//! almacén no pisa un volumen ajeno sin una orden explícita.

use comun::bloques::{AparatoBloques, ErrorBloques};

/// Cuántos bytes del comienzo se miran (alcanza para el superbloque de Btrfs).
const MIRADOS: usize = 68 * 1024;

/// Las firmas: desplazamiento, bytes y qué es.
const FIRMAS: &[(usize, &[u8], &str)] = &[
    (3, b"NTFS    ", "un volumen NTFS"),
    (3, b"EXFAT   ", "un volumen exFAT"),
    (54, b"FAT", "un volumen FAT12 o FAT16"),
    (82, b"FAT32", "un volumen FAT32"),
    (0, b"XFSB", "un volumen XFS"),
    (0, b"LUKS\xba\xbe", "un volumen cifrado LUKS"),
    (512, b"EFI PART", "una tabla de particiones GPT"),
    (4096, b"EFI PART", "una tabla de particiones GPT"),
    (512, b"LABELONE", "un volumen físico LVM"),
    (1024 + 56, b"\x53\xef", "un volumen ext2, ext3 o ext4"),
    (1024, b"\x10\x20\xf5\xf2", "un volumen F2FS"),
    (4096, b"\xfc\x4e\x2b\xa9", "un miembro de un arreglo RAID de software"),
    (4096 - 10, b"SWAPSPACE2", "un área de intercambio de Linux"),
    (32769, b"CD001", "una imagen ISO 9660"),
    (65536 + 64, b"_BHRfS_M", "un volumen Btrfs"),
];

/// Qué sistema de archivos o volumen conocido hay en `aparato`, si hay alguno.
pub fn reconocer(aparato: &mut dyn AparatoBloques) -> Result<Option<&'static str>, ErrorBloques> {
    let tamano = aparato.tamano_bloque();
    let largo = (MIRADOS.div_ceil(tamano) as u64).min(aparato.cantidad_bloques()) as usize * tamano;
    let mut inicio = alloc::vec![0u8; largo];
    aparato.leer(0, &mut inicio)?;
    for &(desde, firma, que) in FIRMAS {
        if inicio.get(desde..desde + firma.len()) == Some(firma) {
            return Ok(Some(que));
        }
    }
    // Un sector de arranque con 55 AA y alguna entrada de partición.
    if inicio.get(510..512) == Some(&[0x55, 0xAA][..]) && (0..4).any(|i| inicio[446 + 16 * i + 4] != 0) {
        return Ok(Some("una tabla de particiones MBR"));
    }
    Ok(None)
}
