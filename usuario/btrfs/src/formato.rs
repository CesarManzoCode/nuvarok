//! Lo que está escrito en el disco: constantes del formato, claves, lectura
//! y escritura en little endian, y las estructuras de tamaño fijo
//! (superbloque, cabecera de bloque de árbol, nodo, extensiones, raíces,
//! chunks…). Todo según el formato publicado de Btrfs (ver I-034); nada se
//! copia de ninguna implementación.

use alloc::vec::Vec;

// ---------------------------------------------------------------------------
// Little endian
// ---------------------------------------------------------------------------

pub fn u16_en(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

pub fn u32_en(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

pub fn u64_en(b: &[u8], o: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[o..o + 8]);
    u64::from_le_bytes(a)
}

pub fn poner_u16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}

pub fn poner_u32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

pub fn poner_u64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}

pub fn uuid_en(b: &[u8], o: usize) -> [u8; 16] {
    let mut u = [0u8; 16];
    u.copy_from_slice(&b[o..o + 16]);
    u
}

// ---------------------------------------------------------------------------
// Constantes generales
// ---------------------------------------------------------------------------

/// Firma del superbloque: «_BHRfS_M».
pub const FIRMA: u64 = 0x4D5F_5366_5248_425F;
/// Posición del superbloque principal.
pub const SUPER_PRINCIPAL: u64 = 0x1_0000;
/// Posiciones de las copias del superbloque (principal, 64 MiB y 256 GiB).
pub const SUPER_COPIAS: [u64; 3] = [0x1_0000, 0x400_0000, 0x40_0000_0000];
/// Bytes del superbloque.
pub const TAMANO_SUPER: usize = 4096;
/// Bytes de la cabecera de un bloque de árbol.
pub const CABECERA: usize = 101;
/// Bytes de un ítem de hoja (clave, desplazamiento y tamaño).
pub const ITEM: usize = 25;
/// Bytes de un puntero de nodo (clave, bloque y generación).
pub const PUNTERO: usize = 33;
/// Bytes de una clave en disco.
pub const CLAVE: usize = 17;
/// Niveles máximos de un árbol.
pub const NIVELES_MAXIMOS: u8 = 8;
/// Largo de una franja de chunk.
pub const LARGO_FRANJA: u64 = 64 * 1024;
/// Largo máximo de un nombre en Btrfs.
pub const NOMBRE_MAXIMO: usize = 255;
/// Máximo de enlaces duros de un nodo.
pub const ENLACES_MAXIMOS: u32 = 65535;
/// Lo más que mide una extensión de datos sin comprimir.
pub const EXTENSION_MAXIMA: u64 = 128 * 1024 * 1024;
/// Lo más que mide una extensión comprimida, descomprimida.
pub const EXTENSION_COMPRIMIDA_MAXIMA: u64 = 128 * 1024;
/// Revisión de referencias inversas mixtas (bits 56..63 de las banderas de
/// la cabecera).
pub const REVISION_MIXTA: u64 = 1;
/// Bandera de bloque escrito en la cabecera.
pub const CABECERA_ESCRITO: u64 = 1 << 0;
/// Bandera de bloque de reubicación en la cabecera.
pub const CABECERA_REUBICACION: u64 = 1 << 1;
/// Bytes del arreglo de chunks del sistema en el superbloque.
pub const ARREGLO_SISTEMA: usize = 2048;

// ---------------------------------------------------------------------------
// Tipos de clave
// ---------------------------------------------------------------------------

pub mod tipo {
    pub const INODO: u8 = 1;
    pub const REF_INODO: u8 = 12;
    pub const REF_INODO_EXT: u8 = 13;
    pub const ATRIBUTO_EXT: u8 = 24;
    pub const VERITY_DESC: u8 = 36;
    pub const VERITY_MERKLE: u8 = 37;
    pub const HUERFANO: u8 = 48;
    pub const DIR_LOG: u8 = 60;
    pub const DIR_LOG_INDICE: u8 = 72;
    pub const DIR: u8 = 84;
    pub const DIR_INDICE: u8 = 96;
    pub const DATOS: u8 = 108;
    pub const SUMA: u8 = 128;
    pub const RAIZ: u8 = 132;
    pub const RAIZ_REF_INVERSA: u8 = 144;
    pub const RAIZ_REF: u8 = 156;
    pub const EXTENSION: u8 = 168;
    pub const METADATOS: u8 = 169;
    pub const REF_DUENO: u8 = 172;
    pub const REF_ARBOL: u8 = 176;
    pub const REF_DATOS: u8 = 178;
    pub const REF_ARBOL_COMPARTIDA: u8 = 182;
    pub const REF_DATOS_COMPARTIDA: u8 = 184;
    pub const GRUPO: u8 = 192;
    pub const LIBRE_INFO: u8 = 198;
    pub const LIBRE_EXTENSION: u8 = 199;
    pub const LIBRE_MAPA: u8 = 200;
    pub const EXTENSION_APARATO: u8 = 204;
    pub const APARATO: u8 = 216;
    pub const CHUNK: u8 = 228;
    pub const FRANJA_RAID: u8 = 230;
    pub const CUOTA_ESTADO: u8 = 240;
    pub const CUOTA_INFO: u8 = 242;
    pub const CUOTA_LIMITE: u8 = 244;
    pub const CUOTA_RELACION: u8 = 246;
    /// Estadísticas persistentes de un aparato (árbol de aparatos, objeto 0).
    pub const ESTADO_APARATO: u8 = 249;
    pub const UUID_SUBVOL: u8 = 251;
    pub const UUID_RECIBIDO: u8 = 252;
}

