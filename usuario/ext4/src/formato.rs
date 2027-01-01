//! Los números del formato ext2/ext3/ext4 en el disco: desplazamientos del
//! superbloque, banderas de características, campos del descriptor de grupo y
//! del nodo, y las funciones para leer y escribir enteros en el disco (todo es
//! little-endian salvo el diario, que es big-endian).

use alloc::vec::Vec;
use comun::archivos::{Permisos, Tiempo, TipoNodo};

// ---------------------------------------------------------------------------
// Enteros del disco
// ---------------------------------------------------------------------------

pub fn l16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
pub fn l32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
pub fn l64(b: &[u8], o: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[o..o + 8]);
    u64::from_le_bytes(a)
}
pub fn e16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
pub fn e32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
pub fn e64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}
pub fn b16(b: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([b[o], b[o + 1]])
}
pub fn b32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
pub fn b64(b: &[u8], o: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[o..o + 8]);
    u64::from_be_bytes(a)
}
pub fn eb16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_be_bytes());
}
pub fn eb32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_be_bytes());
}
pub fn eb64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_be_bytes());
}

// ---------------------------------------------------------------------------
// Superbloque
// ---------------------------------------------------------------------------

pub const MAGIA: u16 = 0xEF53;
/// Dónde empieza el superbloque, en bytes desde el comienzo del volumen.
pub const POS_SB: usize = 1024;
pub const LARGO_SB: usize = 1024;

/// Desplazamientos dentro del superbloque.
pub mod sb {
    pub const INODOS_TOTAL: usize = 0x00;
    pub const BLOQUES_LO: usize = 0x04;
    pub const RESERVADOS_LO: usize = 0x08;
    /// Usuario y grupo que pueden usar los bloques reservados.
    pub const RESERVA_USUARIO: usize = 0x50;
    pub const RESERVA_GRUPO: usize = 0x52;
    pub const LIBRES_LO: usize = 0x0C;
    pub const INODOS_LIBRES: usize = 0x10;
    pub const PRIMER_BLOQUE: usize = 0x14;
    pub const LOG_TAM_BLOQUE: usize = 0x18;
    pub const LOG_TAM_CLUSTER: usize = 0x1C;
    pub const BLOQUES_POR_GRUPO: usize = 0x20;
    pub const CLUSTERES_POR_GRUPO: usize = 0x24;
    pub const INODOS_POR_GRUPO: usize = 0x28;
    pub const T_MONTAJE: usize = 0x2C;
    pub const T_ESCRITURA: usize = 0x30;
    pub const CUENTA_MONTAJES: usize = 0x34;
    pub const MAX_MONTAJES: usize = 0x36;
    pub const MAGIA: usize = 0x38;
    pub const ESTADO: usize = 0x3A;
    pub const ERRORES: usize = 0x3C;
    pub const REVISION_MENOR: usize = 0x3E;
    pub const REVISION: usize = 0x4C;
    pub const PRIMER_INODO: usize = 0x54;
    pub const TAM_INODO: usize = 0x58;
    pub const COMPAT: usize = 0x5C;
    pub const INCOMPAT: usize = 0x60;
    pub const RO_COMPAT: usize = 0x64;
    pub const UUID: usize = 0x68;
    pub const ETIQUETA: usize = 0x78;
    pub const RESERVADOS_GDT: usize = 0xCE;
    pub const DIARIO_UUID: usize = 0xD0;
    pub const DIARIO_INODO: usize = 0xE0;
    pub const DIARIO_DISP: usize = 0xE4;
    pub const ULTIMO_HUERFANO: usize = 0xE8;
    pub const SEMILLA_HASH: usize = 0xEC;
    pub const HASH_DEFECTO: usize = 0xFC;
    pub const TIPO_RESPALDO_DIARIO: usize = 0xFD;
    pub const TAM_DESC: usize = 0xFE;
    pub const OPCIONES_DEFECTO: usize = 0x100;
    pub const PRIMER_META_BG: usize = 0x104;
    pub const T_CREACION: usize = 0x108;
    pub const BLOQUES_DIARIO: usize = 0x10C;
    pub const BLOQUES_HI: usize = 0x150;
    pub const RESERVADOS_HI: usize = 0x154;
    pub const LIBRES_HI: usize = 0x158;
    pub const EXTRA_MIN: usize = 0x15C;
    pub const EXTRA_DESEADO: usize = 0x15E;
    pub const BANDERAS: usize = 0x160;
    pub const MMP_BLOQUE: usize = 0x168;
    pub const LOG_GRUPOS_FLEX: usize = 0x174;
    pub const TIPO_CSUM: usize = 0x175;
    pub const KBYTES_ESCRITOS: usize = 0x178;
    pub const CUOTA_USUARIO: usize = 0x240;
    pub const CUOTA_GRUPO: usize = 0x244;
    pub const SOBRECARGA: usize = 0x248;
    pub const RESPALDO_BG: usize = 0x24C;
    pub const CUOTA_PROYECTO: usize = 0x26C;
    pub const SEMILLA_CSUM: usize = 0x270;
    pub const CODIFICACION: usize = 0x27C;
    pub const ORFANOS_INODO: usize = 0x280;
    pub const CSUM: usize = 0x3FC;
}

