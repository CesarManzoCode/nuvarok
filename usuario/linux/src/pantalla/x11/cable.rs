//! El formato del protocolo de X11 visto desde un cliente, con los bytes en
//! orden x86. Todo lo que manda el servidor se comprueba antes de usarlo: una
//! lectura que se sale de su mensaje da cero.

use alloc::vec::Vec;

/// Lo más que se acepta en una respuesta (una propiedad de 4 MiB y su cabecera).
pub const MAXIMO_RESPUESTA: usize = (4 << 20) + 64;

/// Números de las peticiones del núcleo del protocolo.
pub mod pide {
    pub const CREAR_VENTANA: u8 = 1;
    pub const ATRIBUTOS: u8 = 2;
    pub const VER_ATRIBUTOS: u8 = 3;
    pub const DESTRUIR_VENTANA: u8 = 4;
    pub const MAPEAR: u8 = 8;
    pub const DESMAPEAR: u8 = 10;
    pub const CONFIGURAR: u8 = 12;
    pub const GEOMETRIA: u8 = 14;
    pub const ARBOL: u8 = 15;
    pub const ATOMO: u8 = 16;
    pub const NOMBRE_DE_ATOMO: u8 = 17;
    pub const PONER_PROPIEDAD: u8 = 18;
    pub const PROPIEDAD: u8 = 20;
    pub const PONER_DUENO: u8 = 22;
    pub const CONVERTIR: u8 = 24;
    pub const MANDAR_SUCESO: u8 = 25;
    pub const PONER_FOCO: u8 = 42;
    pub const ABRIR_FUENTE: u8 = 45;
    pub const CURSOR_DE_GLIFO: u8 = 94;
    pub const EXTENSION: u8 = 98;
    pub const MATAR_CLIENTE: u8 = 113;
}

/// Números de los sucesos.
pub mod suceso {
    pub const FOCO_ENTRA: u8 = 9;
    pub const CREADA: u8 = 16;
    pub const DESTRUIDA: u8 = 17;
    pub const DESMAPEADA: u8 = 18;
    pub const MAPEADA: u8 = 19;
    pub const PIDE_MAPA: u8 = 20;
    pub const CAMBIO_DE_MADRE: u8 = 21;
    pub const CONFIGURADA: u8 = 22;
    pub const PIDE_CONFIGURAR: u8 = 23;
    pub const PROPIEDAD: u8 = 28;
    pub const PIDE_SELECCION: u8 = 30;
    pub const SELECCION: u8 = 31;
    pub const MENSAJE: u8 = 33;
    pub const GENERICO: u8 = 35;
}

/// Máscaras de sucesos de una ventana.
pub mod mascara {
    pub const ESTRUCTURA: u32 = 1 << 17;
    pub const HIJAS: u32 = 1 << 19;
    pub const REDIRIGIR: u32 = 1 << 20;
    pub const FOCO: u32 = 1 << 21;
    pub const PROPIEDAD: u32 = 1 << 22;
}

/// Átomos que el protocolo trae hechos.
pub mod predefinido {
    pub const ATOMO: u32 = 4;
    pub const CARDINAL: u32 = 6;
    pub const ENTERO: u32 = 19;
    pub const CADENA: u32 = 31;
    pub const VENTANA: u32 = 33;
    pub const WM_HINTS: u32 = 35;
    pub const WM_NAME: u32 = 39;
    pub const WM_NORMAL_HINTS: u32 = 40;
    pub const WM_CLASS: u32 = 67;
    pub const WM_TRANSIENT_FOR: u32 = 68;
}

/// Una petición que se está armando.
pub struct Peticion(Vec<u8>);

impl Peticion {
    pub fn nueva(codigo: u8, dato: u8) -> Peticion {
        Peticion(alloc::vec![codigo, dato, 0, 0])
    }

    pub fn u8(mut self, v: u8) -> Peticion {
        self.0.push(v);
        self
    }

