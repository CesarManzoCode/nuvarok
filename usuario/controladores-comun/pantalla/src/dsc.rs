//! La compresión del cable (VESA DSC 1.1 y 1.2): qué admite el monitor, los
//! parámetros de un modo y el paquete (PPS) con que se le dicen. El compresor
//! de la gráfica lo programa cada módulo con estos mismos números. Fuentes: I-073.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

mod tablas;

const TRAMOS: usize = 15;
/// Lo que la norma deja fijo y el compresor también tiene que saber.
pub const MODELO: u32 = 8192;
pub const FACTOR_DE_BORDE: u8 = 6;
pub const DESVIO_OBJETIVO: u8 = 3;
/// Puntos de cada grupo que se comprime junto.
const GRUPO: u32 = 3;
const UMBRALES: [u16; TRAMOS - 1] = [896, 1792, 2688, 3584, 4480, 5376, 6272, 6720, 7168, 7616, 7744, 7872, 8000, 8064];

/// Cómo entran los píxeles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Rgb,
    Ycc444,
    /// 4:2:2 y 4:2:0 sin pasarlos a 4:4:4; solo desde 1.2.
    Ycc422,
    Ycc420,
}

/// Lo que admite el descompresor de un monitor (0x060 a 0x06f de su DPCD).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Admite {
    pub mayor: u8,
    pub menor: u8,
    pub memoria_bytes: u32,
    /// Cortes por línea que sabe hacer, de menos a más.
    pub cortes: Vec<u8>,
    /// Bits de cada color en su memoria de línea.
    pub linea_bits: u8,
    pub prediccion: bool,
    /// Bits por píxel máximos, en dieciseisavos; 0 si no lo dice.
    pub bpp_16_maximo: u16,
    /// El paso con que se pueden pedir, en dieciseisavos.
    pub bpp_16_paso: u16,
    colores: u8,
    profundidades: u8,
    pub corte_ancho_maximo: u32,
}

impl Admite {
    pub fn leer(v: &[u8; 16]) -> Option<Admite> {
        if v[0] & 1 == 0 {
            return None;
        }
        let bloque: u32 = match v[2] & 3 {
            0 => 1,
            1 => 4,
            2 => 16,
            _ => 64,
        };
        let mut cortes = Vec::new();
        for (bit, n) in [(0, 1), (1, 2), (3, 4), (4, 6), (5, 8), (6, 10), (7, 12)] {
            if v[4] & 1 << bit != 0 {
                cortes.push(n);
            }
        }
        for (bit, n) in [(0, 16), (1, 20), (2, 24)] {
            if v[0xd] & 1 << bit != 0 {
                cortes.push(n);
            }
        }
        Some(Admite {
            mayor: v[1] & 0xf,
            menor: v[1] >> 4,
            memoria_bytes: bloque * 1024 * (u32::from(v[3]) + 1),
            cortes,
            linea_bits: match v[5] & 0xf {
                8 => 8,
                n @ 0..=7 => 9 + n,
                _ => 0,
            },
            prediccion: v[6] & 1 != 0,
            bpp_16_maximo: u16::from(v[7]) | u16::from(v[8] & 3) << 8,
            bpp_16_paso: 1 << (v[0xf] & 7).min(4),
            colores: v[9],
            profundidades: v[0xa],
            corte_ancho_maximo: u32::from(v[0xc]) * 320,
        })
    }

    fn color(&self, c: Color) -> bool {
        let bit = match c {
            Color::Rgb => 0,
            Color::Ycc444 => 1,
            Color::Ycc422 => 3,
            Color::Ycc420 => 4,
        };
        self.colores & 1 << bit != 0
    }

    /// 8 bits los admite todo descompresor.
    fn profundidad(&self, bits: u8) -> bool {
        match bits {
            8 => true,
            10 => self.profundidades & 1 << 2 != 0,
            12 => self.profundidades & 1 << 3 != 0,
            _ => false,
        }
    }
}

/// Qué se quiere comprimir.
#[derive(Clone, Copy, Debug)]
pub struct Pedido {
    pub ancho: u32,
    pub alto: u32,
    pub color: Color,
    /// Bits por color de lo que entra.
    pub bits: u8,
    /// Bits por píxel de lo que sale, en dieciseisavos. Las tablas de la norma
    /// son para 6, 8, 10, 12 y 15 (la mitad del promedio en 4:2:2 y 4:2:0).
    pub bpp_16: u16,
    pub cortes: u8,
    /// Líneas de cada corte.
    pub corte_alto: u32,
}

