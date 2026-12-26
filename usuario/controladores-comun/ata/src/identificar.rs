//! ATA: las órdenes que usa el manejador, el FIS de registro que las lleva y
//! la lectura de los 512 bytes de IDENTIFY DEVICE.
//!
//! Todo es puro (sin llamadas al núcleo): se arma y se interpreta a partir de
//! bytes, igual para el servicio y para quien quiera leer un IDENTIFY ya
//! pedido (`Cliente::identificar`).
//!
//! Referencias: ATA/ATAPI Command Set (ACS-3/4), palabras de IDENTIFY DEVICE y
//! orden de las palabras de texto; Serial ATA, FIS de registro de anfitrión a
//! dispositivo (tipo 0x27). Ver `docs/investigacion/externa/I-026.md`.

use alloc::string::String;

/// Órdenes ATA que usa el manejador.
pub mod orden {
    /// IDENTIFY DEVICE: 512 bytes de datos hacia el anfitrión.
    pub const IDENTIFICAR: u8 = 0xEC;
    /// READ DMA EXT (LBA de 48 bits, sin cola).
    pub const LEER_DMA_EXT: u8 = 0x25;
    /// WRITE DMA EXT.
    pub const ESCRIBIR_DMA_EXT: u8 = 0x35;
    /// WRITE DMA FUA EXT: no vuelve hasta que lo escrito está en el medio.
    pub const ESCRIBIR_DMA_FUA_EXT: u8 = 0x3D;
    /// READ FPDMA QUEUED (NCQ).
    pub const LEER_FPDMA: u8 = 0x60;
    /// WRITE FPDMA QUEUED (NCQ).
    pub const ESCRIBIR_FPDMA: u8 = 0x61;
    /// FLUSH CACHE EXT: lleva la caché de escritura del disco al medio.
    pub const VACIAR_CACHE_EXT: u8 = 0xEA;
    /// Las de un disco sin direcciones de 48 bits: READ DMA, WRITE DMA y FLUSH CACHE.
    pub const LEER_DMA: u8 = 0xC8;
    pub const ESCRIBIR_DMA: u8 = 0xCA;
    pub const VACIAR_CACHE: u8 = 0xE7;
}

/// Largo del FIS de registro de anfitrión a dispositivo, en bytes.
pub const LARGO_FIS: usize = 20;
/// Largo de los datos de IDENTIFY DEVICE.
pub const LARGO_IDENTIFICAR: usize = 512;

/// FIS de registro de anfitrión a dispositivo (tipo 0x27) para una orden
/// ATA de 48 bits.
///
/// - Con `ncq` (órdenes `*_FPDMA`): el número de sectores va en las palabras
///   de características (bytes 3 y 11) y la etiqueta en el byte 12 (bits
///   7:3); `forzar` pone FUA (bit 7 del byte de dispositivo).
/// - Sin `ncq`: el número de sectores va en el campo de cuenta (bytes 12 y
///   13); 0 significa 65536.
///
/// `sectores` es el número real (1..=65536).
pub fn fis_registro(orden: u8, lba: u64, sectores: u32, ncq: bool, etiqueta: u8, forzar: bool) -> [u8; LARGO_FIS] {
    let mut f = [0u8; LARGO_FIS];
    f[0] = 0x27;
    f[1] = 0x80; // bit 7: es una orden (C)
    f[2] = orden;
    f[4] = lba as u8;
    f[5] = (lba >> 8) as u8;
    f[6] = (lba >> 16) as u8;
    f[7] = 0x40 | if ncq && forzar { 0x80 } else { 0 }; // LBA
    f[8] = (lba >> 24) as u8;
    f[9] = (lba >> 32) as u8;
    f[10] = (lba >> 40) as u8;
    let cuenta = (sectores & 0xFFFF) as u16; // 65536 → 0
    if ncq {
        f[3] = cuenta as u8;
        f[11] = (cuenta >> 8) as u8;
        f[12] = (etiqueta & 0x1F) << 3;
    } else {
        f[12] = cuenta as u8;
        f[13] = (cuenta >> 8) as u8;
    }
    f
}

/// FIS de una orden sin dirección ni cuenta (IDENTIFY, FLUSH CACHE EXT).
pub fn fis_sin_datos(orden: u8) -> [u8; LARGO_FIS] {
    let mut f = [0u8; LARGO_FIS];
    f[0] = 0x27;
    f[1] = 0x80;
    f[2] = orden;
    f[7] = 0x40;
    f
}

