//! Lo que IDENTIFY dice además de lo de `Identificacion`, IDENTIFY PACKET
//! DEVICE, el descarte y los FIS de órdenes sueltas.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::almacenamiento::RegistrosAta;

use crate::identificar::{LARGO_FIS, LARGO_IDENTIFICAR, palabra, texto_ata};

/// Órdenes que no son de leer ni escribir sectores.
pub mod orden {
    pub const PAQUETE: u8 = 0xA0;
    pub const IDENTIFICAR_PAQUETE: u8 = 0xA1;
    pub const SMART: u8 = 0xB0;
    /// DATA SET MANAGEMENT; con el bit 0 de las características, TRIM.
    pub const CONJUNTO_DATOS: u8 = 0x06;
    pub const LEER_REGISTRO_EXT: u8 = 0x2F;
    pub const FIJAR_CARACTERISTICA: u8 = 0xEF;
    /// STANDBY IMMEDIATE: caché al medio, cabezas afuera y motor quieto.
    pub const REPOSO_YA: u8 = 0xE0;
    pub const REINICIAR_APARATO: u8 = 0x08;
}

/// Subórdenes de SET FEATURES.
pub mod caracteristica {
    pub const MODO_TRANSFERENCIA: u8 = 0x03;
    pub const CACHE_ESCRITURA_SI: u8 = 0x02;
    pub const CACHE_ESCRITURA_NO: u8 = 0x82;
    pub const AHORRO_SI: u8 = 0x05;
    pub const AHORRO_NO: u8 = 0x85;
    /// Las de SATA; en la cuenta va cuál (`SATA_*`).
    pub const SATA_SI: u8 = 0x10;
    pub const SATA_NO: u8 = 0x90;
    pub const SATA_AHORRO_DEL_APARATO: u8 = 0x03;
    pub const SATA_DEVSLEEP: u8 = 0x09;
}

/// Lo que importa para ahorrar energía, descartar y reconocer un disco.
#[derive(Clone, Debug, Default)]
pub struct Detalle {
    /// World Wide Name; vacío si no tiene.
    pub wwn: Vec<u8>,
    pub removible: bool,
    /// WRITE DMA FUA EXT.
    pub fua: bool,
    pub smart: bool,
    pub smart_activo: bool,
    /// READ LOG EXT.
    pub registros: bool,
    /// Bloques de 512 bytes de rangos que admite un TRIM; 0 si no lo dice.
    pub bloques_trim: u16,
    /// El aparato acepta que el anfitrión baje el enlace (HIPM), y sabe bajarlo
    /// él (DIPM), activado o no.
    pub hipm: bool,
    pub dipm: bool,
    pub dipm_activo: bool,
    pub devsleep: bool,
    /// Ahorro avanzado (APM).
    pub apm: bool,
}

pub fn detalle(datos: &[u8]) -> Detalle {
    if datos.len() < LARGO_IDENTIFICAR {
        return Detalle::default();
    }
    let p = |n: usize| palabra(datos, n);
    let vale = |x: u16| x & 0xC000 == 0x4000;
    let (p76, p78, p79) = (p(76), p(78), p(79));
    let sata = p76 != 0 && p76 != 0xFFFF;
    let p83 = if vale(p(83)) { p(83) } else { 0 };
    let p84 = if vale(p(84)) { p(84) } else { 0 };
    let p87 = if vale(p(87)) { p(87) } else { 0 };
    let wwn = if p84 & 1 << 8 != 0 || p87 & 1 << 8 != 0 { (108..112).flat_map(|n| p(n).to_be_bytes()).collect() } else { Vec::new() };
    Detalle {
        wwn: if wwn.iter().all(|&b| b == 0) { Vec::new() } else { wwn },
        removible: p(0) & 1 << 7 != 0,
        fua: p84 & 1 << 6 != 0,
        smart: p(82) & 1 != 0 && p(82) != 0xFFFF,
        smart_activo: p(85) & 1 != 0 && p(85) != 0xFFFF,
        registros: p84 & 1 << 5 != 0,
        bloques_trim: if p(105) == 0xFFFF { 0 } else { p(105) },
        hipm: sata && p76 & 1 << 9 != 0,
        dipm: sata && p78 & 1 << 3 != 0,
        dipm_activo: sata && p79 & 1 << 3 != 0,
        devsleep: sata && p78 & 1 << 8 != 0,
        apm: p83 & 1 << 3 != 0,
    }
}

/// IDENTIFY PACKET DEVICE.
#[derive(Clone, Debug, Default)]
pub struct Atapi {
    pub modelo: String,
    pub serie: String,
    pub firmware: String,
    /// Tipo de aparato, como el de INQUIRY (5 = óptica).
    pub tipo: u8,
    pub removible: bool,
    /// Bytes que hay que mandar de CDB: 12 o 16.
    pub largo_cdb: usize,
    pub dma: bool,
    /// Necesita que se le diga la dirección del DMA en la orden (un puente de
    /// SATA a IDE).
    pub dmadir: bool,
    /// Avisa solo de un cambio de medio.
    pub avisa: bool,
}

