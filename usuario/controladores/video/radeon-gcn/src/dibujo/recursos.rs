//! Lo que leen los sombreadores: descriptores de búfer, textura y muestreador de
//! GCN (`SQ_BUF_RSRC`, `SQ_IMG_RSRC`, `SQ_IMG_SAMP`). Las superficies son
//! lineales.

use alloc::format;

use controlador::familias::video::cuadro::{Borde, Filtro, Zona};
use controlador::familias::video::{FormatoPixel, Superficie};
use controlador::{Causa, Fallo};

use crate::chip::Familia;

pub const LADO_MAXIMO: u32 = 16384;
/// El modo lineal alineado en la tabla de modos de mosaico, igual en los tres.
pub const MODO_LINEAL: u32 = 8;
/// `IMG_DATA_FORMAT` y `COLOR_*`: el mismo número para la textura y el color.
pub const DATOS_8888: u32 = 10;
pub const DATOS_2_10_10_10: u32 = 9;

/// Comprueba que una superficie lineal es de las que el motor puede leer y
/// dibujar, y da la memoria que ocupa.
pub fn zona_de(s: &Superficie) -> Result<Zona, Fallo> {
    let falla = |que: &str| Err(Fallo::nuevo(Causa::Argumento, format!("dibujo: superficie {s:x?}: {que}")));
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
    if zona.fin().is_none_or(|f| f > 1 << 40) {
        return falla("se sale de los 40 bits de dirección");
    }
    Ok(zona)
}

/// Descriptor de búfer. Con `paso` distinto de cero se lee por índice y lo que
/// pase del último elemento se lee como cero.
pub fn bufer(familia: Familia, zona: Zona, paso: u32) -> Result<[u32; 4], Fallo> {
    if zona.fin().is_none() || zona.direccion % 4 != 0 || paso >= 1 << 14 || paso % 4 != 0 {
        return Err(Fallo::nuevo(Causa::Argumento, format!("dibujo: búfer {zona:x?} con paso {paso} no válido")));
    }
    // Volcanic Islands y Polaris cuentan en bytes; los anteriores, en elementos.
    let cuenta = if paso == 0 || familia == Familia::Vi { zona.largo } else { zona.largo / u64::from(paso) };
    const COMPONENTES_EN_ORDEN: u32 = 4 | 5 << 3 | 6 << 6 | 7 << 9;
    const NUMERO_ENTERO: u32 = 4;
    const DATOS_32: u32 = 4;
    Ok([
        zona.direccion as u32,
        (zona.direccion >> 32) as u32 & 0xffff | paso << 16,
        u32::try_from(cuenta).unwrap_or(u32::MAX),
        COMPONENTES_EN_ORDEN | NUMERO_ENTERO << 12 | DATOS_32 << 15,
    ])
}

/// Descriptor de textura de dos dimensiones, sin niveles.
pub fn textura(s: &Superficie) -> Result<[u32; 8], Fallo> {
    zona_de(s)?;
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
        (s.direccion >> 40) as u32 & 0xff | datos << 20,
        // Ancho y alto menos uno; `PERF_MOD` 4.
        (s.ancho - 1) | (s.alto - 1) << 14 | 4 << 28,
        // El azul está en el componente bajo: rojo = z, verde = y, azul = x.
        6 | 5 << 3 | 4 << 6 | alfa << 9 | MODO_LINEAL << 20 | DOS_DIMENSIONES << 28,
        (s.paso / 4 - 1) << 13,
        0,
        0,
        0,
    ])
}

pub fn muestreador(familia: Familia, filtro: Filtro, borde: Borde) -> [u32; 4] {
    let b = match borde {
        Borde::Repetir => 0,
        Borde::Espejo => 1,
        Borde::Estirar => 2,
    };
    let (f, truncar) = match filtro {
        Filtro::Vecino => (0, 1 << 27),
        Filtro::Bilineal => (1, 0),
    };
    // `COMPAT_MODE` y `ANISO_OVERRIDE` son de Volcanic Islands en adelante.
    let (compatible, sin_anisotropia) = if familia == Familia::Vi { (1 << 31, 1 << 31) } else { (0, 0) };
    const PRECISION_FILTRO: u32 = 1 << 30;
    [
        b | b << 3 | b << 6 | truncar | compatible,
        // Un solo nivel: detalle máximo 0.
        0,
        f << 20 | f << 22 | PRECISION_FILTRO | sin_anisotropia,
        0,
    ]
}
