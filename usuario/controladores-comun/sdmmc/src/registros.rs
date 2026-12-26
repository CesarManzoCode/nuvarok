//! Los registros de una tarjeta: CID, CSD, SCR, estado SD y EXT_CSD. Todo sale
//! de la tarjeta, así que nada se da por cierto sin revisar.

use alloc::string::String;

/// Campo de un registro de 128 bits como lo entrega el bus (`r[0]` son los bits
/// 127:96).
pub fn campo(r: &[u32; 4], inicio: u32, largo: u32) -> u32 {
    let v = (u128::from(r[0]) << 96) | (u128::from(r[1]) << 64) | (u128::from(r[2]) << 32) | u128::from(r[3]);
    let mascara = if largo >= 32 { u128::from(u32::MAX) } else { (1u128 << largo) - 1 };
    u32::try_from(v.checked_shr(inicio).unwrap_or(0) & mascara).unwrap_or(0)
}

/// Campo de un registro que llega como bytes, el más significativo primero.
pub fn campo_bytes(b: &[u8], inicio: u32, largo: u32) -> u32 {
    let total = u32::try_from(b.len()).unwrap_or(0).saturating_mul(8);
    let mut v = 0u32;
    for i in (0..largo.min(32)).rev() {
        let bit = inicio.saturating_add(i);
        v <<= 1;
        if bit < total {
            let byte = b.len().saturating_sub(1 + (bit / 8) as usize);
            v |= u32::from(b.get(byte).copied().unwrap_or(0) >> (bit % 8) & 1);
        }
    }
    v
}

/// Texto ASCII de un registro: lo que no sea imprimible queda como `?`.
fn texto(bytes: impl Iterator<Item = u8>) -> String {
    let s: String = bytes.map(|b| if (0x20..0x7F).contains(&b) { b as char } else { '?' }).collect();
    String::from(s.trim())
}

/// Identificación de la tarjeta.
#[derive(Clone, Debug, Default)]
pub struct Cid {
    pub fabricante: u8,
    pub oem: u16,
    pub producto: String,
    pub revision: u8,
    pub serie: u32,
    pub mes: u8,
    pub anio: u16,
}

impl Cid {
    pub fn sd(r: &[u32; 4]) -> Cid {
        Cid {
            fabricante: campo(r, 120, 8) as u8,
            oem: campo(r, 104, 16) as u16,
            producto: texto((0..5).map(|i| campo(r, 96 - 8 * i, 8) as u8)),
            revision: campo(r, 56, 8) as u8,
            serie: campo(r, 24, 32),
            mes: campo(r, 8, 4) as u8,
            anio: 2000 + campo(r, 12, 8) as u16,
        }
    }

    /// El de eMMC 4.x y 5.x. La fecha cuenta desde 2013 en las de EXT_CSD
    /// revisión 5 o más.
    pub fn mmc(r: &[u32; 4], revision_ext: u8) -> Cid {
        let mut anio = 1997 + campo(r, 8, 4) as u16;
        if revision_ext > 4 && anio < 2010 {
            anio += 16;
        }
        Cid {
            fabricante: campo(r, 120, 8) as u8,
            oem: campo(r, 104, 16) as u16,
            producto: texto((0..6).map(|i| campo(r, 96 - 8 * i, 8) as u8)),
            revision: campo(r, 48, 8) as u8,
            serie: campo(r, 16, 32),
            mes: campo(r, 12, 4) as u8,
            anio,
        }
    }
}

/// El CSD de una tarjeta SD.
#[derive(Clone, Copy, Debug, Default)]
pub struct CsdSd {
    pub estructura: u32,
    /// Clases de órdenes (CCC).
    pub clases: u32,
    /// Capacidad en sectores de 512 bytes.
    pub sectores: u64,
    /// Sectores que se borran a la vez.
    pub borrado: u32,
    pub solo_lectura: bool,
    /// Capacidad por encima de 2 TB: SDUC.
    pub sduc: bool,
}

/// Clase 10: CMD6.
pub const CCC_CONMUTAR: u32 = 1 << 10;
/// Clase 11: registros de extensión (CMD48 y CMD49).
pub const CCC_EXTENSION: u32 = 1 << 11;