/// Los parámetros de un flujo comprimido, con los nombres de la norma traducidos.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parametros {
    pub mayor: u8,
    pub menor: u8,
    pub color: Color,
    pub bits: u8,
    pub linea_bits: u8,
    pub bpp_16: u16,
    pub prediccion: bool,
    pub ancho: u16,
    pub alto: u16,
    pub corte_ancho: u16,
    pub corte_alto: u16,
    /// Bytes de un corte en cada línea.
    pub trozo: u16,
    pub retraso_inicial: u16,
    pub retraso_descompresor: u16,
    pub escala_inicial: u8,
    pub escala_sube: u16,
    pub escala_baja: u16,
    pub primera_linea: u8,
    pub otras_lineas: u16,
    /// Solo en 4:2:0: el margen de la segunda línea, el de las demás y su ajuste.
    pub segunda_linea: (u8, u16, u16),
    pub corte_desvio: u16,
    pub desplazamiento_inicial: u16,
    pub desplazamiento_final: u16,
    pub plano_minimo: u8,
    pub plano_maximo: u8,
    pub limite_cuantizador: u8,
    /// Ya divididos entre 64.
    pub umbrales: [u8; TRAMOS - 1],
    /// Mínimo, máximo y desplazamiento de cada tramo.
    pub tramos: [(u8, u8, i8); TRAMOS],
    /// Bits que puede acumular el modelo: la memoria del monitor tiene que tenerlos.
    pub memoria_bits: u32,
}

fn invalido(texto: alloc::string::String) -> Fallo {
    Fallo::nuevo(Causa::NoSoportado, format!("DSC: {}", texto))
}

fn corto(que: &str, valor: u64) -> Result<u16, Fallo> {
    u16::try_from(valor).map_err(|_| invalido(format!("{} da {}, que no cabe en 16 bits", que, valor)))
}