/// Por qué no se pudo leer un IDENTIFY DEVICE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorIdentificacion {
    /// Faltan bytes (se necesitan 512).
    Corto,
    /// La firma de la palabra 255 es 0xA5 pero la suma de los 512 bytes no da
    /// 0 (módulo 256).
    SumaMala { calculada: u8 },
    /// Es un aparato ATAPI (palabra 0, bit 15): no se maneja.
    Atapi,
    /// No admite direcciones de 48 bits (palabra 83, bit 10): las órdenes que
    /// usa el manejador son todas EXT.
    SinLba48,
    /// Dice tener cero sectores o un tamaño de sector que no es potencia de
    /// dos de al menos 512.
    Incoherente(&'static str),
}

/// Lo que dice IDENTIFY DEVICE, ya interpretado.
#[derive(Clone, Debug)]
pub struct Identificacion {
    pub modelo: String,
    pub serie: String,
    pub firmware: String,
    /// Sectores lógicos (palabras 100 a 103).
    pub sectores: u64,
    /// Bytes de un sector lógico.
    pub tamano_logico: u32,
    /// Bytes de un sector físico.
    pub tamano_fisico: u32,
    /// Sectores lógicos de desfase del primer sector físico alineado
    /// (palabra 209).
    pub alineacion: u32,
    /// Cola NCQ admitida (palabra 76, bit 8).
    pub ncq: bool,
    /// Profundidad de la cola NCQ (palabra 75), 1 si no hay NCQ.
    pub profundidad: u32,
    /// DATA SET MANAGEMENT / TRIM (palabra 169, bit 0).
    pub trim: bool,
    /// Los datos recortados leen cero (palabra 69, bit 5).
    pub recorte_da_ceros: bool,
    /// Los datos recortados son determinados (palabra 69, bit 14).
    pub recorte_determinado: bool,
    /// Admite direcciones de 48 bits; si no, solo las órdenes de 28.
    pub lba48: bool,
    /// FLUSH CACHE EXT (palabra 83, bit 13).
    pub vaciar_ext: bool,
    /// Caché de escritura admitida y activa (palabras 82 y 85, bit 5).
    pub cache_escritura: bool,
    /// Lectura anticipada activa (palabra 85, bit 6).
    pub cache_lectura: bool,
    /// Revoluciones por minuto; 1 = no rotatorio (SSD); 0 = no lo dice.
    pub rotacion: u32,
    /// Versión mayor de ATA que declara (palabra 80), 0 si no la dice.
    pub version_ata: u32,
    /// Velocidad más alta que declara el disco, en Mb/s (1500, 3000, 6000), 0
    /// si no la dice (palabra 76).
    pub velocidad: u32,
    /// Palabra 128: bit 0 seguridad admitida, 1 activa, 2 bloqueada, 3
    /// congelada.
    pub seguridad: u16,
    /// La palabra 255 traía firma y suma, y la suma estaba bien.
    pub suma_comprobada: bool,
}

/// La palabra `n` de una respuesta de 512 bytes.
pub fn palabra(datos: &[u8], n: usize) -> u16 {
    u16::from_le_bytes([datos[2 * n], datos[2 * n + 1]])
}

/// Texto ATA de las palabras `[desde, hasta)`: dos caracteres por palabra, el
/// primero en el byte alto; sin espacios ni ceros a los lados.
pub fn texto_ata(datos: &[u8], desde: usize, hasta: usize) -> String {
    let mut s = String::new();
    for n in desde..hasta {
        for b in palabra(datos, n).to_be_bytes() {
            s.push(if (0x20..0x7F).contains(&b) { b as char } else { ' ' });
        }
    }
    String::from(s.trim())
}

/// Interpreta los 512 bytes de IDENTIFY DEVICE de un disco con direcciones de 48 bits.
pub fn interpretar(datos: &[u8]) -> Result<Identificacion, ErrorIdentificacion> {
    interpretar_con(datos, false)
}

/// Como `interpretar`, también para uno que solo tiene direcciones de 28 bits.
pub fn interpretar_cualquiera(datos: &[u8]) -> Result<Identificacion, ErrorIdentificacion> {
    interpretar_con(datos, true)
}