// ---------------------------------------------------------------------------
// Objetos conocidos
// ---------------------------------------------------------------------------

pub mod objeto {
    pub const ARBOL_RAIZ: u64 = 1;
    pub const ARBOL_EXTENSIONES: u64 = 2;
    pub const ARBOL_CHUNKS: u64 = 3;
    pub const ARBOL_APARATOS: u64 = 4;
    pub const ARBOL_FS: u64 = 5;
    pub const DIR_ARBOL_RAIZ: u64 = 6;
    pub const ARBOL_SUMAS: u64 = 7;
    pub const ARBOL_CUOTAS: u64 = 8;
    pub const ARBOL_UUID: u64 = 9;
    pub const ARBOL_LIBRE: u64 = 10;
    pub const ARBOL_GRUPOS: u64 = 11;
    pub const ARBOL_FRANJAS_RAID: u64 = 12;
    pub const APARATOS: u64 = 1;
    pub const PRIMER_CHUNK: u64 = 256;
    pub const DIR_SUBVOL_VACIO: u64 = 2;
    pub const PRIMERO_LIBRE: u64 = 256;
    pub const ULTIMO_LIBRE: u64 = (-256i64) as u64;
    pub const HUERFANO: u64 = (-5i64) as u64;
    pub const ARBOL_LOG: u64 = (-6i64) as u64;
    pub const REUBICACION: u64 = (-8i64) as u64;
    pub const REUBICACION_DATOS: u64 = (-9i64) as u64;
    pub const SUMAS: u64 = (-10i64) as u64;
    pub const ESPACIO_LIBRE: u64 = (-11i64) as u64;
}

// ---------------------------------------------------------------------------
// Banderas
// ---------------------------------------------------------------------------

/// Banderas incompatibles del superbloque.
pub mod incompatible {
    pub const REFS_MIXTAS: u64 = 1 << 0;
    pub const SUBVOL_PREDETERMINADO: u64 = 1 << 1;
    pub const GRUPOS_MIXTOS: u64 = 1 << 2;
    pub const LZO: u64 = 1 << 3;
    pub const ZSTD: u64 = 1 << 4;
    pub const METADATOS_GRANDES: u64 = 1 << 5;
    pub const REF_INODO_EXT: u64 = 1 << 6;
    pub const RAID56: u64 = 1 << 7;
    pub const METADATOS_FLACOS: u64 = 1 << 8;
    pub const SIN_HUECOS: u64 = 1 << 9;
    pub const UUID_METADATOS: u64 = 1 << 10;
    pub const RAID1C34: u64 = 1 << 11;
    pub const ZONAS: u64 = 1 << 12;
    pub const ARBOL_EXTENSIONES_V2: u64 = 1 << 13;
    pub const ARBOL_FRANJAS_RAID: u64 = 1 << 14;
    pub const CUOTAS_SIMPLES: u64 = 1 << 16;
    /// Las que esta pieza sabe leer.
    pub const CONOCIDAS_LECTURA: u64 = REFS_MIXTAS
        | SUBVOL_PREDETERMINADO
        | GRUPOS_MIXTOS
        | LZO
        | ZSTD
        | METADATOS_GRANDES
        | REF_INODO_EXT
        | RAID56
        | METADATOS_FLACOS
        | SIN_HUECOS
        | UUID_METADATOS
        | RAID1C34
        | ZONAS
        | CUOTAS_SIMPLES;
    /// Las que esta pieza sabe escribir sin dañar el volumen.
    pub const CONOCIDAS_ESCRITURA: u64 = CUOTAS_SIMPLES
        | RAID56
        | REFS_MIXTAS
        | SUBVOL_PREDETERMINADO
        | GRUPOS_MIXTOS
        | LZO
        | ZSTD
        | METADATOS_GRANDES
        | REF_INODO_EXT
        | METADATOS_FLACOS
        | SIN_HUECOS
        | UUID_METADATOS
        | RAID1C34;
}

/// Banderas compatibles de solo lectura del superbloque.
pub mod solo_lectura {
    pub const ARBOL_LIBRE: u64 = 1 << 0;
    pub const ARBOL_LIBRE_VALIDO: u64 = 1 << 1;
    pub const VERITY: u64 = 1 << 2;
    pub const ARBOL_GRUPOS: u64 = 1 << 3;
    pub const CONOCIDAS: u64 = ARBOL_LIBRE | ARBOL_LIBRE_VALIDO | VERITY | ARBOL_GRUPOS;
}