/// Los parámetros de `pedido` para ese monitor, o por qué no se puede.
pub fn parametros(m: &Admite, p: &Pedido) -> Result<Parametros, Fallo> {
    let nativo = matches!(p.color, Color::Ycc422 | Color::Ycc420);
    let desde_12 = m.mayor > 1 || m.menor >= 2;
    if !m.color(p.color) || nativo && !desde_12 || !m.profundidad(p.bits) {
        return Err(invalido(format!("el monitor (DSC {}.{}) no descomprime {:?} de {} bits", m.mayor, m.menor, p.color, p.bits)));
    }
    if !m.cortes.contains(&p.cortes) || p.cortes == 0 || p.corte_alto == 0 || p.ancho == 0 {
        return Err(invalido(format!("{} cortes por línea; el monitor hace {:?}", p.cortes, m.cortes)));
    }
    if p.alto % p.corte_alto != 0 {
        return Err(invalido(format!("cortes de {} líneas en {} de alto: tienen que ser enteros", p.corte_alto, p.alto)));
    }
    let corte_ancho = p.ancho.div_ceil(u32::from(p.cortes));
    if m.corte_ancho_maximo != 0 && corte_ancho > m.corte_ancho_maximo {
        return Err(invalido(format!("cortes de {} puntos; el monitor llega a {}", corte_ancho, m.corte_ancho_maximo)));
    }
    if m.bpp_16_maximo != 0 && p.bpp_16 > m.bpp_16_maximo || p.bpp_16 % m.bpp_16_paso != 0 {
        return Err(invalido(format!("{}/16 bits por píxel; el monitor llega a {}", p.bpp_16, m.bpp_16_maximo)));
    }

    // 4:2:2 y 4:2:0 usan los números de 4:4:4 con la tasa que les corresponde.
    let bpp = p.bpp_16 / 16;
    let equivalente = match (p.color, bpp) {
        _ if p.bpp_16 % 16 != 0 => None,
        (Color::Rgb | Color::Ycc444, n) => Some(n),
        (Color::Ycc422, 6) | (Color::Ycc420, 4) => Some(8),
        (Color::Ycc422, 7) | (Color::Ycc420, 5) => Some(10),
        (Color::Ycc422, 8) | (Color::Ycc420, 6) => Some(12),
        (Color::Ycc422, 10) | (Color::Ycc420, 8) => Some(15),
        _ => None,
    };
    let tabla = if desde_12 { &tablas::NORMA_1_2 } else { &tablas::NORMA_1_1 };
    let fila = tabla.iter().find(|f| Some(f.bpp) == equivalente);
    let encontrada = fila.and_then(|f| f.cuantizadores.iter().find(|q| q.0 == p.bits).map(|q| (f, q)));
    let Some((fila, (_, minimos, maximos))) = encontrada else {
        return Err(invalido(format!("la norma no da parámetros para {:?} de {} bits a {}/16 por píxel", p.color, p.bits, p.bpp_16)));
    };
    let mut tramos: [(u8, u8, i8); TRAMOS] = core::array::from_fn(|i| (minimos[i], maximos[i], fila.desplazamientos[i]));
    let mut primera_linea = fila.primera_linea;
    let mut retraso_inicial = fila.retraso_inicial;
    match (p.color, bpp, p.bits) {
        (Color::Ycc422, 6, _) => primera_linea = 15,
        (Color::Ycc420, 6, 8) => tramos[TRAMOS - 1].1 = 12,
        (Color::Ycc420, 8, _) => retraso_inicial = 256,
        _ => {}
    }

    let bpp_16 = u64::from(p.bpp_16);
    let bits = u32::from(p.bits);
    let puntos = if nativo { corte_ancho / 2 } else { corte_ancho };
    let grupos = u64::from(puntos.div_ceil(GRUPO));
    let trozo = (u64::from(puntos) * bpp_16).div_ceil(8 * 16);
    let palabra = if bits <= 10 { 48u32 } else { 64 };
    let mut extra = match p.color {
        Color::Rgb => 3 * (palabra + (4 * bits + 4) - 2),
        Color::Ycc422 => 4 * palabra + (4 * bits + 4) + 3 * (4 * bits) - 2,
        _ => 3 * palabra + (4 * bits + 4) + 2 * (4 * bits) - 2,
    };
    let bits_corte = 8 * trozo * u64::from(p.corte_alto);
    while extra > 0 && bits_corte.saturating_sub(u64::from(extra)) % u64::from(palabra) != 0 {
        extra -= 1;
    }

    let inicial = u32::from(fila.desplazamiento_inicial);
    // 8 es una escala de 1.
    let mut escala = u64::from(8 * MODELO / (MODELO - inicial));
    if grupos < escala.saturating_sub(8) {
        escala = grupos + 8;
    }
    let escala_baja = if escala > 8 { (grupos / (escala - 8)).min(4095) } else { 4095 };
    let enviados = (u64::from(retraso_inicial) * bpp_16 + 8) / 16;
    let final_ = (u64::from(MODELO) + u64::from(extra)).saturating_sub(enviados);
    if final_ >= u64::from(MODELO) {
        return Err(invalido(format!("el desplazamiento final da {}, y tiene que ser menor que {}", final_, MODELO)));
    }
    let escala_final = u64::from(MODELO) * 8 / (u64::from(MODELO) - final_);
    let otras_lineas = match p.corte_alto {
        1 => 0,
        n => (u64::from(primera_linea) << 11).div_ceil(u64::from(n - 1)),
    };
    let segunda_linea = match (p.color, p.corte_alto) {
        (Color::Ycc420, 1) => (0, 0, 512),
        (Color::Ycc420, n) => {
            let margen = if n >= 8 { 12 } else { 2 * (n - 1) };
            (margen as u8, corto("el ajuste de la segunda línea", (u64::from(margen) << 11).div_ceil(u64::from(n - 1)))?, 512)
        }
        _ => (0, 0, 0),
    };
    let grupos_corte = (grupos * u64::from(p.corte_alto)).max(1);
    let corte_desvio = (u64::from(MODELO - inicial + extra) << 11).div_ceil(grupos_corte);
    let escala_sube = if escala_final > 9 {
        (final_ << 11) / ((otras_lineas + corte_desvio) * (escala_final - 9)).max(1)
    } else {
        0
    };
    let acumula = u64::from(MODELO - inicial)
        + (u64::from(retraso_inicial) * bpp_16).div_ceil(16)
        + grupos * u64::from(primera_linea);
    let retraso_total = (acumula * 16).div_ceil(bpp_16.max(1));
    let memoria_bits = retraso_total * bpp_16 / 16;
    if memoria_bits > u64::from(m.memoria_bytes) * 8 {
        return Err(invalido(format!("hacen falta {} bits de memoria y el monitor tiene {} bytes", memoria_bits, m.memoria_bytes)));
    }

    let mut umbrales = UMBRALES.map(|u| (u >> 6) as u8);
    if p.bpp_16 == 6 << 4 {
        umbrales[12] = (7936u16 >> 6) as u8;
        umbrales[13] = (8000u16 >> 6) as u8;
    }
    let mas = 2 * (p.bits - 8);
    let seis = fila.bpp == 6;
    Ok(Parametros {
        mayor: 1,
        menor: if desde_12 { 2 } else { 1 },
        color: p.color,
        bits: p.bits,
        linea_bits: m.linea_bits.min(p.bits + 1),
        bpp_16: p.bpp_16,
        prediccion: m.prediccion,
        ancho: corto("el ancho", u64::from(p.ancho))?,
        alto: corto("el alto", u64::from(p.alto))?,
        corte_ancho: corto("el ancho del corte", u64::from(corte_ancho))?,
        corte_alto: corto("el alto del corte", u64::from(p.corte_alto))?,
        trozo: corto("el trozo", trozo)?,
        retraso_inicial,
        retraso_descompresor: corto("el retraso del descompresor", retraso_total.saturating_sub(u64::from(retraso_inicial)))?,
        escala_inicial: escala.min(255) as u8,
        escala_sube: corto("el paso de subida de la escala", escala_sube)?,
        escala_baja: escala_baja as u16,
        primera_linea,
        otras_lineas: corto("el ajuste de las líneas", otras_lineas)?,
        segunda_linea,
        corte_desvio: corto("el ajuste del corte", corte_desvio)?,
        desplazamiento_inicial: fila.desplazamiento_inicial,
        desplazamiento_final: final_ as u16,
        plano_minimo: 3 + mas,
        plano_maximo: 12 + mas + u8::from(seis),
        limite_cuantizador: 11 + mas,
        umbrales,
        tramos,
        memoria_bits: u32::try_from(memoria_bits).unwrap_or(u32::MAX),
    })
}

