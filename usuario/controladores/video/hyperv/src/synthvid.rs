//! Los mensajes del video sintético. Cada uno va en un paquete del canal:
//! cabecera de tubería (tipo «datos» y largo), cabecera de video (tipo y largo
//! contándose) y el cuerpo, sin relleno.

use alloc::vec::Vec;

const TUBERIA_DATOS: u32 = 1;

pub const PEDIR_VERSION: u32 = 1;
pub const RESPUESTA_VERSION: u32 = 2;
pub const LUGAR_VRAM: u32 = 3;
pub const LUGAR_VRAM_HECHO: u32 = 4;
pub const SITUACION: u32 = 5;
pub const POSICION_PUNTERO: u32 = 7;
pub const FORMA_PUNTERO: u32 = 8;
pub const CAMBIO_DE_NECESIDADES: u32 = 9;
pub const SUCIO: u32 = 10;
pub const PEDIR_RESOLUCIONES: u32 = 13;
pub const RESPUESTA_RESOLUCIONES: u32 = 14;

/// Mayor en los 16 bits bajos y menor en los altos.
pub const VERSION_WIN10: u32 = 5 << 16 | 3;
pub const VERSION_WIN8: u32 = 2 << 16 | 3;

pub const RESOLUCIONES_MAXIMAS: u8 = 64;
pub const PUNTERO_MAXIMO: u32 = 96;

pub fn armar(tipo: u32, cuerpo: &[u8]) -> Vec<u8> {
    let largo = 8 + cuerpo.len() as u32;
    let mut d = Vec::with_capacity(8 + largo as usize);
    for v in [TUBERIA_DATOS, largo, tipo, largo] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    d.extend_from_slice(cuerpo);
    d
}

/// El tipo y el cuerpo de un paquete recibido.
pub fn abrir(datos: &[u8]) -> Option<(u32, &[u8])> {
    if palabra(datos, 0)? != TUBERIA_DATOS {
        return None;
    }
    Some((palabra(datos, 8)?, datos.get(16..)?))
}

pub fn palabra(d: &[u8], en: usize) -> Option<u32> {
    d.get(en..en.checked_add(4)?)?.try_into().ok().map(u32::from_le_bytes)
}

/// Las resoluciones que ofrece el anfitrión: EDID, la preferida y la lista.
pub struct Resoluciones {
    pub edid: [u8; 128],
    pub preferida: (u32, u32),
    pub todas: Vec<(u32, u32)>,
}

pub fn resoluciones(cuerpo: &[u8]) -> Option<Resoluciones> {
    let edid: [u8; 128] = cuerpo.get(..128)?.try_into().ok()?;
    let cuantas = usize::from(*cuerpo.get(128)?).min(usize::from(RESOLUCIONES_MAXIMAS));
    let preferida = usize::from(*cuerpo.get(129)?);
    let todas: Vec<(u32, u32)> = cuerpo
        .get(131..131 + cuantas * 4)?
        .chunks_exact(4)
        .map(|r| (u32::from(u16::from_le_bytes([r[0], r[1]])), u32::from(u16::from_le_bytes([r[2], r[3]]))))
        .collect();
    Some(Resoluciones { edid, preferida: *todas.get(preferida)?, todas })
}

/// La salida activa: desde el comienzo de la memoria de video, en 32 bits.
pub fn situacion(activa: bool, ancho: u32, alto: u32, paso: u32) -> Vec<u8> {
    let mut c = alloc::vec![0u8; 27];
    c[8] = 1;
    c[9] = u8::from(activa);
    c[14] = 32;
    for (en, v) in [(15, ancho), (19, alto), (23, paso)] {
        c[en..en + 4].copy_from_slice(&v.to_le_bytes());
    }
    armar(SITUACION, &c)
}

/// Un rectángulo que cambió; el borde derecho e inferior no entran.
pub fn sucio(x: u32, y: u32, ancho: u32, alto: u32) -> Vec<u8> {
    let mut c = alloc::vec![0u8, 1];
    for v in [x, y, x + ancho, y + alto] {
        c.extend_from_slice(&v.to_le_bytes());
    }
    armar(SUCIO, &c)
}

pub fn posicion_puntero(x: i32, y: i32) -> Vec<u8> {
    // Ocultarlo no funciona: se deja visible y con una forma transparente.
    let mut c = alloc::vec![1u8, 0];
    c.extend_from_slice(&x.to_le_bytes());
    c.extend_from_slice(&y.to_le_bytes());
    armar(POSICION_PUNTERO, &c)
}

/// La forma entera en un mensaje, en ARGB.
pub fn forma_puntero(ancho: u32, alto: u32, punta: (u32, u32), pixeles: &[u8]) -> Vec<u8> {
    let mut c = alloc::vec![0xffu8, 1];
    for v in [ancho, alto, punta.0, punta.1] {
        c.extend_from_slice(&v.to_le_bytes());
    }
    c.extend_from_slice(pixeles);
    armar(FORMA_PUNTERO, &c)
}