// Características compatibles.
pub const COMPAT_PREASIGNA_DIR: u32 = 0x1;
pub const COMPAT_IMAGIC: u32 = 0x2;
pub const COMPAT_DIARIO: u32 = 0x4;
pub const COMPAT_ATRIBUTOS_EXT: u32 = 0x8;
pub const COMPAT_INODO_REDIM: u32 = 0x10;
pub const COMPAT_INDICE_DIR: u32 = 0x20;
pub const COMPAT_SPARSE_SUPER2: u32 = 0x200;
pub const COMPAT_COMMIT_RAPIDO: u32 = 0x400;
pub const COMPAT_INODOS_ESTABLES: u32 = 0x800;
pub const COMPAT_ARCHIVO_HUERFANOS: u32 = 0x1000;

// Características incompatibles.
pub const INCOMPAT_COMPRESION: u32 = 0x1;
pub const INCOMPAT_TIPO_ENTRADA: u32 = 0x2;
pub const INCOMPAT_RECUPERAR: u32 = 0x4;
pub const INCOMPAT_DIARIO_APARATO: u32 = 0x8;
pub const INCOMPAT_META_BG: u32 = 0x10;
pub const INCOMPAT_EXTENTS: u32 = 0x40;
pub const INCOMPAT_64BITS: u32 = 0x80;
pub const INCOMPAT_MMP: u32 = 0x100;
pub const INCOMPAT_FLEX_BG: u32 = 0x200;
pub const INCOMPAT_INODO_EA: u32 = 0x400;
pub const INCOMPAT_DATOS_DIR: u32 = 0x1000;
pub const INCOMPAT_SEMILLA_CSUM: u32 = 0x2000;
pub const INCOMPAT_DIR_GRANDE: u32 = 0x4000;
pub const INCOMPAT_DATOS_EN_LINEA: u32 = 0x8000;
pub const INCOMPAT_CIFRADO: u32 = 0x10000;
pub const INCOMPAT_MAYUSCULAS: u32 = 0x20000;
/// Las que esta pieza reconoce (aunque algunas solo se lean). Cualquier otra
/// impide montar.
pub const INCOMPAT_CONOCIDAS: u32 = INCOMPAT_TIPO_ENTRADA
    | INCOMPAT_RECUPERAR
    | INCOMPAT_META_BG
    | INCOMPAT_EXTENTS
    | INCOMPAT_64BITS
    | INCOMPAT_FLEX_BG
    | INCOMPAT_INODO_EA
    | INCOMPAT_SEMILLA_CSUM
    | INCOMPAT_DIR_GRANDE
    | INCOMPAT_DATOS_EN_LINEA
    | INCOMPAT_COMPRESION
    | INCOMPAT_DIARIO_APARATO
    | INCOMPAT_MMP
    | INCOMPAT_CIFRADO
    | INCOMPAT_MAYUSCULAS;