/// Banderas de grupos de bloques y chunks.
pub mod grupo {
    pub const DATOS: u64 = 1 << 0;
    pub const SISTEMA: u64 = 1 << 1;
    pub const METADATOS: u64 = 1 << 2;
    pub const RAID0: u64 = 1 << 3;
    pub const RAID1: u64 = 1 << 4;
    pub const DUP: u64 = 1 << 5;
    pub const RAID10: u64 = 1 << 6;
    pub const RAID5: u64 = 1 << 7;
    pub const RAID6: u64 = 1 << 8;
    pub const RAID1C3: u64 = 1 << 9;
    pub const RAID1C4: u64 = 1 << 10;
    pub const TIPOS: u64 = DATOS | SISTEMA | METADATOS;
    pub const PERFILES: u64 = RAID0 | RAID1 | DUP | RAID10 | RAID5 | RAID6 | RAID1C3 | RAID1C4;
}

/// Banderas de una extensión en el árbol de extensiones.
pub mod extension {
    pub const DATOS: u64 = 1 << 0;
    pub const ARBOL: u64 = 1 << 1;
    pub const REF_COMPLETA: u64 = 1 << 8;
}

/// Banderas de un nodo (inodo).
pub mod bandera_nodo {
    pub const SIN_SUMA: u64 = 1 << 0;
    pub const SIN_COW: u64 = 1 << 1;
    pub const SOLO_LECTURA: u64 = 1 << 2;
    pub const SIN_COMPRIMIR: u64 = 1 << 3;
    pub const PREASIGNADO: u64 = 1 << 4;
    pub const INMUTABLE: u64 = 1 << 6;
    pub const SOLO_AGREGAR: u64 = 1 << 7;
    pub const SIN_ACCESO: u64 = 1 << 9;
    pub const COMPRIMIR: u64 = 1 << 11;
    /// Bit de solo lectura «verity» (en la mitad alta).
    pub const VERITY: u64 = 1 << 32;
}

/// Banderas de un ítem raíz.
pub mod bandera_raiz {
    pub const SOLO_LECTURA: u64 = 1 << 0;
    pub const MUERTA: u64 = 1 << 48;
}

/// Tipos de entrada de directorio.
pub mod tipo_entrada {
    pub const DESCONOCIDO: u8 = 0;
    pub const ARCHIVO: u8 = 1;
    pub const DIRECTORIO: u8 = 2;
    pub const CARACTERES: u8 = 3;
    pub const BLOQUES: u8 = 4;
    pub const TUBERIA: u8 = 5;
    pub const ENCHUFE: u8 = 6;
    pub const SIMBOLICO: u8 = 7;
    pub const ATRIBUTO: u8 = 8;
}

/// Tipos de extensión de archivo.
pub mod tipo_extension {
    pub const EN_LINEA: u8 = 0;
    pub const NORMAL: u8 = 1;
    pub const PREASIGNADA: u8 = 2;
}

/// Compresión de una extensión.
pub mod compresion {
    pub const NINGUNA: u8 = 0;
    pub const ZLIB: u8 = 1;
    pub const LZO: u8 = 2;
    pub const ZSTD: u8 = 3;
}

/// Bits de tipo del modo de un nodo.
pub mod modo {
    pub const TIPO: u32 = 0o170000;
    pub const ENCHUFE: u32 = 0o140000;
    pub const SIMBOLICO: u32 = 0o120000;
    pub const ARCHIVO: u32 = 0o100000;
    pub const BLOQUES: u32 = 0o060000;
    pub const DIRECTORIO: u32 = 0o040000;
    pub const CARACTERES: u32 = 0o020000;
    pub const TUBERIA: u32 = 0o010000;
}

/// Estado de las cuotas.
pub mod cuota {
    pub const INCONSISTENTE: u64 = 1 << 2;
}

// ---------------------------------------------------------------------------
// Clave
// ---------------------------------------------------------------------------

/// Una clave de los árboles: objeto, tipo y desplazamiento, ordenada en ese
/// orden (el orden del disco).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Clave {
    pub objeto: u64,
    pub tipo: u8,
    pub desp: u64,
}

impl Clave {
    pub const MINIMA: Clave = Clave { objeto: 0, tipo: 0, desp: 0 };
    pub const MAXIMA: Clave = Clave { objeto: u64::MAX, tipo: u8::MAX, desp: u64::MAX };

    pub const fn nueva(objeto: u64, tipo: u8, desp: u64) -> Clave {
        Clave { objeto, tipo, desp }
    }

    pub fn leer(b: &[u8], o: usize) -> Clave {
        Clave { objeto: u64_en(b, o), tipo: b[o + 8], desp: u64_en(b, o + 9) }
    }

    pub fn escribir(&self, b: &mut [u8], o: usize) {
        poner_u64(b, o, self.objeto);
        b[o + 8] = self.tipo;
        poner_u64(b, o + 9, self.desp);
    }

