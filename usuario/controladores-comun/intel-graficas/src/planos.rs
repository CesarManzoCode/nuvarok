//! Los planos universales de una tubería, el puntero, la tabla de gama y el
//! escalador de la tubería. Un cambio de plano entra en el blanqueo en que se
//! escribe su dirección, que por eso va al final.

use controlador::fallo::Fallo;
use controlador::familias::video::{EnPantalla, Formato, Gama, MezclaPlano};

use crate::chip::Chip;
use crate::mmio::Mmio;
use crate::tiempos::tub;

const CTL: u32 = 0x70180;
const STRIDE: u32 = 0x70188;
const POS: u32 = 0x7018c;
const SIZE: u32 = 0x70190;
const KEYMAX: u32 = 0x701a0;
const KEYMSK: u32 = 0x70198;
const KEYMSK_ALFA: u32 = 1 << 31;
const SURF: u32 = 0x7019c;
const OFFSET: u32 = 0x701a4;
const SURFLIVE: u32 = 0x701ac;
const COLOR_CTL: u32 = 0x701cc;

const CTL_ENCENDIDO: u32 = 1 << 31;
const CTL_GAMA_TUBERIA: u32 = 1 << 30;
const CTL_SIN_GAMA_PLANO: u32 = 1 << 13;
const CTL_ORDEN_RGBX: u32 = 1 << 20;
const CTL_GIRO_180: u32 = 2;
const COLOR_GAMA_TUBERIA: u32 = 1 << 30;
const COLOR_SIN_GAMA_PLANO: u32 = 1 << 13;
/// La dirección de una superficie lineal, en unidades de 64 bytes por línea.
const UNIDAD_PASO: u32 = 64;

const CUR_CTL: u32 = 0x70080;
const CUR_BASE: u32 = 0x70084;
const CUR_POS: u32 = 0x70088;
const CUR_GAMA_TUBERIA: u32 = 1 << 26;

const GAMMA_MODE: u32 = 0x4a480;
const PALETA: u32 = 0x4a000;
const FONDO: u32 = 0x70034;
const FONDO_GAMA: u32 = 1 << 31;
const GAMMA_DESPUES_DE_CSC: u32 = 1 << 30;

// El escalador de la tubería (panel fijo mostrando un modo menor).
const PS_VENTANA_POS: u32 = 0x68170;
const PS_VENTANA_TAM: u32 = 0x68174;
const PS_CTRL: u32 = 0x68180;
const PS_ENCENDIDO: u32 = 1 << 31;

fn base(tuberia: u8, plano: u8) -> u32 {
    tub(tuberia) + u32::from(plano) * 0x100
}

/// Los formatos que un plano sabe mostrar.
pub const FORMATOS: &[Formato] = &[Formato::Xrgb8888, Formato::Argb8888, Formato::Xbgr8888, Formato::Abgr8888, Formato::Xrgb2101010];

fn formato_de(f: Formato) -> Result<u32, Fallo> {
    let (codigo, rgbx) = match f {
        Formato::Xrgb8888 | Formato::Argb8888 => (4, false),
        Formato::Xbgr8888 | Formato::Abgr8888 => (4, true),
        Formato::Xrgb2101010 => (2, false),
        _ => return Err(Fallo::no_soportado(&alloc::format!("mostrar un plano {f:?}"))),
    };
    Ok((codigo << 24) | if rgbx { CTL_ORDEN_RGBX } else { 0 })
}

/// Lo que muestra un plano, ya en direcciones de la gráfica.
#[derive(Clone, Copy, Debug)]
pub struct Plano {
    pub direccion: u64,
    /// Bytes entre líneas.
    pub paso: u32,
    pub formato: Formato,
    /// Desde qué píxel de la superficie.
    pub desde_x: u32,
    pub desde_y: u32,
    pub x: u32,
    pub y: u32,
    pub ancho: u32,
    pub alto: u32,
    pub alfa: u8,
    pub mezcla: MezclaPlano,
    pub girado: bool,
}