// Características de solo lectura (compatibles solo para leer).
pub const RO_DISPERSO: u32 = 0x1;
pub const RO_ARCHIVO_GRANDE: u32 = 0x2;
pub const RO_ARBOL_DIR: u32 = 0x4;
pub const RO_ARCHIVO_ENORME: u32 = 0x8;
pub const RO_CSUM_GDT: u32 = 0x10;
pub const RO_ENLACES_DIR: u32 = 0x20;
pub const RO_EXTRA_INODO: u32 = 0x40;
pub const RO_INSTANTANEA: u32 = 0x80;
pub const RO_CUOTA: u32 = 0x100;
pub const RO_BIGALLOC: u32 = 0x200;
pub const RO_CSUM_META: u32 = 0x400;
pub const RO_REPLICA: u32 = 0x800;
pub const RO_SOLO_LECTURA: u32 = 0x1000;
pub const RO_PROYECTO: u32 = 0x2000;
pub const RO_BLOQUES_COMPARTIDOS: u32 = 0x4000;
pub const RO_VERITY: u32 = 0x8000;
pub const RO_HUERFANOS_PRESENTES: u32 = 0x10000;
/// Las que esta pieza sabe escribir sin dañar el volumen.
pub const RO_ESCRIBIBLES: u32 = RO_DISPERSO
    | RO_ARCHIVO_GRANDE
    | RO_ARBOL_DIR
    | RO_ARCHIVO_ENORME
    | RO_CSUM_GDT
    | RO_ENLACES_DIR
    | RO_EXTRA_INODO
    | RO_CSUM_META
    | RO_HUERFANOS_PRESENTES;

// Estado del volumen.
pub const ESTADO_LIMPIO: u16 = 1;
pub const ESTADO_ERRORES: u16 = 2;
pub const ESTADO_HUERFANOS: u16 = 4;

// Banderas del superbloque (`s_flags`).
pub const BANDERA_HASH_CON_SIGNO: u32 = 0x1;
pub const BANDERA_HASH_SIN_SIGNO: u32 = 0x2;

// ---------------------------------------------------------------------------
// Descriptor de grupo
// ---------------------------------------------------------------------------

pub mod gd {
    pub const BM_BLOQUES_LO: usize = 0x00;
    pub const BM_INODOS_LO: usize = 0x04;
    pub const TABLA_LO: usize = 0x08;
    pub const LIBRES_BLOQUES_LO: usize = 0x0C;
    pub const LIBRES_INODOS_LO: usize = 0x0E;
    pub const DIRS_LO: usize = 0x10;
    pub const BANDERAS: usize = 0x12;
    pub const CSUM_BM_BLOQUES_LO: usize = 0x18;
    pub const CSUM_BM_INODOS_LO: usize = 0x1A;
    pub const SIN_USAR_LO: usize = 0x1C;
    pub const CSUM: usize = 0x1E;
    pub const BM_BLOQUES_HI: usize = 0x20;
    pub const BM_INODOS_HI: usize = 0x24;
    pub const TABLA_HI: usize = 0x28;
    pub const LIBRES_BLOQUES_HI: usize = 0x2C;
    pub const LIBRES_INODOS_HI: usize = 0x2E;
    pub const DIRS_HI: usize = 0x30;
    pub const SIN_USAR_HI: usize = 0x32;
    pub const CSUM_BM_BLOQUES_HI: usize = 0x38;
    pub const CSUM_BM_INODOS_HI: usize = 0x3A;
}

pub const GD_INODOS_SIN_INICIAR: u16 = 0x1;
pub const GD_BLOQUES_SIN_INICIAR: u16 = 0x2;
pub const GD_TABLA_EN_CEROS: u16 = 0x4;

// ---------------------------------------------------------------------------
// Nodos
// ---------------------------------------------------------------------------

pub const INODO_RAIZ: u32 = 2;
pub const TAM_INODO_BASE: usize = 128;

pub const MODO_TIPO: u16 = 0xF000;
pub const MODO_TUBERIA: u16 = 0x1000;
pub const MODO_CARACTERES: u16 = 0x2000;
pub const MODO_DIRECTORIO: u16 = 0x4000;
pub const MODO_BLOQUES: u16 = 0x6000;
pub const MODO_REGULAR: u16 = 0x8000;
pub const MODO_ENLACE: u16 = 0xA000;
pub const MODO_ENCHUFE: u16 = 0xC000;

