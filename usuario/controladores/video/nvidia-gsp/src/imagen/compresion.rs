//! La compresión del cable (DSC): lo que puede el compresor de la gráfica, la
//! elección por DisplayPort y cómo se llena cada línea del enlace con un flujo
//! comprimido. Los parámetros de la norma son los de la parte común. Fuentes:
//! I-138.

use alloc::format;

use controlador::Fallo;
use controlador::familias::video::{Codificacion, Modo};
use pantalla::dsc::{self, Admite, Color, Pedido};

use crate::datos::Datos;
use crate::imagen::pedido::Eleccion;
use crate::imagen::salida::{Entrenado, Ordenes, Via};

/// Lo más ancho que el compresor hace un corte.
const CORTE_ANCHO: u32 = 5120;

/// Lo que puede la gráfica para comprimir.
#[derive(Clone, Copy, Debug)]
pub struct Gpu {
    /// Los formatos que comprime: 1 RGB y 2 YCbCr 4:4:4.
    pub colores: u32,
    /// Puntos de su memoria de línea, que limitan el ancho de un corte.
    pub corte_ancho: u32,
    memoria_bits: u64,
    /// Cortes por línea con una cabeza.
    pub cortes: u32,
    linea_bits: u32,
    pub fec: bool,
}

impl Gpu {
    pub fn leer(o: &Ordenes) -> Result<Gpu, Fallo> {
        let r = o.dar(0x73_1369, &Datos::nuevos(0x40)).map_err(|f| f.en("qué comprime la gráfica"))?;
        if r.n8(0x24) == 0 {
            return Err(Fallo::no_soportado("la gráfica no comprime la señal (DSC)"));
        }
        let kb = r.n32(0x2c);
        Ok(Gpu {
            colores: r.n32(0x28),
            corte_ancho: if kb == 0 { CORTE_ANCHO } else { kb.saturating_mul(1024).min(CORTE_ANCHO) },
            memoria_bits: u64::from(r.n32(0x30)).saturating_mul(8 * 1024),
            cortes: r.n32(0x38),
            linea_bits: r.n32(0x3c),
            fec: r.n8(0x1d) != 0,
        })
    }
}

/// Lo que además hay que decirle al motor por HDMI.
#[derive(Clone, Copy, Debug)]
pub struct PorHdmi {
    pub activos_bytes: u32,
    pub activos_tri: u32,
    pub blanqueo_tri: u32,
    /// Dónde empieza y termina el blanqueo alargado.
    pub retraso: (u32, u32),
}

/// Un flujo comprimido ya calculado.
#[derive(Clone, Copy, Debug)]
pub struct Compresion {
    /// Bits por píxel de lo que sale, en dieciseisavos.
    pub bpp_16: u16,
    pub cortes: u8,
    pub corte_ancho: u32,
    pub bits: u8,
    pub pps: [u32; 32],
    /// `None` por DisplayPort.
    pub hdmi: Option<PorHdmi>,
}

/// Pide los parámetros a la parte común y los deja como los quiere el motor.
pub fn calcular(g: &Gpu, mut admite: Admite, m: &Modo, color: Color, bits: u8, bpp_16: u16, cortes: u8) -> Result<Compresion, Fallo> {
    if let Ok(n @ 1..) = u8::try_from(g.linea_bits) {
        admite.linea_bits = admite.linea_bits.min(n);
    }
    // Cortes de 108 líneas o más que dividan el alto justo.
    let corte_alto = (108..=m.alto).step_by(2).find(|h| m.alto % h == 0).unwrap_or(2);
    let pedido = Pedido { ancho: m.ancho, alto: m.alto, color, bits, bpp_16, cortes, corte_alto };
    let p = dsc::parametros(&admite, &pedido)?;
    if g.memoria_bits != 0 && u64::from(p.memoria_bits) > g.memoria_bits {
        return Err(Fallo::no_soportado(&format!("DSC: hacen falta {} bits de memoria en el compresor", p.memoria_bits)));
    }
    let b = p.pps();
    let pps = core::array::from_fn(|i| u32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]));
    Ok(Compresion { bpp_16, cortes, corte_ancho: u32::from(p.corte_ancho), bits, pps, hdmi: None })
}

/// Millones de puntos por segundo que descomprime cada corte (DPCD 0x06b); lo
/// que no se conoce cuenta como lo mínimo de la norma.
fn punta_mhz(codigo: u8) -> u32 {
    match codigo & 0xf {
        2 => 400,
        3 => 450,
        4 => 500,
        5 => 550,
        6 => 600,
        7 => 650,
        8 => 700,
        _ => 340,
    }
}