    /// La clave inmediatamente siguiente.
    pub fn siguiente(&self) -> Clave {
        if self.desp < u64::MAX {
            Clave { desp: self.desp + 1, ..*self }
        } else if self.tipo < u8::MAX {
            Clave { objeto: self.objeto, tipo: self.tipo + 1, desp: 0 }
        } else if self.objeto < u64::MAX {
            Clave { objeto: self.objeto + 1, tipo: 0, desp: 0 }
        } else {
            *self
        }
    }
}

// ---------------------------------------------------------------------------
// Superbloque
// ---------------------------------------------------------------------------

/// Desplazamientos de los campos del superbloque.
pub mod sb {
    pub const SUMA: usize = 0x00;
    pub const FSID: usize = 0x20;
    pub const BYTENR: usize = 0x30;
    pub const BANDERAS: usize = 0x38;
    pub const FIRMA: usize = 0x40;
    pub const GENERACION: usize = 0x48;
    pub const RAIZ: usize = 0x50;
    pub const RAIZ_CHUNKS: usize = 0x58;
    pub const RAIZ_LOG: usize = 0x60;
    pub const TOTAL: usize = 0x70;
    pub const USADOS: usize = 0x78;
    pub const DIR_RAIZ: usize = 0x80;
    pub const APARATOS: usize = 0x88;
    pub const SECTOR: usize = 0x90;
    pub const NODO: usize = 0x94;
    pub const FRANJA: usize = 0x9c;
    pub const LARGO_ARREGLO: usize = 0xa0;
    pub const GEN_CHUNKS: usize = 0xa4;
    pub const COMPAT: usize = 0xac;
    pub const COMPAT_RO: usize = 0xb4;
    pub const INCOMPAT: usize = 0xbc;
    pub const TIPO_SUMA: usize = 0xc4;
    pub const NIVEL_RAIZ: usize = 0xc6;
    pub const NIVEL_CHUNKS: usize = 0xc7;
    pub const NIVEL_LOG: usize = 0xc8;
    pub const APARATO: usize = 0xc9;
    pub const ETIQUETA: usize = 0x12b;
    pub const GEN_CACHE: usize = 0x22b;
    pub const GEN_UUID: usize = 0x233;
    pub const UUID_METADATOS: usize = 0x23b;
    pub const ARREGLO: usize = 0x32b;
    pub const RESPALDOS: usize = 0xb2b;
    pub const RESPALDO: usize = 168;
}

/// Desplazamientos del ítem de aparato (en el superbloque y en el árbol de
/// chunks): 98 bytes.
pub mod aparato {
    pub const ID: usize = 0;
    pub const TOTAL: usize = 8;
    pub const USADOS: usize = 16;
    pub const UUID: usize = 66;
    pub const FSID: usize = 82;
    pub const TAMANO: usize = 98;
}

/// El superbloque leído: los bytes tal cual (para reescribirlo sin perder
/// campos que esta pieza no interpreta) y los campos que usa.
#[derive(Clone)]
pub struct Superbloque {
    pub bytes: Vec<u8>,
}