pub fn escribir(m: &Mmio, chip: &Chip, tuberia: u8, plano: u8, p: &Plano) -> Result<(), Fallo> {
    if p.paso == 0 || p.paso % UNIDAD_PASO != 0 || p.paso / UNIDAD_PASO > 0xfff {
        return Err(Fallo::no_soportado(&alloc::format!("un paso de {} bytes en un plano", p.paso)));
    }
    let direccion = u32::try_from(p.direccion).map_err(|_| Fallo::protocolo("superficie fuera de los 4 GiB de la GGTT"))?;
    if direccion & 0xfff != 0 || p.ancho == 0 || p.alto == 0 {
        return Err(Fallo::protocolo("superficie desalineada o vacía"));
    }
    let con_alfa = matches!(p.formato, Formato::Argb8888 | Formato::Abgr8888);
    let alfa: u32 = match (con_alfa, p.mezcla) {
        (false, _) | (_, MezclaPlano::Ignorar) => 0,
        (true, MezclaPlano::Premultiplicada) => 2,
        (true, MezclaPlano::Recta) => 3,
    };
    let mut ctl = CTL_ENCENDIDO | formato_de(p.formato)? | if p.girado { CTL_GIRO_180 } else { 0 };
    let b = base(tuberia, plano);
    if chip.pantalla >= 10 {
        let gama = if chip.pantalla == 10 { COLOR_GAMA_TUBERIA } else { 0 };
        m.escribir(COLOR_CTL + b, gama | COLOR_SIN_GAMA_PLANO | alfa << 4);
    } else {
        ctl |= CTL_GAMA_TUBERIA | CTL_SIN_GAMA_PLANO | alfa << 4;
    }
    // La opacidad de todo el plano solo cabe en el byte de `KEYMAX`.
    let opacidad = if p.alfa == 255 { 0 } else { u32::from(p.alfa) << 24 };
    m.escribir(KEYMAX + b, opacidad);
    m.escribir(KEYMSK + b, if p.alfa == 255 { 0 } else { KEYMSK_ALFA });
    m.escribir(OFFSET + b, (p.desde_y << 16) | (p.desde_x & 0xffff));
    m.escribir(STRIDE + b, p.paso / UNIDAD_PASO);
    m.escribir(POS + b, (p.y << 16) | (p.x & 0xffff));
    m.escribir(SIZE + b, ((p.alto - 1) << 16) | ((p.ancho - 1) & 0xffff));
    m.escribir(CTL + b, ctl);
    m.escribir(SURF + b, direccion);
    Ok(())
}

pub fn apagar(m: &Mmio, tuberia: u8, plano: u8) {
    let b = base(tuberia, plano);
    m.escribir(CTL + b, 0);
    m.escribir(SURF + b, 0);
}

/// Lo que un plano está mostrando: (dirección, paso en bytes, ancho, alto,
/// formato) si está encendido y es de un formato conocido.
pub fn leer(m: &Mmio, tuberia: u8, plano: u8) -> Option<(u64, u32, u32, u32, Option<Formato>)> {
    let b = base(tuberia, plano);
    let ctl = m.leer(CTL + b);
    if ctl & CTL_ENCENDIDO == 0 {
        return None;
    }
    let tam = m.leer(SIZE + b);
    let formato = match ((ctl >> 24) & 0xf, ctl & CTL_ORDEN_RGBX != 0) {
        (4, false) => Some(Formato::Xrgb8888),
        (4, true) => Some(Formato::Xbgr8888),
        (2, false) => Some(Formato::Xrgb2101010),
        _ => None,
    };
    // Solo las superficies lineales (sin mosaico) se describen.
    let lineal = ctl & (7 << 10) == 0;
    let paso = (m.leer(STRIDE + b) & 0xfff) * UNIDAD_PASO;
    let direccion = u64::from(m.leer(SURF + b) & 0xffff_f000);
    Some((direccion, paso, (tam & 0xffff) + 1, (tam >> 16) + 1, formato.filter(|_| lineal)))
}

/// La dirección que la pantalla está leyendo de verdad en este cuadro.
pub fn en_uso(m: &Mmio, tuberia: u8, plano: u8) -> u64 {
    u64::from(m.leer(SURFLIVE + base(tuberia, plano)) & 0xffff_f000)
}