impl Parametros {
    /// Los 128 bytes del PPS.
    pub fn pps(&self) -> [u8; 128] {
        let mut b = [0u8; 128];
        let mut par = |lugar: usize, v: u16| b[lugar..lugar + 2].copy_from_slice(&v.to_be_bytes());
        par(6, self.alto);
        par(8, self.ancho);
        par(10, self.corte_alto);
        par(12, self.corte_ancho);
        par(14, self.trozo);
        par(16, self.retraso_inicial & 0x3ff);
        par(18, self.retraso_descompresor);
        par(22, self.escala_sube);
        par(24, self.escala_baja & 0xfff);
        par(28, self.otras_lineas);
        par(30, self.corte_desvio);
        par(32, self.desplazamiento_inicial);
        par(34, self.desplazamiento_final);
        par(38, MODELO as u16);
        par(90, self.segunda_linea.1);
        par(92, self.segunda_linea.2);
        for (i, (minimo, maximo, desvio)) in self.tramos.iter().enumerate() {
            par(58 + 2 * i, u16::from(*minimo) << 11 | u16::from(*maximo) << 6 | u16::from(*desvio as u8 & 0x3f));
        }
        b[0] = self.mayor << 4 | self.menor;
        b[3] = self.bits << 4 | self.linea_bits & 0xf;
        b[4] = (self.bpp_16 >> 8 & 3) as u8 | u8::from(self.color == Color::Rgb) << 4 | u8::from(self.prediccion) << 5;
        b[5] = self.bpp_16 as u8;
        b[21] = self.escala_inicial;
        b[27] = self.primera_linea;
        b[36] = self.plano_minimo;
        b[37] = self.plano_maximo;
        b[40] = FACTOR_DE_BORDE;
        b[41] = self.limite_cuantizador;
        b[42] = self.limite_cuantizador;
        b[43] = DESVIO_OBJETIVO | DESVIO_OBJETIVO << 4;
        b[44..58].copy_from_slice(&self.umbrales);
        b[88] = u8::from(self.color == Color::Ycc422) | u8::from(self.color == Color::Ycc420) << 1;
        b[89] = self.segunda_linea.0;
        b
    }
}

/// La cabecera del paquete secundario de DisplayPort que lleva el PPS.
pub const CABECERA_DP: [u8; 4] = [0, 0x10, 0x7f, 0];