impl Superbloque {
    pub fn nuevo(bytes: Vec<u8>) -> Superbloque {
        Superbloque { bytes }
    }
    pub fn fsid(&self) -> [u8; 16] {
        uuid_en(&self.bytes, sb::FSID)
    }
    pub fn bytenr(&self) -> u64 {
        u64_en(&self.bytes, sb::BYTENR)
    }
    pub fn firma(&self) -> u64 {
        u64_en(&self.bytes, sb::FIRMA)
    }
    pub fn generacion(&self) -> u64 {
        u64_en(&self.bytes, sb::GENERACION)
    }
    pub fn raiz(&self) -> u64 {
        u64_en(&self.bytes, sb::RAIZ)
    }
    pub fn raiz_chunks(&self) -> u64 {
        u64_en(&self.bytes, sb::RAIZ_CHUNKS)
    }
    pub fn raiz_log(&self) -> u64 {
        u64_en(&self.bytes, sb::RAIZ_LOG)
    }
    pub fn total(&self) -> u64 {
        u64_en(&self.bytes, sb::TOTAL)
    }
    pub fn usados(&self) -> u64 {
        u64_en(&self.bytes, sb::USADOS)
    }
    pub fn dir_raiz(&self) -> u64 {
        u64_en(&self.bytes, sb::DIR_RAIZ)
    }
    pub fn aparatos(&self) -> u64 {
        u64_en(&self.bytes, sb::APARATOS)
    }
    pub fn sector(&self) -> u32 {
        u32_en(&self.bytes, sb::SECTOR)
    }
    pub fn nodo(&self) -> u32 {
        u32_en(&self.bytes, sb::NODO)
    }
    pub fn largo_arreglo(&self) -> u32 {
        u32_en(&self.bytes, sb::LARGO_ARREGLO)
    }
    pub fn gen_chunks(&self) -> u64 {
        u64_en(&self.bytes, sb::GEN_CHUNKS)
    }
    pub fn compat_ro(&self) -> u64 {
        u64_en(&self.bytes, sb::COMPAT_RO)
    }
    pub fn incompat(&self) -> u64 {
        u64_en(&self.bytes, sb::INCOMPAT)
    }
    pub fn tipo_suma(&self) -> u16 {
        u16_en(&self.bytes, sb::TIPO_SUMA)
    }
    pub fn nivel_raiz(&self) -> u8 {
        self.bytes[sb::NIVEL_RAIZ]
    }
    pub fn nivel_chunks(&self) -> u8 {
        self.bytes[sb::NIVEL_CHUNKS]
    }
    pub fn gen_uuid(&self) -> u64 {
        u64_en(&self.bytes, sb::GEN_UUID)
    }
    pub fn uuid_metadatos(&self) -> [u8; 16] {
        uuid_en(&self.bytes, sb::UUID_METADATOS)
    }
    /// El fsid que llevan los bloques de árbol (el de metadatos si el
    /// volumen lo tiene distinto).
    pub fn fsid_bloques(&self) -> [u8; 16] {
        if self.incompat() & incompatible::UUID_METADATOS != 0 {
            self.uuid_metadatos()
        } else {
            self.fsid()
        }
    }
    pub fn aparato_id(&self) -> u64 {
        u64_en(&self.bytes, sb::APARATO + aparato::ID)
    }
    pub fn aparato_total(&self) -> u64 {
        u64_en(&self.bytes, sb::APARATO + aparato::TOTAL)
    }
    pub fn aparato_uuid(&self) -> [u8; 16] {
        uuid_en(&self.bytes, sb::APARATO + aparato::UUID)
    }
    pub fn arreglo_sistema(&self) -> &[u8] {
        let largo = (self.largo_arreglo() as usize).min(ARREGLO_SISTEMA);
        &self.bytes[sb::ARREGLO..sb::ARREGLO + largo]
    }
    pub fn etiqueta(&self) -> &[u8] {
        let e = &self.bytes[sb::ETIQUETA..sb::ETIQUETA + 256];
        let largo = e.iter().position(|&b| b == 0).unwrap_or(256);
        &e[..largo]
    }
}

// ---------------------------------------------------------------------------
// Cabecera de bloque de árbol
// ---------------------------------------------------------------------------

pub mod cab {
    pub const SUMA: usize = 0x00;
    pub const FSID: usize = 0x20;
    pub const BYTENR: usize = 0x30;
    pub const BANDERAS: usize = 0x38;
    pub const UUID_CHUNKS: usize = 0x40;
    pub const GENERACION: usize = 0x50;
    pub const DUENO: usize = 0x58;
    pub const ITEMS: usize = 0x60;
    pub const NIVEL: usize = 0x64;
}

pub fn cab_bytenr(b: &[u8]) -> u64 {
    u64_en(b, cab::BYTENR)
}
pub fn cab_banderas(b: &[u8]) -> u64 {
    u64_en(b, cab::BANDERAS)
}
pub fn cab_generacion(b: &[u8]) -> u64 {
    u64_en(b, cab::GENERACION)
}
pub fn cab_dueno(b: &[u8]) -> u64 {
    u64_en(b, cab::DUENO)
}
pub fn cab_items(b: &[u8]) -> usize {
    u32_en(b, cab::ITEMS) as usize
}
pub fn cab_nivel(b: &[u8]) -> u8 {
    b[cab::NIVEL]
}
pub fn poner_items(b: &mut [u8], n: usize) {
    poner_u32(b, cab::ITEMS, n as u32);
}

// ---- Hoja ------------------------------------------------------------------

pub fn hoja_clave(b: &[u8], i: usize) -> Clave {
    Clave::leer(b, CABECERA + i * ITEM)
}
pub fn hoja_desp(b: &[u8], i: usize) -> usize {
    u32_en(b, CABECERA + i * ITEM + CLAVE) as usize
}
pub fn hoja_tam(b: &[u8], i: usize) -> usize {
    u32_en(b, CABECERA + i * ITEM + CLAVE + 4) as usize
}
/// Los datos del ítem `i` de una hoja; vacío si el ítem apunta fuera del bloque.
pub fn hoja_datos(b: &[u8], i: usize) -> &[u8] {
    let ini = CABECERA + hoja_desp(b, i);
    let fin = ini + hoja_tam(b, i);
    if fin > b.len() || ini > fin {
        return &[];
    }
    &b[ini..fin]
}

// ---- Nodo ------------------------------------------------------------------

pub fn nodo_clave(b: &[u8], i: usize) -> Clave {
    Clave::leer(b, CABECERA + i * PUNTERO)
}
pub fn nodo_ptr(b: &[u8], i: usize) -> u64 {
    u64_en(b, CABECERA + i * PUNTERO + CLAVE)
}
pub fn nodo_gen(b: &[u8], i: usize) -> u64 {
    u64_en(b, CABECERA + i * PUNTERO + CLAVE + 8)
}
pub fn poner_nodo_ptr(b: &mut [u8], i: usize, clave: &Clave, ptr: u64, generacion_esperada: u64) {
    let o = CABECERA + i * PUNTERO;
    clave.escribir(b, o);
    poner_u64(b, o + CLAVE, ptr);
    poner_u64(b, o + CLAVE + 8, generacion_esperada);
}