pub const FLAG_INMUTABLE: u32 = 0x10;
pub const FLAG_SOLO_AGREGAR: u32 = 0x20;
pub const FLAG_NO_VOLCAR: u32 = 0x40;
pub const FLAG_SIN_ACCESO: u32 = 0x80;
pub const FLAG_INDICE: u32 = 0x1000;
pub const FLAG_ENORME: u32 = 0x40000;
pub const FLAG_EXTENTS: u32 = 0x80000;
pub const FLAG_VERITY: u32 = 0x100000;
pub const FLAG_INODO_EA: u32 = 0x200000;
pub const FLAG_CIFRADO: u32 = 0x800;
pub const FLAG_DATOS_EN_LINEA: u32 = 0x10000000;
pub const FLAG_MAYUSCULAS: u32 = 0x40000000;

/// Tipo de entrada de directorio.
pub const FT_DESCONOCIDO: u8 = 0;
pub const FT_REGULAR: u8 = 1;
pub const FT_DIRECTORIO: u8 = 2;
pub const FT_CARACTERES: u8 = 3;
pub const FT_BLOQUES: u8 = 4;
pub const FT_TUBERIA: u8 = 5;
pub const FT_ENCHUFE: u8 = 6;
pub const FT_ENLACE: u8 = 7;
/// Marca de la cola con la suma de un bloque de directorio.
pub const FT_COLA_CSUM: u8 = 0xDE;

/// Máximo de enlaces duros de un nodo.
pub const MAX_ENLACES: u32 = 65000;
/// Máximo de nombre de una entrada.
pub const MAX_NOMBRE_EXT4: usize = 255;

pub fn tipo_desde_modo(modo: u16) -> Option<TipoNodo> {
    match modo & MODO_TIPO {
        MODO_REGULAR => Some(TipoNodo::Archivo),
        MODO_DIRECTORIO => Some(TipoNodo::Directorio),
        MODO_ENLACE => Some(TipoNodo::EnlaceSimbolico),
        MODO_BLOQUES => Some(TipoNodo::AparatoBloques),
        MODO_CARACTERES => Some(TipoNodo::AparatoCaracteres),
        MODO_TUBERIA => Some(TipoNodo::Tuberia),
        MODO_ENCHUFE => Some(TipoNodo::Enchufe),
        _ => None,
    }
}

pub fn modo_desde_tipo(tipo: TipoNodo) -> u16 {
    match tipo {
        TipoNodo::Archivo => MODO_REGULAR,
        TipoNodo::Directorio => MODO_DIRECTORIO,
        TipoNodo::EnlaceSimbolico => MODO_ENLACE,
        TipoNodo::AparatoBloques => MODO_BLOQUES,
        TipoNodo::AparatoCaracteres => MODO_CARACTERES,
        TipoNodo::Tuberia => MODO_TUBERIA,
        TipoNodo::Enchufe => MODO_ENCHUFE,
    }
}

pub fn ft_desde_tipo(tipo: TipoNodo) -> u8 {
    match tipo {
        TipoNodo::Archivo => FT_REGULAR,
        TipoNodo::Directorio => FT_DIRECTORIO,
        TipoNodo::EnlaceSimbolico => FT_ENLACE,
        TipoNodo::AparatoBloques => FT_BLOQUES,
        TipoNodo::AparatoCaracteres => FT_CARACTERES,
        TipoNodo::Tuberia => FT_TUBERIA,
        TipoNodo::Enchufe => FT_ENCHUFE,
    }
}

pub fn tipo_desde_ft(ft: u8) -> Option<TipoNodo> {
    match ft {
        FT_REGULAR => Some(TipoNodo::Archivo),
        FT_DIRECTORIO => Some(TipoNodo::Directorio),
        FT_CARACTERES => Some(TipoNodo::AparatoCaracteres),
        FT_BLOQUES => Some(TipoNodo::AparatoBloques),
        FT_TUBERIA => Some(TipoNodo::Tuberia),
        FT_ENCHUFE => Some(TipoNodo::Enchufe),
        FT_ENLACE => Some(TipoNodo::EnlaceSimbolico),
        _ => None,
    }
}

