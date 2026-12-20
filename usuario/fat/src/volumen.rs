//! La geometría del volumen: lo que dice el sector de arranque (BPB) y lo que
//! se calcula de él. Todo se valida aquí, antes de leer nada más del volumen.

use crate::ErrorFat;

/// Variante de FAT del volumen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoFat {
    Fat12,
    Fat16,
    Fat32,
}

impl TipoFat {
    pub fn nombre(self) -> &'static str {
        match self {
            TipoFat::Fat12 => "FAT12",
            TipoFat::Fat16 => "FAT16",
            TipoFat::Fat32 => "FAT32",
        }
    }
}

/// Menos de esta cantidad de clústeres es FAT12.
pub const MAX_CLUSTERES_FAT12: u32 = 4085;
/// Menos de esta cantidad de clústeres es FAT16.
pub const MAX_CLUSTERES_FAT16: u32 = 65525;
/// El mayor número de clúster que puede tener un volumen FAT32 (los de
/// encima marcan clúster malo y fin de cadena).
const MAX_CLUSTER_FAT32: u32 = 0x0FFF_FFF6;

/// Geometría validada de un volumen.
#[derive(Clone, Debug)]
pub struct Geometria {
    pub tipo: TipoFat,
    /// Bytes por sector (igual al tamaño de bloque del aparato).
    pub bytes_sector: u32,
    pub sectores_cluster: u32,
    pub sectores_reservados: u32,
    pub cantidad_fats: u32,
    pub sectores_fat: u32,
    /// Entradas del directorio raíz fijo (FAT12/16); 0 en FAT32.
    pub entradas_raiz: u32,
    /// Primer sector del directorio raíz fijo (FAT12/16).
    pub inicio_raiz: u64,
    pub sectores_raiz: u32,
    /// Primer sector del área de datos (clúster 2).
    pub inicio_datos: u64,
    pub total_sectores: u64,
    /// Cantidad de clústeres de datos: los válidos van de 2 a `clusteres + 1`.
    pub clusteres: u32,
    /// Clúster del directorio raíz (FAT32).
    pub cluster_raiz: u32,
    /// Sector de FSInfo (FAT32), si el volumen lo tiene.
    pub sector_fsinfo: Option<u64>,
    /// `None`: las FAT se reflejan todas. `Some(n)`: solo se usa la FAT `n`
    /// (FAT32 con el reflejo apagado).
    pub fat_activa: Option<u32>,
    pub id_volumen: u32,
    /// Etiqueta que guarda el sector de arranque.
    pub etiqueta_bpb: [u8; 11],
}

fn u16_en(b: &[u8], i: usize) -> u32 {
    u16::from_le_bytes([b[i], b[i + 1]]) as u32
}