// ---------------------------------------------------------------------------
// Ítem de nodo (inodo): 160 bytes
// ---------------------------------------------------------------------------

pub const TAMANO_INODO: usize = 160;

/// Los campos de un ítem de nodo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Inodo {
    pub generacion: u64,
    pub transid: u64,
    pub tamano: u64,
    pub nbytes: u64,
    pub grupo_bloques: u64,
    pub enlaces: u32,
    pub uid: u32,
    pub gid: u32,
    pub modo: u32,
    pub rdev: u64,
    pub banderas: u64,
    pub secuencia: u64,
    pub acceso: (u64, u32),
    pub cambio: (u64, u32),
    pub modificacion: (u64, u32),
    pub creacion: (u64, u32),
}

impl Inodo {
    pub fn leer(b: &[u8]) -> Inodo {
        let t = |o: usize| (u64_en(b, o), u32_en(b, o + 8));
        Inodo {
            generacion: u64_en(b, 0),
            transid: u64_en(b, 8),
            tamano: u64_en(b, 16),
            nbytes: u64_en(b, 24),
            grupo_bloques: u64_en(b, 32),
            enlaces: u32_en(b, 40),
            uid: u32_en(b, 44),
            gid: u32_en(b, 48),
            modo: u32_en(b, 52),
            rdev: u64_en(b, 56),
            banderas: u64_en(b, 64),
            secuencia: u64_en(b, 72),
            acceso: t(112),
            cambio: t(124),
            modificacion: t(136),
            creacion: t(148),
        }
    }

    /// Escribe los campos sobre `b` (160 bytes), conservando los reservados.
    pub fn escribir(&self, b: &mut [u8]) {
        poner_u64(b, 0, self.generacion);
        poner_u64(b, 8, self.transid);
        poner_u64(b, 16, self.tamano);
        poner_u64(b, 24, self.nbytes);
        poner_u64(b, 32, self.grupo_bloques);
        poner_u32(b, 40, self.enlaces);
        poner_u32(b, 44, self.uid);
        poner_u32(b, 48, self.gid);
        poner_u32(b, 52, self.modo);
        poner_u64(b, 56, self.rdev);
        poner_u64(b, 64, self.banderas);
        poner_u64(b, 72, self.secuencia);
        let mut t = |o: usize, v: (u64, u32)| {
            poner_u64(b, o, v.0);
            poner_u32(b, o + 8, v.1);
        };
        t(112, self.acceso);
        t(124, self.cambio);
        t(136, self.modificacion);
        t(148, self.creacion);
    }

    pub fn a_bytes(&self) -> Vec<u8> {
        let mut v = alloc::vec![0u8; TAMANO_INODO];
        self.escribir(&mut v);
        v
    }

    pub fn es_directorio(&self) -> bool {
        self.modo & modo::TIPO == modo::DIRECTORIO
    }
    pub fn es_archivo(&self) -> bool {
        self.modo & modo::TIPO == modo::ARCHIVO
    }
    pub fn es_simbolico(&self) -> bool {
        self.modo & modo::TIPO == modo::SIMBOLICO
    }
}

// ---------------------------------------------------------------------------
// Entradas de directorio y de atributos extendidos (30 bytes + nombre + datos)
// ---------------------------------------------------------------------------

pub const CABECERA_ENTRADA: usize = 30;

/// Una entrada dentro de un ítem de directorio, índice o atributo extendido.
#[derive(Clone, Debug)]
pub struct Entrada<'a> {
    pub ubicacion: Clave,
    pub transid: u64,
    pub tipo: u8,
    pub nombre: &'a [u8],
    pub datos: &'a [u8],
    /// Dónde empieza y termina la entrada dentro del ítem.
    pub inicio: usize,
    pub fin: usize,
}

/// Recorre las entradas de un ítem de directorio. `None` si el ítem está
/// mal formado (una entrada pasa del final).
pub fn entradas(item: &[u8]) -> Option<Vec<Entrada<'_>>> {
    let mut v = Vec::new();
    let mut o = 0usize;
    while o < item.len() {
        if o + CABECERA_ENTRADA > item.len() {
            return None;
        }
        let largo_datos = u16_en(item, o + 25) as usize;
        let largo_nombre = u16_en(item, o + 27) as usize;
        let fin = o + CABECERA_ENTRADA + largo_nombre + largo_datos;
        if fin > item.len() {
            return None;
        }
        v.push(Entrada {
            ubicacion: Clave::leer(item, o),
            transid: u64_en(item, o + 17),
            tipo: item[o + 29],
            nombre: &item[o + CABECERA_ENTRADA..o + CABECERA_ENTRADA + largo_nombre],
            datos: &item[o + CABECERA_ENTRADA + largo_nombre..fin],
            inicio: o,
            fin,
        });
        o = fin;
    }
    Some(v)
}