    pub fn u16(mut self, v: u16) -> Peticion {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u32(mut self, v: u32) -> Peticion {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn lista(mut self, v: &[u32]) -> Peticion {
        v.iter().for_each(|x| self.0.extend_from_slice(&x.to_le_bytes()));
        self
    }

    /// Bytes con su relleno.
    pub fn bytes(mut self, v: &[u8]) -> Peticion {
        self.0.extend_from_slice(v);
        self.0.resize(self.0.len().next_multiple_of(4), 0);
        self
    }

    /// Los bytes, con el largo puesto (en palabras). Quien la arma no pasa de
    /// 256 KiB.
    pub fn cerrar(mut self) -> Vec<u8> {
        self.0.resize(self.0.len().next_multiple_of(4), 0);
        let largo = u16::try_from(self.0.len() / 4).unwrap_or(u16::MAX);
        if let Some(c) = self.0.get_mut(2..4) {
            c.copy_from_slice(&largo.to_le_bytes());
        }
        self.0
    }
}

/// Un mensaje del servidor (respuesta, error o suceso).
#[derive(Clone, Copy)]
pub struct Vista<'a>(pub &'a [u8]);

impl<'a> Vista<'a> {
    pub fn u8(&self, en: usize) -> u8 {
        self.0.get(en).copied().unwrap_or(0)
    }

    pub fn u16(&self, en: usize) -> u16 {
        u16::from_le_bytes([self.u8(en), self.u8(en.saturating_add(1))])
    }

    pub fn i16(&self, en: usize) -> i32 {
        i32::from(self.u16(en) as i16)
    }

    pub fn u32(&self, en: usize) -> u32 {
        u32::from(self.u16(en)) | u32::from(self.u16(en.saturating_add(2))) << 16
    }

    pub fn trozo(&self, desde: usize, largo: usize) -> &'a [u8] {
        desde.checked_add(largo).and_then(|hasta| self.0.get(desde..hasta)).unwrap_or(&[])
    }
}

/// Cuánto mide el primer mensaje de `b` (ya conectados); `Ok(None)` si falta
/// por llegar, `Err` si dice un largo que no se acepta.
pub fn largo_de_mensaje(b: &[u8]) -> Result<Option<usize>, ()> {
    if b.len() < 32 {
        return Ok(None);
    }
    let v = Vista(b);
    let codigo = v.u8(0);
    let largo = if codigo == 1 || codigo & 0x7f == suceso::GENERICO {
        (v.u32(4) as usize).checked_mul(4).and_then(|n| n.checked_add(32)).filter(|n| *n <= MAXIMO_RESPUESTA).ok_or(())?
    } else {
        32
    };
    Ok((b.len() >= largo).then_some(largo))
}

/// Un suceso de 32 bytes que se manda con `SendEvent`.
pub struct Suceso(pub [u8; 32]);

impl Suceso {
    pub fn nuevo(codigo: u8, detalle: u8) -> Suceso {
        let mut b = [0; 32];
        (b[0], b[1]) = (codigo, detalle);
        Suceso(b)
    }

    pub fn u16(mut self, en: usize, v: u16) -> Suceso {
        if let Some(c) = self.0.get_mut(en..en + 2) {
            c.copy_from_slice(&v.to_le_bytes());
        }
        self
    }

    pub fn u32(mut self, en: usize, v: u32) -> Suceso {
        if let Some(c) = self.0.get_mut(en..en + 4) {
            c.copy_from_slice(&v.to_le_bytes());
        }
        self
    }
}

/// Lo que dice la respuesta a la conexión.
#[derive(Clone, Copy, Debug, Default)]
pub struct Bienvenida {
    pub base: u32,
    pub mascara: u32,
    pub raiz: u32,
    pub ancho: u32,
    pub alto: u32,
}

/// El saludo de un cliente x86 sin autorización: versión 11.0.
pub fn saludo() -> Vec<u8> {
    alloc::vec![b'l', 0, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0]
}

/// La respuesta al saludo: `Ok(None)` si falta, `Err` si el servidor no acepta
/// o no se entiende.
pub fn bienvenida(b: &[u8]) -> Result<Option<(Bienvenida, usize)>, ()> {
    if b.len() < 8 {
        return Ok(None);
    }
    let v = Vista(b);
    let largo = 8 + usize::from(v.u16(6)) * 4;
    if b.len() < largo {
        return Ok(None);
    }
    let v = Vista(&b[..largo]);
    if v.u8(0) != 1 || largo < 40 {
        return Err(());
    }
    let fabricante = usize::from(v.u16(24)).next_multiple_of(4);
    let pantalla = 40 + fabricante + usize::from(v.u8(29)) * 8;
    if v.u8(28) == 0 || pantalla + 40 > largo {
        return Err(());
    }
    let r = Bienvenida {
        base: v.u32(12),
        mascara: v.u32(16),
        raiz: v.u32(pantalla),
        ancho: u32::from(v.u16(pantalla + 20)),
        alto: u32::from(v.u16(pantalla + 22)),
    };
    if r.mascara == 0 || r.raiz == 0 {
        return Err(());
    }
    Ok(Some((r, largo)))
}