fn u32_en(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

impl Geometria {
    /// Lee y valida el sector de arranque. `sector` es el bloque 0 del
    /// aparato completo.
    pub fn leer(sector: &[u8], tamano_bloque: usize, bloques: u64) -> Result<Geometria, ErrorFat> {
        let f = ErrorFat::Formato;
        if sector.len() < 512 {
            return Err(f("el bloque del aparato mide menos de 512 bytes"));
        }
        if sector[0] != 0xEB && sector[0] != 0xE9 {
            return Err(f("el sector de arranque no empieza con un salto (0xEB o 0xE9)"));
        }
        if sector[510] != 0x55 || sector[511] != 0xAA {
            return Err(f("falta la firma 0x55 0xAA al final del sector de arranque"));
        }
        let bytes_sector = u16_en(sector, 11);
        if !(512..=4096).contains(&bytes_sector) || !bytes_sector.is_power_of_two() {
            return Err(f("bytes por sector fuera de 512, 1024, 2048 o 4096"));
        }
        if bytes_sector as usize != tamano_bloque {
            return Err(f("los bytes por sector del volumen no son el tamaño de bloque del aparato"));
        }
        let sectores_cluster = sector[13] as u32;
        if sectores_cluster == 0 || !sectores_cluster.is_power_of_two() {
            return Err(f("sectores por clúster no es una potencia de dos entre 1 y 128"));
        }
        let sectores_reservados = u16_en(sector, 14);
        if sectores_reservados == 0 {
            return Err(f("cero sectores reservados"));
        }
        let cantidad_fats = sector[16] as u32;
        if cantidad_fats == 0 {
            return Err(f("cero copias de la FAT"));
        }
        let entradas_raiz = u16_en(sector, 17);
        let total16 = u16_en(sector, 19);
        let fat16 = u16_en(sector, 22);
        let total32 = u32_en(sector, 32);
        let total_sectores = if total16 != 0 { total16 as u64 } else { total32 as u64 };
        if total_sectores == 0 {
            return Err(f("el volumen dice tener cero sectores"));
        }
        if total_sectores > bloques {
            return Err(f("el volumen dice tener más sectores que bloques el aparato"));
        }
        // La forma del sector de arranque dice si es FAT32: sin tamaño de FAT
        // de 16 bits y sin directorio raíz fijo.
        let forma_fat32 = fat16 == 0;
        let sectores_fat = if forma_fat32 { u32_en(sector, 36) } else { fat16 };
        if sectores_fat == 0 {
            return Err(f("la FAT mide cero sectores"));
        }
        if forma_fat32 && entradas_raiz != 0 {
            return Err(f("sector de arranque de FAT32 con directorio raíz fijo"));
        }
        if !forma_fat32 && entradas_raiz == 0 {
            return Err(f("FAT12/16 sin entradas en el directorio raíz"));
        }
        let sectores_raiz = (entradas_raiz * 32).div_ceil(bytes_sector);
        let inicio_raiz = sectores_reservados as u64 + cantidad_fats as u64 * sectores_fat as u64;
        let inicio_datos = inicio_raiz + sectores_raiz as u64;
        if inicio_datos >= total_sectores {
            return Err(f("las zonas reservada, de FAT y raíz no dejan área de datos"));
        }
        let clusteres_64 = (total_sectores - inicio_datos) / sectores_cluster as u64;
        let tipo = if forma_fat32 {
            TipoFat::Fat32
        } else if clusteres_64 < MAX_CLUSTERES_FAT12 as u64 {
            TipoFat::Fat12
        } else {
            TipoFat::Fat16
        };
        let maximo = match tipo {
            TipoFat::Fat12 => (MAX_CLUSTERES_FAT12 - 1) as u64,
            TipoFat::Fat16 => (MAX_CLUSTERES_FAT16 - 1) as u64,
            TipoFat::Fat32 => (MAX_CLUSTER_FAT32 - 1) as u64,
        };
        if clusteres_64 == 0 {
            return Err(f("el área de datos no tiene ningún clúster"));
        }
        if clusteres_64 > maximo {
            return Err(f("más clústeres de los que admite la variante de FAT del sector de arranque"));
        }
        let clusteres = clusteres_64 as u32;
        // La FAT debe tener entrada para cada clúster más las dos reservadas.
        let bytes_necesarios: u64 = match tipo {
            TipoFat::Fat12 => ((clusteres as u64 + 2) * 3).div_ceil(2),
            TipoFat::Fat16 => (clusteres as u64 + 2) * 2,
            TipoFat::Fat32 => (clusteres as u64 + 2) * 4,
        };
        if bytes_necesarios > sectores_fat as u64 * bytes_sector as u64 {
            return Err(f("la FAT es más chica que la cantidad de clústeres"));
        }
        let mut etiqueta_bpb = [b' '; 11];
        let (cluster_raiz, sector_fsinfo, fat_activa, id_volumen) = if tipo == TipoFat::Fat32 {
            if u16_en(sector, 42) != 0 {
                return Err(f("versión de FAT32 distinta de 0.0"));
            }
            let raiz = u32_en(sector, 44);
            if raiz < 2 || raiz > clusteres + 1 {
                return Err(f("el clúster del directorio raíz está fuera del área de datos"));
            }
            let banderas = u16_en(sector, 40);
            let activa = if banderas & 0x80 != 0 {
                let n = banderas & 0x0F;
                if n >= cantidad_fats {
                    return Err(f("la FAT activa no existe"));
                }
                Some(n)
            } else {
                None
            };
            let fsinfo = u16_en(sector, 48);
            let fsinfo = if fsinfo == 0 || fsinfo == 0xFFFF || fsinfo >= sectores_reservados {
                None
            } else {
                Some(fsinfo as u64)
            };
            let firma = sector[66];
            let id = if firma == 0x29 || firma == 0x28 { u32_en(sector, 67) } else { 0 };
            if firma == 0x29 {
                etiqueta_bpb.copy_from_slice(&sector[71..82]);
            }
            (raiz, fsinfo, activa, id)
        } else {
            let firma = sector[38];
            let id = if firma == 0x29 || firma == 0x28 { u32_en(sector, 39) } else { 0 };
            if firma == 0x29 {
                etiqueta_bpb.copy_from_slice(&sector[43..54]);
            }
            (0, None, None, id)
        };
        Ok(Geometria {
            tipo,
            bytes_sector,
            sectores_cluster,
            sectores_reservados,
            cantidad_fats,
            sectores_fat,
            entradas_raiz,
            inicio_raiz,
            sectores_raiz,
            inicio_datos,
            total_sectores,
            clusteres,
            cluster_raiz,
            sector_fsinfo,
            fat_activa,
            id_volumen,
            etiqueta_bpb,
        })
    }

    /// Bytes de un clúster.
    pub fn bytes_cluster(&self) -> u32 {
        self.bytes_sector * self.sectores_cluster
    }

    /// El mayor número de clúster válido.
    pub fn ultimo_cluster(&self) -> u32 {
        self.clusteres + 1
    }

    /// Si `c` es un clúster de datos.
    pub fn es_cluster(&self, c: u32) -> bool {
        c >= 2 && c <= self.ultimo_cluster()
    }

    /// Primer sector del clúster `c` (que debe ser válido).
    pub fn sector_de(&self, c: u32) -> u64 {
        self.inicio_datos + (c as u64 - 2) * self.sectores_cluster as u64
    }

    /// Valor que marca el fin de una cadena.
    pub fn fin_de_cadena(&self) -> u32 {
        match self.tipo {
            TipoFat::Fat12 => 0xFFF,
            TipoFat::Fat16 => 0xFFFF,
            TipoFat::Fat32 => 0x0FFF_FFFF,
        }
    }

    /// Si un valor leído de la FAT marca fin de cadena.
    pub fn es_fin(&self, v: u32) -> bool {
        match self.tipo {
            TipoFat::Fat12 => v >= 0xFF8,
            TipoFat::Fat16 => v >= 0xFFF8,
            TipoFat::Fat32 => v >= 0x0FFF_FFF8,
        }
    }
}
