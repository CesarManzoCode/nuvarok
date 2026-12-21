//! Constantes del formato NTFS y el daño que se encuentra al leerlo.

/// Un daño encontrado al leer una estructura del volumen: qué regla no se
/// cumple, qué se esperaba y qué había (D-035). Quien lo recibe le agrega dónde
/// estaba (registro, bloque) antes de mostrarlo.
#[derive(Clone, Copy, Debug)]
pub struct Dano {
    pub texto: &'static str,
    pub esperaba: u64,
    pub encontro: u64,
}

pub const fn dano(texto: &'static str, esperaba: u64, encontro: u64) -> Dano {
    Dano { texto, esperaba, encontro }
}

// Tipos de atributo.
pub const TIPO_INFO_ESTANDAR: u32 = 0x10;
pub const TIPO_LISTA: u32 = 0x20;
pub const TIPO_NOMBRE: u32 = 0x30;
pub const TIPO_ID_OBJETO: u32 = 0x40;
pub const TIPO_NOMBRE_VOLUMEN: u32 = 0x60;
pub const TIPO_INFO_VOLUMEN: u32 = 0x70;
pub const TIPO_DATOS: u32 = 0x80;
pub const TIPO_RAIZ_INDICE: u32 = 0x90;
pub const TIPO_ASIGNACION_INDICE: u32 = 0xA0;
pub const TIPO_MAPA_BITS: u32 = 0xB0;
pub const TIPO_REANALISIS: u32 = 0xC0;
pub const FIN_DE_ATRIBUTOS: u32 = 0xFFFF_FFFF;

// Banderas de un atributo.
pub const ATR_COMPRIMIDO: u16 = 0x0001;
pub const ATR_CIFRADO: u16 = 0x4000;
pub const ATR_DISPERSO: u16 = 0x8000;

// Banderas de un registro de la MFT.
pub const REG_EN_USO: u16 = 0x0001;
pub const REG_DIRECTORIO: u16 = 0x0002;
/// Registro de un índice de vista (`$Secure`, `$ObjId`, `$Reparse`): no es un directorio.
pub const REG_VISTA: u16 = 0x0008;

// Atributos de archivo (`$STANDARD_INFORMATION` y `$FILE_NAME`).
pub const ARCH_SOLO_LECTURA: u32 = 0x0001;
pub const ARCH_OCULTO: u32 = 0x0002;
pub const ARCH_SISTEMA: u32 = 0x0004;
pub const ARCH_ARCHIVO: u32 = 0x0020;
pub const ARCH_DISPERSO: u32 = 0x0200;
pub const ARCH_REANALISIS: u32 = 0x0400;
pub const ARCH_COMPRIMIDO: u32 = 0x0800;
pub const ARCH_CIFRADO: u32 = 0x4000;
/// Solo en `$FILE_NAME` y en las entradas de índice: el nodo es un directorio.
pub const ARCH_DIRECTORIO_INDICE: u32 = 0x1000_0000;
/// El archivo tiene un índice de vista (no de nombres).
pub const ARCH_VISTA_INDICE: u32 = 0x2000_0000;

// Espacios de nombres de `$FILE_NAME`.
pub const ESPACIO_POSIX: u8 = 0;
pub const ESPACIO_WIN32: u8 = 1;
pub const ESPACIO_DOS: u8 = 2;
pub const ESPACIO_WIN32_Y_DOS: u8 = 3;

// Banderas de `$VOLUME_INFORMATION`.
pub const VOL_SUCIO: u16 = 0x0001;
pub const VOL_REDIMENSIONAR_LOG: u16 = 0x0002;
pub const VOL_ACTUALIZAR_AL_MONTAR: u16 = 0x0004;
pub const VOL_MONTADO_EN_NT4: u16 = 0x0008;
pub const VOL_DIARIO_USN_BORRANDO: u16 = 0x0010;
pub const VOL_REPARAR_IDS: u16 = 0x0020;
pub const VOL_MODIFICADO_POR_CHKDSK: u16 = 0x8000;

// Registros de sistema de la MFT.
pub const REG_MFT: u64 = 0;
pub const REG_ESPEJO: u64 = 1;
pub const REG_LOG: u64 = 2;
pub const REG_VOLUMEN: u64 = 3;
pub const REG_ATTRDEF: u64 = 4;
pub const REG_RAIZ: u64 = 5;
pub const REG_BITMAP: u64 = 6;
pub const REG_ARRANQUE: u64 = 7;
pub const REG_MALOS: u64 = 8;
pub const REG_SEGURO: u64 = 9;
pub const REG_MAYUSCULAS: u64 = 10;
pub const REG_EXTENDIDO: u64 = 11;
/// Primer registro que puede tener un archivo de usuario.
pub const REG_PRIMER_USUARIO: u64 = 24;

// Colaciones de índice.
pub const COLACION_NOMBRE: u32 = 0x01;
pub const COLACION_ENTERO: u32 = 0x10;
pub const COLACION_HASH_SEGURIDAD: u32 = 0x12;
pub const COLACION_ENTEROS: u32 = 0x13;

// Etiquetas de punto de reanálisis.
pub const REANALISIS_SIMBOLICO: u32 = 0xA000_000C;
pub const REANALISIS_UNION: u32 = 0xA000_0003;

/// Registro de archivo: dónde empiezan los atributos (con la matriz de
/// actualización de un registro de 1024 bytes).
pub const TAM_SECTOR_PROTEGIDO: usize = 512;

/// Nombre `$I30` del índice de nombres de un directorio, en UTF-16.
pub const NOMBRE_I30: [u16; 4] = [b'$' as u16, b'I' as u16, b'3' as u16, b'0' as u16];

/// Las unidades UTF-16 de un nombre ASCII.
pub fn unidades_ascii(s: &str) -> alloc::vec::Vec<u16> {
    s.bytes().map(|b| b as u16).collect()
}