/// Una entrada nueva, lista para agregar a un ítem.
pub fn entrada_bytes(ubicacion: &Clave, transid: u64, tipo: u8, nombre: &[u8], datos: &[u8]) -> Vec<u8> {
    let mut v = alloc::vec![0u8; CABECERA_ENTRADA + nombre.len() + datos.len()];
    ubicacion.escribir(&mut v, 0);
    poner_u64(&mut v, 17, transid);
    poner_u16(&mut v, 25, datos.len() as u16);
    poner_u16(&mut v, 27, nombre.len() as u16);
    v[29] = tipo;
    v[CABECERA_ENTRADA..CABECERA_ENTRADA + nombre.len()].copy_from_slice(nombre);
    v[CABECERA_ENTRADA + nombre.len()..].copy_from_slice(datos);
    v
}

// ---------------------------------------------------------------------------
// Referencias de nodo (nombre en un directorio)
// ---------------------------------------------------------------------------

/// Una referencia de nodo: índice y nombre (en un ítem REF_INODO) o, en una
/// referencia extendida, además el directorio padre.
#[derive(Clone, Debug)]
pub struct RefNodo<'a> {
    pub padre: u64,
    pub indice: u64,
    pub nombre: &'a [u8],
    pub inicio: usize,
    pub fin: usize,
}

/// Recorre un ítem REF_INODO (clave `(nodo, 12, padre)`).
pub fn refs_nodo(item: &[u8], padre: u64) -> Option<Vec<RefNodo<'_>>> {
    let mut v = Vec::new();
    let mut o = 0usize;
    while o < item.len() {
        if o + 10 > item.len() {
            return None;
        }
        let largo = u16_en(item, o + 8) as usize;
        let fin = o + 10 + largo;
        if fin > item.len() {
            return None;
        }
        v.push(RefNodo { padre, indice: u64_en(item, o), nombre: &item[o + 10..fin], inicio: o, fin });
        o = fin;
    }
    Some(v)
}

/// Recorre un ítem REF_INODO_EXT.
pub fn refs_nodo_ext(item: &[u8]) -> Option<Vec<RefNodo<'_>>> {
    let mut v = Vec::new();
    let mut o = 0usize;
    while o < item.len() {
        if o + 18 > item.len() {
            return None;
        }
        let largo = u16_en(item, o + 16) as usize;
        let fin = o + 18 + largo;
        if fin > item.len() {
            return None;
        }
        v.push(RefNodo { padre: u64_en(item, o), indice: u64_en(item, o + 8), nombre: &item[o + 18..fin], inicio: o, fin });
        o = fin;
    }
    Some(v)
}

pub fn ref_nodo_bytes(indice: u64, nombre: &[u8]) -> Vec<u8> {
    let mut v = alloc::vec![0u8; 10 + nombre.len()];
    poner_u64(&mut v, 0, indice);
    poner_u16(&mut v, 8, nombre.len() as u16);
    v[10..].copy_from_slice(nombre);
    v
}

pub fn ref_nodo_ext_bytes(padre: u64, indice: u64, nombre: &[u8]) -> Vec<u8> {
    let mut v = alloc::vec![0u8; 18 + nombre.len()];
    poner_u64(&mut v, 0, padre);
    poner_u64(&mut v, 8, indice);
    poner_u16(&mut v, 16, nombre.len() as u16);
    v[18..].copy_from_slice(nombre);
    v
}

// ---------------------------------------------------------------------------
// Extensión de archivo (EXTENT_DATA)
// ---------------------------------------------------------------------------

/// Bytes de la parte fija de una extensión de archivo en línea.
pub const EXTENSION_ARCHIVO_LINEA: usize = 21;
/// Bytes de una extensión de archivo normal o preasignada.
pub const EXTENSION_ARCHIVO: usize = 53;

/// Una extensión de archivo leída.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtensionArchivo {
    pub generacion: u64,
    pub bytes_ram: u64,
    pub compresion: u8,
    pub cifrado: u8,
    pub otra_codificacion: u16,
    pub tipo: u8,
    /// Para normales y preasignadas.
    pub disco: u64,
    pub bytes_disco: u64,
    pub desplazamiento: u64,
    pub bytes: u64,
}

impl ExtensionArchivo {
    pub fn leer(item: &[u8]) -> Option<ExtensionArchivo> {
        if item.len() < EXTENSION_ARCHIVO_LINEA {
            return None;
        }
        let tipo = item[20];
        let mut e = ExtensionArchivo {
            generacion: u64_en(item, 0),
            bytes_ram: u64_en(item, 8),
            compresion: item[16],
            cifrado: item[17],
            otra_codificacion: u16_en(item, 18),
            tipo,
            disco: 0,
            bytes_disco: 0,
            desplazamiento: 0,
            bytes: 0,
        };
        if tipo == tipo_extension::EN_LINEA {
            e.bytes = (item.len() - EXTENSION_ARCHIVO_LINEA) as u64;
            return Some(e);
        }
        if item.len() < EXTENSION_ARCHIVO {
            return None;
        }
        e.disco = u64_en(item, 21);
        e.bytes_disco = u64_en(item, 29);
        e.desplazamiento = u64_en(item, 37);
        e.bytes = u64_en(item, 45);
        Some(e)
    }