fn interpretar_con(datos: &[u8], sin_lba48: bool) -> Result<Identificacion, ErrorIdentificacion> {
    if datos.len() < LARGO_IDENTIFICAR {
        return Err(ErrorIdentificacion::Corto);
    }
    let datos = &datos[..LARGO_IDENTIFICAR];
    // Palabra 255: firma 0xA5 en el byte bajo y, en el alto, el complemento a
    // dos de la suma de los otros 511 bytes.
    let mut suma_comprobada = false;
    if datos[510] == 0xA5 {
        let suma = datos.iter().fold(0u8, |a, &b| a.wrapping_add(b));
        if suma != 0 {
            return Err(ErrorIdentificacion::SumaMala { calculada: suma });
        }
        suma_comprobada = true;
    }
    let p0 = palabra(datos, 0);
    if p0 & 0x8000 != 0 {
        return Err(ErrorIdentificacion::Atapi);
    }
    let p83 = palabra(datos, 83);
    let valida_83 = p83 & 0xC000 == 0x4000;
    let lba48 = valida_83 && p83 & (1 << 10) != 0;
    if !lba48 && !sin_lba48 {
        return Err(ErrorIdentificacion::SinLba48);
    }
    let sectores = if lba48 {
        u64::from(palabra(datos, 100))
            | u64::from(palabra(datos, 101)) << 16
            | u64::from(palabra(datos, 102)) << 32
            | u64::from(palabra(datos, 103)) << 48
    } else {
        u64::from(palabra(datos, 60)) | u64::from(palabra(datos, 61)) << 16
    };
    if sectores == 0 && !lba48 {
        return Err(ErrorIdentificacion::Incoherente("no tiene direcciones LBA (palabras 60 y 61 en cero)"));
    }
    if sectores == 0 {
        return Err(ErrorIdentificacion::Incoherente("la capacidad (palabras 100 a 103) es cero"));
    }
    let mut tamano_logico = 512u32;
    let mut tamano_fisico = 512u32;
    let p106 = palabra(datos, 106);
    if p106 & 0xC000 == 0x4000 {
        if p106 & (1 << 12) != 0 {
            let palabras = u32::from(palabra(datos, 117)) | u32::from(palabra(datos, 118)) << 16;
            tamano_logico = palabras.saturating_mul(2);
        }
        tamano_fisico = tamano_logico;
        if p106 & (1 << 13) != 0 {
            let potencia = u32::from(p106 & 0xF);
            tamano_fisico = tamano_logico.checked_shl(potencia).unwrap_or(tamano_logico);
        }
    }
    if tamano_logico < 512 || !tamano_logico.is_power_of_two() {
        return Err(ErrorIdentificacion::Incoherente("el tamaño de sector lógico no es potencia de dos de al menos 512"));
    }
    let p209 = palabra(datos, 209);
    let alineacion = if p209 & 0xC000 == 0x4000 { u32::from(p209 & 0x3FFF) } else { 0 };

    let p76 = palabra(datos, 76);
    let sata = p76 != 0 && p76 != 0xFFFF;
    let ncq = sata && p76 & (1 << 8) != 0;
    let profundidad = if ncq { u32::from(palabra(datos, 75) & 0x1F) + 1 } else { 1 };
    let velocidad = if !sata {
        0
    } else if p76 & (1 << 3) != 0 {
        6000
    } else if p76 & (1 << 2) != 0 {
        3000
    } else if p76 & (1 << 1) != 0 {
        1500
    } else {
        0
    };
    let p69 = palabra(datos, 69);
    let p82 = palabra(datos, 82);
    let p85 = palabra(datos, 85);
    let p80 = palabra(datos, 80);
    let version_ata = if p80 == 0 || p80 == 0xFFFF {
        0
    } else {
        (1..=15u32).rev().find(|&b| p80 & (1 << b) != 0).unwrap_or(0)
    };
    let p217 = palabra(datos, 217);
    let rotacion = if p217 == 0 || p217 == 0xFFFF { 0 } else { u32::from(p217) };
    let p169 = palabra(datos, 169);

    Ok(Identificacion {
        modelo: texto_ata(datos, 27, 47),
        serie: texto_ata(datos, 10, 20),
        firmware: texto_ata(datos, 23, 27),
        sectores,
        tamano_logico,
        tamano_fisico,
        alineacion,
        ncq,
        profundidad,
        trim: p169 & 1 != 0,
        recorte_da_ceros: p69 & (1 << 5) != 0,
        recorte_determinado: p69 & (1 << 14) != 0,
        lba48,
        vaciar_ext: p83 & (1 << 13) != 0,
        cache_escritura: p82 & (1 << 5) != 0 && p85 & (1 << 5) != 0,
        cache_lectura: p82 & (1 << 6) != 0 && p85 & (1 << 6) != 0,
        rotacion,
        version_ata,
        velocidad,
        seguridad: palabra(datos, 128),
        suma_comprobada,
    })
}