/// El puntero: imagen ARGB premultiplicada cuadrada de 64, 128 o 256.
pub fn cursor(m: &Mmio, tuberia: u8, lado: u32, direccion: u64) -> Result<(), Fallo> {
    let modo = match lado {
        64 => 0x27,
        128 => 0x22,
        256 => 0x23,
        _ => return Err(Fallo::no_soportado(&alloc::format!("un puntero de {lado} píxeles de lado (64, 128 o 256)"))),
    };
    let direccion = u32::try_from(direccion).map_err(|_| Fallo::protocolo("puntero fuera de la GGTT"))?;
    m.escribir(CUR_CTL + tub(tuberia), modo | CUR_GAMA_TUBERIA);
    m.escribir(CUR_BASE + tub(tuberia), direccion);
    Ok(())
}

pub fn quitar_cursor(m: &Mmio, tuberia: u8) {
    m.escribir(CUR_CTL + tub(tuberia), 0);
    m.escribir(CUR_BASE + tub(tuberia), 0);
}

/// Mueve el puntero; puede quedar en parte fuera. `base` rearma el cambio.
pub fn mover_cursor(m: &Mmio, tuberia: u8, x: i32, y: i32) {
    let campo = |v: i32, signo: u32, maximo: u32| if v < 0 { signo | (v.unsigned_abs().min(maximo)) } else { (v as u32).min(maximo) };
    m.escribir(CUR_POS + tub(tuberia), campo(y, 1 << 15, 0x7fff) << 16 | campo(x, 1 << 15, 0x7fff));
    let b = m.leer(CUR_BASE + tub(tuberia));
    m.escribir(CUR_BASE + tub(tuberia), b);
}

/// Tabla de gama de 8 bits de la tubería. `None`: identidad (se apaga).
pub fn gama(m: &Mmio, chip: &Chip, tuberia: u8, gama: Option<&Gama>) -> Result<(), Fallo> {
    let modo = GAMMA_MODE + u32::from(tuberia) * 0x800;
    let fondo = FONDO + tub(tuberia);
    let Some(g) = gama else {
        if chip.pantalla >= 11 {
            m.cambiar(modo, GAMMA_DESPUES_DE_CSC, 0);
        } else {
            m.cambiar(fondo, FONDO_GAMA, 0);
        }
        return Ok(());
    };
    let n = g.rojo.len();
    if n < 2 || g.verde.len() != n || g.azul.len() != n {
        return Err(Fallo::no_soportado("una gama con menos de 2 entradas o de distinto largo por color"));
    }
    for i in 0..256usize {
        let pos = i * (n - 1) / 255;
        let octeto = |v: &[u16]| v.get(pos).map_or(0, |&x| u32::from(x >> 8));
        m.escribir(PALETA + u32::from(tuberia) * 0x800 + i as u32 * 4, octeto(&g.rojo) << 16 | octeto(&g.verde) << 8 | octeto(&g.azul));
    }
    if chip.pantalla >= 11 {
        m.escribir(modo, GAMMA_DESPUES_DE_CSC);
    } else {
        m.escribir(modo, 0);
        m.cambiar(fondo, 0, FONDO_GAMA);
    }
    Ok(())
}

/// Escala la imagen de la tubería a la ventana dada; `None`, sin escalar.
pub fn escalar(m: &Mmio, tuberia: u8, ventana: Option<EnPantalla>) {
    let b = u32::from(tuberia) * 0x800;
    match ventana {
        Some(v) => {
            m.escribir(PS_CTRL + b, PS_ENCENDIDO);
            m.escribir(PS_VENTANA_POS + b, (v.x.max(0) as u32) << 16 | (v.y.max(0) as u32));
            m.escribir(PS_VENTANA_TAM + b, v.ancho << 16 | v.alto);
        }
        None => {
            m.escribir(PS_CTRL + b, 0);
            m.escribir(PS_VENTANA_POS + b, 0);
            m.escribir(PS_VENTANA_TAM + b, 0);
        }
    }
}