pub fn interpretar_paquete(datos: &[u8]) -> Option<Atapi> {
    if datos.len() < LARGO_IDENTIFICAR || palabra(datos, 0) & 0xC000 != 0x8000 {
        return None;
    }
    let p = |n: usize| palabra(datos, n);
    let (p0, p62, p76) = (p(0), p(62), p(76));
    Some(Atapi {
        modelo: texto_ata(datos, 27, 47),
        serie: texto_ata(datos, 10, 20),
        firmware: texto_ata(datos, 23, 27),
        tipo: (p0 >> 8) as u8 & 0x1F,
        removible: p0 & 1 << 7 != 0,
        largo_cdb: if p0 & 3 == 1 { 16 } else { 12 },
        dma: p(49) & 1 << 8 != 0 || p62 & 1 << 15 != 0,
        dmadir: p62 & 1 << 15 != 0,
        avisa: p76 != 0 && p76 != 0xFFFF && p(78) & 1 << 5 != 0,
    })
}

/// Un FIS con los registros dados. `extendida`: de 48 bits.
pub fn fis_de(r: &RegistrosAta, extendida: bool) -> [u8; LARGO_FIS] {
    let mut f = [0u8; LARGO_FIS];
    let lba = r.lba.to_le_bytes();
    f[0] = 0x27;
    f[1] = 0x80;
    f[2] = r.orden;
    f[3] = r.caracteristicas as u8;
    f[4..7].copy_from_slice(&lba[..3]);
    f[7] = r.aparato;
    f[12] = r.cuenta as u8;
    if extendida {
        f[8..11].copy_from_slice(&lba[3..6]);
        f[11] = (r.caracteristicas >> 8) as u8;
        f[13] = (r.cuenta >> 8) as u8;
    }
    f[16..20].copy_from_slice(&r.auxiliar.to_le_bytes());
    f
}

/// Lee o escribe por DMA con dirección de 28 bits; hasta 256 sectores.
pub fn fis_registro28(orden: u8, lba: u32, sectores: u32) -> [u8; LARGO_FIS] {
    let aparato = 0x40 | (lba >> 24) as u8 & 0xF;
    let r = RegistrosAta { orden, lba: u64::from(lba & 0xFF_FFFF), cuenta: (sectores & 0xFF) as u16, aparato, ..RegistrosAta::default() };
    fis_de(&r, false)
}

/// SET FEATURES.
pub fn fis_caracteristica(cual: u8, cuenta: u8) -> [u8; LARGO_FIS] {
    let r = RegistrosAta { orden: orden::FIJAR_CARACTERISTICA, caracteristicas: u16::from(cual), cuenta: u16::from(cuenta), ..RegistrosAta::default() };
    fis_de(&r, false)
}

/// PACKET. `del_aparato` solo cuenta con `dmadir`.
pub fn fis_paquete(dma: bool, dmadir: bool, del_aparato: bool, limite_pio: u16) -> [u8; LARGO_FIS] {
    let caracteristicas = u16::from(dma) | u16::from(dma && dmadir && del_aparato) << 2;
    let r = RegistrosAta { orden: orden::PAQUETE, caracteristicas, lba: u64::from(if dma { 0 } else { limite_pio }) << 8, ..RegistrosAta::default() };
    fis_de(&r, false)
}

/// TRIM con `bloques` bloques de rangos (`lista_trim`).
pub fn fis_trim(bloques: u16) -> [u8; LARGO_FIS] {
    let r = RegistrosAta { orden: orden::CONJUNTO_DATOS, caracteristicas: 1, cuenta: bloques, aparato: 0x40, ..RegistrosAta::default() };
    fis_de(&r, true)
}

/// Rangos que entran en un bloque de 512 bytes, y sectores en un rango.
pub const RANGOS_POR_BLOQUE: usize = 64;
pub const SECTORES_POR_RANGO: u32 = 0xFFFF;

/// Los rangos de un TRIM, rellenos con ceros hasta un bloque entero. Cada uno
/// tiene como mucho `SECTORES_POR_RANGO`.
pub fn lista_trim(rangos: &[(u64, u32)]) -> Vec<u8> {
    let mut b = Vec::with_capacity(rangos.len().next_multiple_of(RANGOS_POR_BLOQUE) * 8);
    for &(lba, n) in rangos {
        b.extend_from_slice(&(lba & 0xFFFF_FFFF_FFFF | u64::from(n.min(SECTORES_POR_RANGO)) << 48).to_le_bytes());
    }
    b.resize(b.len().next_multiple_of(512), 0);
    b
}

/// Los registros que trae un FIS de registro del aparato (tipo 0x34).
pub fn registros_de(fis: &[u8; LARGO_FIS]) -> RegistrosAta {
    RegistrosAta {
        orden: fis[2],
        caracteristicas: u16::from(fis[3]),
        lba: u64::from_le_bytes([fis[4], fis[5], fis[6], fis[8], fis[9], fis[10], 0, 0]),
        aparato: fis[7],
        cuenta: u16::from_le_bytes([fis[12], fis[13]]),
        auxiliar: 0,
    }
}