/// La compresión de un modo que no cabe entero en un DisplayPort, con los más
/// bits por píxel que entren.
pub fn dp(o: &Ordenes, via: &Via, interno: bool, s: &Eleccion) -> Result<Compresion, Fallo> {
    let m = &s.modo;
    let no = |que: &str| Fallo::no_soportado(&format!("{}×{} a {} kHz: no cabe en el DisplayPort y {}", m.ancho, m.alto, m.reloj_khz, que));
    let c = via.capacidades_dp(o, interno)?;
    let Some(crudo) = c.dsc else { return Err(no("el monitor no descomprime")) };
    let Some(admite) = Admite::leer(&crudo) else { return Err(no("el monitor no descomprime")) };
    let g = Gpu::leer(o)?;
    // Un monitor de afuera exige la corrección de errores para comprimir.
    if !interno && !(g.fec && c.fec) {
        return Err(no("sin corrección de errores (FEC) no se puede comprimir"));
    }
    if s.codificacion != Codificacion::Rgb || g.colores & 1 == 0 || !matches!(s.bits, 8 | 10) {
        return Err(no("solo se comprime RGB de 8 o 10 bits por color"));
    }
    let punta = punta_mhz(crudo[0xb]) * 1000;
    let ancho_maximo = match admite.corte_ancho_maximo {
        0 => g.corte_ancho,
        n => n.min(g.corte_ancho),
    };
    let cortes = [1u8, 2, 4].into_iter().find(|n| {
        let k = u32::from(*n);
        k <= g.cortes && admite.cortes.contains(n) && m.ancho.div_ceil(k) <= ancho_maximo && m.reloj_khz.div_ceil(k) <= punta
    });
    let Some(cortes) = cortes else { return Err(no("no hay un número de cortes que sirva a los dos")) };
    let mut ultimo = no("ni comprimido entra en el enlace");
    for bpp_16 in [12u16 * 16, 10 * 16, 8 * 16] {
        if !via.alcanza_dp(o, interno, m.reloj_khz, u32::from(bpp_16), true)? {
            continue;
        }
        match calcular(&g, admite.clone(), m, Color::Rgb, s.bits, bpp_16, cortes) {
            Ok(x) => return Ok(x),
            Err(f) => ultimo = f,
        }
    }
    Err(ultimo)
}

/// Símbolos de paridad que la corrección de errores mete, a lo sumo, en `x`
/// ciclos del enlace.
fn paridad(carriles: u64, x: u64) -> u64 {
    let (bloque, pares) = if carriles == 1 { (512, 12) } else { (256, 6) };
    (x % bloque).min(pares) + x / bloque * pares + pares + 1
}

/// Como `flujo` de las salidas, pero con un flujo comprimido y contando la
/// corrección de errores: cola de cada línea y símbolos libres en los dos
/// blanqueos.
pub fn flujo(m: &Modo, bpp_16: u32, t: &Entrenado, mas_margen: bool) -> Result<(u32, u32, u32), Fallo> {
    const P: i64 = 100_000;
    let no = |que: &str| Fallo::no_soportado(&format!("{}×{} a {} kHz comprimido por DisplayPort: {}", m.ancho, m.alto, m.reloj_khz, que));
    let fec = t.enlace.fec;
    let carriles = i64::from(t.enlace.carriles).max(1);
    // El reloj de símbolos, y lo que queda de él para datos.
    let reloj = i64::from(t.enlace.velocidad.simbolo_khz) * 1000;
    let datos = reloj * if fec { 970 } else { 994 } / 1000;
    let puntos = i64::from(m.reloj_khz) * 1000;
    let (bpp, ancho) = (i64::from(bpp_16), i64::from(m.ancho));
    let blanqueo = i64::from(m.h_total) - ancho;
    let todo = 8 * datos * carriles * 16;
    if puntos <= 0 || ancho <= 60 || puntos.saturating_mul(bpp) >= todo || puntos.saturating_mul(bpp) < todo / 64 {
        return Err(no("no cabe en el enlace"));
    }
    let (suma, minimo) = if mas_margen { (8, 22) } else { (2, 20) };
    let parte = (i128::from(puntos) * i128::from(bpp) * i128::from(P) / 16 / i128::from(8 * datos * carriles)) as i64;
    if parte > P {
        return Err(no("no cabe en el enlace"));
    }
    let resto = parte * 64 * (P - parte) / P;
    let w0 = 8 / carriles;
    let s = match (fec, carriles) {
        (true, 1) => 15,
        (true, _) => 10,
        (false, _) => 3 - w0,
    };
    let margen = suma + (3 * (bpp * P / (8 * carriles * 16)) + resto) / P + w0 + 3 + parte * s / P;
    if margen > ancho * bpp / (8 * carriles * 16) {
        return Err(no("la cola de la línea no alcanza"));
    }
    let margen = margen.max(minimo);

    // El blanqueo horizontal: cabeceras y los rellenos de cuatro cortes.
    let mut marcas = 3 * 8 * 4 + 2 * 8 * carriles;
    let (cortes, ancho_corte) = (4, (ancho + 3) / 4);
    let trozo = (bpp * ancho_corte + 127) / 128;
    let relleno = (trozo + carriles - 1) / carriles * carriles;
    if (trozo + 1) * cortes * puntos < datos * carriles * ancho {
        marcas += 8 * carriles + trozo * 8 - ancho_corte * bpp / 16 + cortes * 8 * (relleno - trozo);
    } else {
        marcas += cortes * 8 * carriles + cortes * (relleno * 8 - ancho_corte * bpp / 16);
    }
    let mut simbolos = (marcas + 8 * carriles - 1) / (8 * carriles) + if t.mejorado { 3 } else { 0 };
    let n = carriles as u64;
    let extra = if fec { paridad(n, simbolos.max(0) as u64) as i64 } else { 0 };
    simbolos += extra;
    let ocupado = (simbolos * puntos + reloj - 1) / reloj + 3;
    if ocupado > blanqueo {
        return Err(no("el blanqueo es demasiado corto"));
    }
    let total = (blanqueo * reloj + puntos - 1) / puntos;
    let mut h = (blanqueo - ocupado) * reloj / puntos;
    if fec {
        h += extra - paridad(n, total.max(0) as u64) as i64;
    }
    h -= 7;
    let mut v = (ancho - 3) * reloj / puntos - ((96 - h).max(0) + 36 / carriles + 3);
    if fec {
        v -= paridad(n, v.max(0) as u64) as i64;
    }
    v = (v - 3).max(0);
    // El paquete con los parámetros (PPS) tiene que caber en el blanqueo vertical.
    let falta = match carriles {
        1 => 183,
        2 => 89,
        _ => 47,
    };
    if v < falta {
        return Err(no("el PPS no cabe en el blanqueo vertical"));
    }
    Ok((margen as u32, h.max(0) as u32, v as u32))
}