impl CsdSd {
    pub fn de(r: &[u32; 4]) -> Option<CsdSd> {
        let estructura = campo(r, 126, 2);
        let clases = campo(r, 84, 12);
        let (sectores, borrado, sduc) = match estructura {
            0 => {
                let c_size = u64::from(campo(r, 62, 12));
                let mult = campo(r, 47, 3);
                let bloque = campo(r, 80, 4);
                if !(9..=11).contains(&bloque) {
                    return None;
                }
                let bloques = (c_size + 1) << (mult + 2);
                let borrado = if campo(r, 46, 1) != 0 { 1 } else { (campo(r, 39, 7) + 1) << (campo(r, 22, 4).max(9) - 9) };
                (bloques << (bloque - 9), borrado, false)
            }
            1 => {
                let c_size = u64::from(campo(r, 48, 22));
                ((c_size + 1) << 10, 1, false)
            }
            2 => {
                let c_size = u64::from(campo(r, 48, 28));
                ((c_size + 1) << 10, 1, c_size >= 0x40_0000)
            }
            _ => return None,
        };
        Some(CsdSd { estructura, clases, sectores, borrado, solo_lectura: campo(r, 12, 2) != 0, sduc })
    }
}

/// El CSD de una eMMC: lo que EXT_CSD no dice.
#[derive(Clone, Copy, Debug, Default)]
pub struct CsdMmc {
    pub version: u32,
    pub clases: u32,
    /// Sectores de 512 bytes, para las de 2 GB o menos.
    pub sectores: u64,
    pub solo_lectura: bool,
    /// Sectores de un grupo de borrado según el CSD.
    pub borrado: u32,
}

impl CsdMmc {
    pub fn de(r: &[u32; 4]) -> CsdMmc {
        let bloque = campo(r, 80, 4).clamp(9, 12);
        let bloques = (u64::from(campo(r, 62, 12)) + 1) << (campo(r, 47, 3) + 2);
        let escritura = campo(r, 22, 4).clamp(9, 14);
        CsdMmc {
            version: campo(r, 122, 4),
            clases: campo(r, 84, 12),
            sectores: bloques << (bloque - 9),
            solo_lectura: campo(r, 12, 2) != 0,
            borrado: ((campo(r, 42, 5) + 1) * (campo(r, 37, 5) + 1)) << (escritura - 9),
        }
    }
}

/// SCR de SD (64 bits).
#[derive(Clone, Copy, Debug, Default)]
pub struct Scr {
    /// SD_SPEC: 0 es 1.0, 1 es 1.10, 2 es 2.00 o más.
    pub version: u32,
    pub spec3: bool,
    pub spec4: bool,
    pub specx: u32,
    pub anchos: u32,
    /// Bit de datos tras borrar.
    pub borrado_en_unos: bool,
    /// Bit 0 CMD20, 1 CMD23, 2 CMD48/49, 3 CMD58/59.
    pub ordenes: u32,
}

impl Scr {
    pub const CMD23: u32 = 1 << 1;
    pub const CMD48: u32 = 1 << 2;

    pub fn de(b: &[u8; 8]) -> Option<Scr> {
        if campo_bytes(b, 60, 4) != 0 {
            return None;
        }
        let version = campo_bytes(b, 56, 4);
        let spec3 = version == 2 && campo_bytes(b, 47, 1) != 0;
        let spec4 = spec3 && campo_bytes(b, 42, 1) != 0;
        Some(Scr {
            version,
            spec3,
            spec4,
            specx: if spec3 { campo_bytes(b, 38, 4) } else { 0 },
            anchos: campo_bytes(b, 48, 4),
            borrado_en_unos: campo_bytes(b, 55, 1) != 0,
            ordenes: if spec4 { campo_bytes(b, 32, 4) } else if spec3 { campo_bytes(b, 32, 2) } else { 0 },
        })
    }

    pub fn version_texto(&self) -> &'static str {
        match (self.version, self.spec3, self.spec4, self.specx) {
            (0, ..) => "1.0",
            (1, ..) => "1.10",
            (_, false, ..) => "2.0",
            (_, true, _, 1) => "5.0",
            (_, true, _, 2) => "6.0",
            (_, true, _, 3) => "7.0",
            (_, true, _, 4) => "8.0",
            (_, true, _, 5) => "9.0",
            (_, true, true, _) => "4.0",
            _ => "3.0",
        }
    }
}

/// Estado SD (ACMD13, 512 bits).
#[derive(Clone, Copy, Debug, Default)]
pub struct EstadoSd {
    pub clase_velocidad: u32,
    pub clase_uhs: u32,
    /// Sectores de una unidad de asignación; 0 si no la dice.
    pub au: u32,
    /// Unidades que se borran en `plazo_borrado` segundos.
    pub au_borrado: u32,
    pub plazo_borrado: u32,
    pub desfase_borrado: u32,
    pub descarta: bool,
}

