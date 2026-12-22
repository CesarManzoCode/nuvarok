//! Descriptores que leen los sombreadores: búferes, texturas y muestreadores
//! de GFX9.

use alloc::format;

use crate::interfaz::{Falla, FormatoPixel, R, Superficie};

/// Lado máximo de una superficie en el motor gráfico.
pub const LADO_MAXIMO: u32 = 16384;
/// Direcciones de 48 bits.
pub const FIN_DIRECCIONES: u64 = 1 << 48;

/// Un trozo de memoria de la gráfica.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Zona {
    pub direccion: u64,
    pub largo: u64,
}

impl Zona {
    pub fn nueva(direccion: u64, largo: u64) -> Zona {
        Zona { direccion, largo }
    }

    pub fn fin(&self) -> Option<u64> {
        self.direccion.checked_add(self.largo).filter(|f| *f <= FIN_DIRECCIONES)
    }

    pub fn contiene(&self, otra: &Zona) -> bool {
        match (self.fin(), otra.fin()) {
            (Some(a), Some(b)) => otra.direccion >= self.direccion && b <= a,
            _ => false,
        }
    }

    pub fn cruza(&self, otra: &Zona) -> bool {
        match (self.fin(), otra.fin()) {
            (Some(a), Some(b)) => self.direccion < b && otra.direccion < a,
            _ => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filtro {
    /// El téxel más cercano.
    Vecino,
    Bilineal,
}

/// Qué se lee fuera de la textura.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Borde {
    Repetir,
    Espejo,
    /// El téxel del borde.
    Estirar,
}

#[derive(Clone, Copy, Debug)]
pub struct Textura {
    pub superficie: Superficie,
    pub filtro: Filtro,
    pub borde: Borde,
}

/// Comprueba que una superficie lineal es de las que el motor puede leer y
/// dibujar, y da la memoria que ocupa.
pub fn zona_de(s: &Superficie) -> R<Zona> {
    let falla = |que: &str| Err(Falla::nueva(format!("dibujo: superficie {:x?}: {}", s, que)));
    if s.ancho == 0 || s.alto == 0 || s.ancho > LADO_MAXIMO || s.alto > LADO_MAXIMO {
        return falla("lado fuera de 1 a 16384");
    }
    if s.direccion % 256 != 0 {
        return falla("la dirección no es múltiplo de 256");
    }
    if s.paso % 256 != 0 || s.paso / 4 < s.ancho || s.paso / 4 > LADO_MAXIMO {
        return falla("el paso no es múltiplo de 256, no cubre el ancho o pasa de 16384 píxeles");
    }
    let zona = Zona::nueva(s.direccion, u64::from(s.paso) * u64::from(s.alto));
    if zona.fin().is_none() {
        return falla("se sale de los 48 bits de dirección");
    }
    Ok(zona)
}

/// Descriptor de búfer. Con `paso` distinto de cero se lee por índice y lo que
/// pase del último elemento se lee como cero.
pub fn bufer(zona: Zona, paso: u32) -> R<[u32; 4]> {
    if zona.fin().is_none() || zona.direccion % 4 != 0 || paso >= 1 << 14 || paso % 4 != 0 {
        return Err(Falla::nueva(format!("dibujo: búfer {:x?} con paso {} no válido", zona, paso)));
    }
    let cuenta = if paso == 0 { zona.largo } else { zona.largo / u64::from(paso) };
    const FORMATO_32: u32 = 4;
    const NUMERO_ENTERO: u32 = 4;
    Ok([
        zona.direccion as u32,
        (zona.direccion >> 32) as u32 & 0xFFFF | paso << 16,
        u32::try_from(cuenta).unwrap_or(u32::MAX),
        // Componentes x, y, z, w en su orden.
        4 | 5 << 3 | 6 << 6 | 7 << 9 | NUMERO_ENTERO << 12 | FORMATO_32 << 15,
    ])
}

pub fn textura(s: &Superficie) -> R<[u32; 8]> {
    zona_de(s)?;
    const DATOS_8888: u32 = 10;
    const DATOS_2_10_10_10: u32 = 9;
    const COMPONENTE_UNO: u32 = 1;
    const COMPONENTE_W: u32 = 7;
    const DOS_DIMENSIONES: u32 = 9;
    let (datos, alfa) = match s.formato {
        FormatoPixel::Xrgb8888 => (DATOS_8888, COMPONENTE_UNO),
        FormatoPixel::Argb8888 => (DATOS_8888, COMPONENTE_W),
        FormatoPixel::Xrgb2101010 => (DATOS_2_10_10_10, COMPONENTE_UNO),
    };
    Ok([
        (s.direccion >> 8) as u32,
        (s.direccion >> 40) as u32 & 0xFF | datos << 20,
        (s.ancho - 1) | (s.alto - 1) << 14 | 4 << 28,
        // El azul está en el componente bajo: rojo = z, verde = y, azul = x.
        6 | 5 << 3 | 4 << 6 | alfa << 9 | DOS_DIMENSIONES << 28,
        (s.paso / 4 - 1) << 13,
        0,
        0,
        0,
    ])
}

pub fn muestreador(filtro: Filtro, borde: Borde) -> [u32; 4] {
    let b = match borde {
        Borde::Repetir => 0,
        Borde::Espejo => 1,
        Borde::Estirar => 2,
    };
    let (f, truncar) = match filtro {
        Filtro::Vecino => (0, 1 << 27),
        Filtro::Bilineal => (1, 0),
    };
    const COMPATIBLE: u32 = 1 << 31;
    const PRECISION_FILTRO: u32 = 1 << 30;
    const SIN_ANISOTROPIA: u32 = 1 << 31;
    [
        b | b << 3 | b << 6 | truncar | COMPATIBLE,
        // Un solo nivel: detalle máximo 0.
        0,
        f << 20 | f << 22 | PRECISION_FILTRO | SIN_ANISOTROPIA,
        0,
    ]
}