/// Desplazamientos dentro del nodo.
pub mod ino {
    pub const MODO: usize = 0x00;
    pub const UID_LO: usize = 0x02;
    pub const TAM_LO: usize = 0x04;
    pub const ACCESO: usize = 0x08;
    pub const CAMBIO: usize = 0x0C;
    pub const MODIFICACION: usize = 0x10;
    pub const BORRADO: usize = 0x14;
    pub const GID_LO: usize = 0x18;
    pub const ENLACES: usize = 0x1A;
    pub const BLOQUES_LO: usize = 0x1C;
    pub const BANDERAS: usize = 0x20;
    pub const VERSION: usize = 0x24;
    pub const BLOQUE: usize = 0x28;
    pub const LARGO_BLOQUE: usize = 60;
    pub const GENERACION: usize = 0x64;
    pub const ACL_LO: usize = 0x68;
    pub const TAM_HI: usize = 0x6C;
    pub const BLOQUES_HI: usize = 0x74;
    pub const ACL_HI: usize = 0x76;
    pub const UID_HI: usize = 0x78;
    pub const GID_HI: usize = 0x7A;
    pub const CSUM_LO: usize = 0x7C;
    pub const EXTRA: usize = 0x80;
    pub const CSUM_HI: usize = 0x82;
    pub const CAMBIO_EXTRA: usize = 0x84;
    pub const MODIFICACION_EXTRA: usize = 0x88;
    pub const ACCESO_EXTRA: usize = 0x8C;
    pub const CREACION: usize = 0x90;
    pub const CREACION_EXTRA: usize = 0x94;
}

/// Un nodo tal como está en el disco: sus bytes completos y su número.
#[derive(Clone)]
pub struct Inodo {
    pub num: u32,
    pub b: Vec<u8>,
}

fn tiempo_leer(b: &[u8], lo: usize, extra: Option<usize>) -> Tiempo {
    let bajos = l32(b, lo) as i32 as i64;
    match extra {
        Some(o) => {
            let ex = l32(b, o);
            Tiempo { segundos: bajos + (((ex & 3) as i64) << 32), nanosegundos: (ex >> 2).min(999_999_999) }
        }
        None => Tiempo { segundos: bajos, nanosegundos: 0 },
    }
}

fn tiempo_escribir(b: &mut [u8], lo: usize, extra: Option<usize>, t: Tiempo) {
    let bajos = t.segundos as i32;
    e32(b, lo, bajos as u32);
    if let Some(o) = extra {
        let epoca = (((t.segundos - bajos as i64) >> 32) as u32) & 3;
        e32(b, o, (t.nanosegundos.min(999_999_999) << 2) | epoca);
    }
}

impl Inodo {
    pub fn nuevo_vacio(num: u32, tam: usize) -> Inodo {
        Inodo { num, b: alloc::vec![0u8; tam] }
    }