impl EstadoSd {
    pub fn de(b: &[u8; 64]) -> EstadoSd {
        // AU_SIZE: 1 a 10 doblan desde 16 KiB; de ahí en adelante, tabla.
        const GRANDES: [u32; 5] = [24_576, 32_768, 49_152, 65_536, 131_072];
        let codigo = campo_bytes(b, 428, 4);
        let au = match codigo {
            0 => 0,
            1..=10 => 32 << (codigo - 1),
            _ => GRANDES.get((codigo - 11) as usize).copied().unwrap_or(0),
        };
        EstadoSd {
            clase_velocidad: match campo_bytes(b, 440, 8) {
                c @ 0..=3 => c * 2,
                4 => 10,
                _ => 0,
            },
            clase_uhs: campo_bytes(b, 396, 4),
            au,
            au_borrado: campo_bytes(b, 408, 16),
            plazo_borrado: campo_bytes(b, 402, 6),
            desfase_borrado: campo_bytes(b, 400, 2),
            descarta: campo_bytes(b, 313, 1) != 0,
        }
    }
}

/// Índices de EXT_CSD.
pub mod ext {
    pub const CMDQ_MODE_EN: usize = 15;
    pub const FLUSH_CACHE: usize = 32;
    pub const CACHE_CTRL: usize = 33;
    pub const POWER_OFF_NOTIFICATION: usize = 34;
    pub const EXP_EVENTS_STATUS: usize = 54;
    pub const DATA_SECTOR_SIZE: usize = 61;
    pub const GP_SIZE_MULT: usize = 143;
    pub const PARTITIONING_SUPPORT: usize = 160;
    pub const HPI_MGMT: usize = 161;
    pub const RST_N_FUNCTION: usize = 162;
    pub const BKOPS_EN: usize = 163;
    pub const BKOPS_START: usize = 164;
    pub const SANITIZE_START: usize = 165;
    pub const WR_REL_PARAM: usize = 166;
    pub const RPMB_SIZE_MULT: usize = 168;
    pub const BOOT_WP: usize = 173;
    pub const BOOT_WP_STATUS: usize = 174;
    pub const ERASE_GROUP_DEF: usize = 175;
    pub const PARTITION_CONFIG: usize = 179;
    pub const ERASED_MEM_CONT: usize = 181;
    pub const BUS_WIDTH: usize = 183;
    pub const STROBE_SUPPORT: usize = 184;
    pub const HS_TIMING: usize = 185;
    pub const POWER_CLASS: usize = 187;
    pub const REV: usize = 192;
    pub const CARD_TYPE: usize = 196;
    pub const DRIVER_STRENGTH: usize = 197;
    pub const PARTITION_SWITCH_TIME: usize = 199;
    pub const SEC_CNT: usize = 212;
    pub const S_A_TIMEOUT: usize = 217;
    pub const HC_WP_GRP_SIZE: usize = 221;
    pub const REL_WR_SEC_C: usize = 222;
    pub const ERASE_TIMEOUT_MULT: usize = 223;
    pub const HC_ERASE_GRP_SIZE: usize = 224;
    pub const BOOT_SIZE_MULT: usize = 226;
    pub const SEC_FEATURE_SUPPORT: usize = 231;
    pub const TRIM_MULT: usize = 232;
    pub const BKOPS_STATUS: usize = 246;
    pub const POWER_OFF_LONG_TIME: usize = 247;
    pub const GENERIC_CMD6_TIME: usize = 248;
    pub const CACHE_SIZE: usize = 249;
    pub const FIRMWARE_VERSION: usize = 254;
    pub const PRE_EOL_INFO: usize = 267;
    pub const DEVICE_LIFE_TIME_A: usize = 268;
    pub const DEVICE_LIFE_TIME_B: usize = 269;
    pub const CMDQ_DEPTH: usize = 307;
    pub const CMDQ_SUPPORT: usize = 308;
    pub const BKOPS_SUPPORT: usize = 502;
}

/// Bits de CARD_TYPE.
pub mod tipo_mmc {
    pub const HS26: u8 = 1 << 0;
    pub const HS52: u8 = 1 << 1;
    pub const DDR52_18: u8 = 1 << 2;
    pub const DDR52_12: u8 = 1 << 3;
    pub const HS200_18: u8 = 1 << 4;
    pub const HS200_12: u8 = 1 << 5;
    pub const HS400_18: u8 = 1 << 6;
    pub const HS400_12: u8 = 1 << 7;
}

/// Entero de varios bytes de EXT_CSD, el menos significativo primero.
pub fn entero(ext_csd: &[u8; 512], indice: usize, bytes: usize) -> u64 {
    (0..bytes.min(8)).rev().fold(0, |v, i| (v << 8) | u64::from(ext_csd.get(indice + i).copied().unwrap_or(0)))
}