    /// Bytes de una extensión normal o preasignada.
    pub fn a_bytes(&self) -> Vec<u8> {
        let mut v = alloc::vec![0u8; EXTENSION_ARCHIVO];
        poner_u64(&mut v, 0, self.generacion);
        poner_u64(&mut v, 8, self.bytes_ram);
        v[16] = self.compresion;
        v[17] = self.cifrado;
        poner_u16(&mut v, 18, self.otra_codificacion);
        v[20] = self.tipo;
        poner_u64(&mut v, 21, self.disco);
        poner_u64(&mut v, 29, self.bytes_disco);
        poner_u64(&mut v, 37, self.desplazamiento);
        poner_u64(&mut v, 45, self.bytes);
        v
    }

    /// Si apunta a una extensión de datos en disco (no hueco ni en línea).
    pub fn tiene_disco(&self) -> bool {
        self.tipo != tipo_extension::EN_LINEA && self.disco != 0
    }
}

/// Bytes de una extensión en línea con `datos` sin comprimir.
pub fn extension_en_linea(generacion: u64, datos: &[u8]) -> Vec<u8> {
    let mut v = alloc::vec![0u8; EXTENSION_ARCHIVO_LINEA + datos.len()];
    poner_u64(&mut v, 0, generacion);
    poner_u64(&mut v, 8, datos.len() as u64);
    v[20] = tipo_extension::EN_LINEA;
    v[EXTENSION_ARCHIVO_LINEA..].copy_from_slice(datos);
    v
}

// ---------------------------------------------------------------------------
// Ítem raíz (ROOT_ITEM): 439 bytes (239 en volúmenes viejos)
// ---------------------------------------------------------------------------

pub mod raiz {
    pub const GENERACION: usize = 160;
    pub const DIR_RAIZ: usize = 168;
    pub const BYTENR: usize = 176;
    pub const USADOS: usize = 192;
    pub const ULTIMA_INSTANTANEA: usize = 200;
    pub const BANDERAS: usize = 208;
    pub const REFS: usize = 216;
    pub const PROGRESO_BORRADO: usize = 220;
    pub const NIVEL_BORRADO: usize = 237;
    pub const NIVEL: usize = 238;
    pub const GENERACION_V2: usize = 239;
    pub const UUID: usize = 247;
    pub const UUID_PADRE: usize = 263;
    pub const UUID_RECIBIDO: usize = 279;
    pub const CTRANSID: usize = 295;
    pub const OTRANSID: usize = 303;
    pub const STRANSID: usize = 311;
    pub const RTRANSID: usize = 319;
    pub const CTIME: usize = 327;
    pub const OTIME: usize = 339;
    pub const STIME: usize = 351;
    pub const RTIME: usize = 363;
    pub const TAMANO: usize = 439;
    pub const TAMANO_VIEJO: usize = 239;
}

/// Bytes de una referencia de raíz (ROOT_REF / ROOT_BACKREF) sin el nombre.
pub const REF_RAIZ: usize = 18;

pub fn ref_raiz_bytes(dir: u64, secuencia: u64, nombre: &[u8]) -> Vec<u8> {
    let mut v = alloc::vec![0u8; REF_RAIZ + nombre.len()];
    poner_u64(&mut v, 0, dir);
    poner_u64(&mut v, 8, secuencia);
    poner_u16(&mut v, 16, nombre.len() as u16);
    v[REF_RAIZ..].copy_from_slice(nombre);
    v
}

/// (directorio, secuencia, nombre) de una referencia de raíz.
pub fn leer_ref_raiz(item: &[u8]) -> Option<(u64, u64, &[u8])> {
    if item.len() < REF_RAIZ {
        return None;
    }
    let largo = u16_en(item, 16) as usize;
    if REF_RAIZ + largo > item.len() {
        return None;
    }
    Some((u64_en(item, 0), u64_en(item, 8), &item[REF_RAIZ..REF_RAIZ + largo]))
}

// ---------------------------------------------------------------------------
// Chunks
// ---------------------------------------------------------------------------

/// Bytes de la parte fija de un chunk y de cada franja.
pub const CHUNK_FIJO: usize = 48;
pub const CHUNK_FRANJA: usize = 32;

/// Bytes de una extensión de aparato.
pub const EXTENSION_APARATO: usize = 48;

/// Bytes del ítem de grupo de bloques.
pub const ITEM_GRUPO: usize = 24;

/// Bytes de un ítem de extensión (refs, generación, banderas).
pub const ITEM_EXTENSION: usize = 24;
/// Bytes de la información de bloque de árbol de un ítem de extensión no flaco.
pub const INFO_BLOQUE_ARBOL: usize = 18;

/// Bytes de un estado de cuotas.
pub const ESTADO_CUOTAS_BANDERAS: usize = 16;