    pub fn modo(&self) -> u16 {
        l16(&self.b, ino::MODO)
    }
    pub fn poner_modo(&mut self, m: u16) {
        e16(&mut self.b, ino::MODO, m)
    }
    pub fn tipo(&self) -> Option<TipoNodo> {
        tipo_desde_modo(self.modo())
    }
    pub fn es_directorio(&self) -> bool {
        self.modo() & MODO_TIPO == MODO_DIRECTORIO
    }
    pub fn es_regular(&self) -> bool {
        self.modo() & MODO_TIPO == MODO_REGULAR
    }
    /// Los bloques de datos de directorios y de enlaces simbólicos largos son
    /// metadatos para el diario: al liberarlos se revocan.
    pub fn datos_son_metadatos(&self) -> bool {
        self.es_directorio() || self.es_enlace()
    }
    pub fn es_enlace(&self) -> bool {
        self.modo() & MODO_TIPO == MODO_ENLACE
    }
    pub fn permisos(&self) -> Permisos {
        Permisos::desde_bits(self.modo() & 0o7777)
    }
    pub fn poner_permisos(&mut self, p: Permisos) {
        let m = (self.modo() & MODO_TIPO) | (p.bits() & 0o7777);
        self.poner_modo(m);
    }
    pub fn uid(&self) -> u32 {
        l16(&self.b, ino::UID_LO) as u32 | ((l16(&self.b, ino::UID_HI) as u32) << 16)
    }
    pub fn poner_uid(&mut self, u: u32) {
        e16(&mut self.b, ino::UID_LO, u as u16);
        e16(&mut self.b, ino::UID_HI, (u >> 16) as u16);
    }
    pub fn gid(&self) -> u32 {
        l16(&self.b, ino::GID_LO) as u32 | ((l16(&self.b, ino::GID_HI) as u32) << 16)
    }
    pub fn poner_gid(&mut self, g: u32) {
        e16(&mut self.b, ino::GID_LO, g as u16);
        e16(&mut self.b, ino::GID_HI, (g >> 16) as u16);
    }
    pub fn enlaces(&self) -> u32 {
        l16(&self.b, ino::ENLACES) as u32
    }
    pub fn poner_enlaces(&mut self, n: u32) {
        e16(&mut self.b, ino::ENLACES, n.min(0xFFFF) as u16)
    }
    pub fn banderas(&self) -> u32 {
        l32(&self.b, ino::BANDERAS)
    }
    pub fn poner_banderas(&mut self, f: u32) {
        e32(&mut self.b, ino::BANDERAS, f)
    }
    pub fn tiene_bandera(&self, f: u32) -> bool {
        self.banderas() & f != 0
    }
    pub fn generacion(&self) -> u32 {
        l32(&self.b, ino::GENERACION)
    }
    pub fn poner_generacion(&mut self, g: u32) {
        e32(&mut self.b, ino::GENERACION, g)
    }
    pub fn borrado(&self) -> u32 {
        l32(&self.b, ino::BORRADO)
    }
    pub fn poner_borrado(&mut self, d: u32) {
        e32(&mut self.b, ino::BORRADO, d)
    }
    /// Bytes del campo `i_block` (60).
    pub fn bloque(&self) -> &[u8] {
        &self.b[ino::BLOQUE..ino::BLOQUE + ino::LARGO_BLOQUE]
    }
    pub fn bloque_mut(&mut self) -> &mut [u8] {
        &mut self.b[ino::BLOQUE..ino::BLOQUE + ino::LARGO_BLOQUE]
    }
    pub fn extra_isize(&self) -> usize {
        if self.b.len() <= TAM_INODO_BASE + 1 {
            0
        } else {
            (l16(&self.b, ino::EXTRA) as usize).min(self.b.len() - TAM_INODO_BASE)
        }
    }
    pub fn poner_extra_isize(&mut self, n: usize) {
        if self.b.len() > TAM_INODO_BASE + 1 {
            e16(&mut self.b, ino::EXTRA, n as u16);
        }
    }
    /// Si el campo que empieza en `desp` y mide 4 bytes cabe en la parte extra.
    pub fn extra_cubre(&self, desp: usize) -> bool {
        desp + 4 <= TAM_INODO_BASE + self.extra_isize() && desp + 4 <= self.b.len()
    }
    pub fn tamano(&self, dir_grande: bool) -> u64 {
        let lo = l32(&self.b, ino::TAM_LO) as u64;
        if self.es_regular() || dir_grande {
            lo | ((l32(&self.b, ino::TAM_HI) as u64) << 32)
        } else {
            lo
        }
    }
    pub fn poner_tamano(&mut self, t: u64) {
        e32(&mut self.b, ino::TAM_LO, t as u32);
        e32(&mut self.b, ino::TAM_HI, (t >> 32) as u32);
    }
    /// `i_blocks` en unidades de 512 bytes, o en bloques del volumen si el
    /// nodo trae la bandera de archivo enorme.
    pub fn bloques_crudo(&self, huge: bool) -> u64 {
        let lo = l32(&self.b, ino::BLOQUES_LO) as u64;
        if huge {
            lo | ((l16(&self.b, ino::BLOQUES_HI) as u64) << 32)
        } else {
            lo
        }
    }
    pub fn poner_bloques_crudo(&mut self, n: u64, huge: bool) {
        e32(&mut self.b, ino::BLOQUES_LO, n as u32);
        if huge {
            e16(&mut self.b, ino::BLOQUES_HI, (n >> 32) as u16);
        }
    }
    pub fn acl(&self, es64: bool) -> u64 {
        let lo = l32(&self.b, ino::ACL_LO) as u64;
        if es64 {
            lo | ((l16(&self.b, ino::ACL_HI) as u64) << 32)
        } else {
            lo
        }
    }
    pub fn poner_acl(&mut self, b: u64) {
        e32(&mut self.b, ino::ACL_LO, b as u32);
        e16(&mut self.b, ino::ACL_HI, (b >> 32) as u16);
    }
    pub fn acceso(&self) -> Tiempo {
        let ex = if self.extra_cubre(ino::ACCESO_EXTRA) { Some(ino::ACCESO_EXTRA) } else { None };
        tiempo_leer(&self.b, ino::ACCESO, ex)
    }
    pub fn modificacion(&self) -> Tiempo {
        let ex = if self.extra_cubre(ino::MODIFICACION_EXTRA) { Some(ino::MODIFICACION_EXTRA) } else { None };
        tiempo_leer(&self.b, ino::MODIFICACION, ex)
    }
    pub fn cambio(&self) -> Tiempo {
        let ex = if self.extra_cubre(ino::CAMBIO_EXTRA) { Some(ino::CAMBIO_EXTRA) } else { None };
        tiempo_leer(&self.b, ino::CAMBIO, ex)
    }
    pub fn tiene_creacion(&self) -> bool {
        self.extra_cubre(ino::CREACION_EXTRA)
    }
    pub fn creacion(&self) -> Option<Tiempo> {
        if self.tiene_creacion() {
            Some(tiempo_leer(&self.b, ino::CREACION, Some(ino::CREACION_EXTRA)))
        } else {
            None
        }
    }
    pub fn poner_acceso(&mut self, t: Tiempo) {
        let ex = if self.extra_cubre(ino::ACCESO_EXTRA) { Some(ino::ACCESO_EXTRA) } else { None };
        tiempo_escribir(&mut self.b, ino::ACCESO, ex, t)
    }
    pub fn poner_modificacion(&mut self, t: Tiempo) {
        let ex = if self.extra_cubre(ino::MODIFICACION_EXTRA) { Some(ino::MODIFICACION_EXTRA) } else { None };
        tiempo_escribir(&mut self.b, ino::MODIFICACION, ex, t)
    }
    pub fn poner_cambio(&mut self, t: Tiempo) {
        let ex = if self.extra_cubre(ino::CAMBIO_EXTRA) { Some(ino::CAMBIO_EXTRA) } else { None };
        tiempo_escribir(&mut self.b, ino::CAMBIO, ex, t)
    }
    pub fn poner_creacion(&mut self, t: Tiempo) {
        if self.tiene_creacion() {
            tiempo_escribir(&mut self.b, ino::CREACION, Some(ino::CREACION_EXTRA), t)
        }
    }
}

// ---------------------------------------------------------------------------
// Extents
// ---------------------------------------------------------------------------

pub const MAGIA_EXTENTS: u16 = 0xF30A;
pub const TAM_ENTRADA_EXTENT: usize = 12;
pub const TAM_ENCABEZADO_EXTENT: usize = 12;
/// Largo máximo de un extent inicializado; uno sin inicializar mide hasta
/// este valor menos uno.
pub const MAX_LARGO_EXTENT: u32 = 32768;

// ---------------------------------------------------------------------------
// Atributos extendidos
// ---------------------------------------------------------------------------

pub const MAGIA_ATRIBUTOS: u32 = 0xEA02_0000;

// ---------------------------------------------------------------------------
// Utilidades
// ---------------------------------------------------------------------------

/// Cuántos bytes ocupa una entrada de directorio con un nombre de `n` bytes.
pub fn largo_entrada(n: usize) -> usize {
    (8 + n + 3) & !3
}
