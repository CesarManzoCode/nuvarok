//! La imagen de una tubería: la superficie, el puntero, la gama y el blanqueo
//! vertical. Todo entra por los registros de la tubería, con los dobles
//! búferes del hardware: una imagen nueva se ve desde el blanqueo que viene.

use controlador::familias::video::{FormatoPixel, Gama, Modo, Superficie};
use controlador::fallo::Fallo;

use crate::chip::Dce;
use crate::mmio::Mmio;
use crate::modo::base_crtc;
use crate::reg;

/// Filtros por los que la imagen pasa de largo.
const PRESCALE_BYPASS: u32 = 0x10;
const CURSOR_ALFA: u32 = 0x2;
const PRESCALE_OVL_CONTROL: u32 = 0x1a31;
const ALPHA_CONTROL: u32 = 0x1abc;
const DENORM_CONTROL: u32 = 0x1a50;
/// Las superficies de 10 bits pueden saltarse la tabla de color.
const GRPH_LUT_10BIT_BYPASS: u32 = 0x1a02;
const SALTAR_TABLA: u32 = 1 << 8;

/// Lado mayor del puntero.
pub fn lado_cursor(dce: Dce) -> u32 {
    if dce == Dce::V6 { 64 } else { 128 }
}

/// La superficie que la tubería está mostrando, leída de los registros.
pub fn leer_superficie(mmio: &Mmio, dce: Dce, crtc: u8, ancho: u32, alto: u32) -> Option<Superficie> {
    let b = base_crtc(dce, crtc);
    if mmio.leer(b + reg::GRPH_ENABLE) & reg::GRPH_ENABLE_EN == 0 {
        return None;
    }
    let control = mmio.leer(b + reg::GRPH_CONTROL);
    let formato = match (control & 3, control >> reg::GRPH_FORMAT_SHIFT & 7) {
        (reg::GRPH_DEPTH_32BPP, reg::GRPH_FORMAT_ARGB8888) => FormatoPixel::Xrgb8888,
        (reg::GRPH_DEPTH_32BPP, reg::GRPH_FORMAT_ARGB2101010) => FormatoPixel::Xrgb2101010,
        _ => return None,
    };
    let direccion = u64::from(mmio.leer(b + reg::GRPH_PRIMARY_SURFACE_ADDRESS_HIGH)) << 32
        | u64::from(mmio.leer(b + reg::GRPH_PRIMARY_SURFACE_ADDRESS) & !0xff);
    let paso = (mmio.leer(b + reg::GRPH_PITCH) & 0x7fff).saturating_mul(4);
    Some(Superficie { direccion, ancho, alto, paso, formato })
}

/// Lo que la tubería muestra: la superficie y desde qué punto de ella.
#[derive(Clone, Copy, Debug)]
pub struct Vista {
    pub superficie: Superficie,
    pub x: u32,
    pub y: u32,
}

/// Comprueba que la pantalla pueda leer así una superficie.
pub fn comprobar_superficie(s: &Superficie) -> Result<(), Fallo> {
    if s.paso % 256 != 0 || s.direccion % 256 != 0 || s.ancho == 0 || s.alto == 0 {
        return Err(Fallo::protocolo("la superficie no está alineada a 256 bytes"));
    }
    if s.ancho > 16384 || s.alto > 16384 || s.paso / 4 < s.ancho || s.paso / 4 >= 0x8000 {
        return Err(Fallo::protocolo("la superficie no cabe en la tubería"));
    }
    Ok(())
}

fn direcciones(mmio: &Mmio, b: u32, direccion: u64) {
    let (alta, baja) = ((direccion >> 32) as u32, direccion as u32);
    mmio.escribir(b + reg::GRPH_SECONDARY_SURFACE_ADDRESS_HIGH, alta);
    mmio.escribir(b + reg::GRPH_SECONDARY_SURFACE_ADDRESS, baja);
    mmio.escribir(b + reg::GRPH_PRIMARY_SURFACE_ADDRESS_HIGH, alta);
    mmio.escribir(b + reg::GRPH_PRIMARY_SURFACE_ADDRESS, baja);
}

/// Programa la superficie entera y la ventana que se ve, del tamaño del modo.
pub fn poner(mmio: &Mmio, dce: Dce, crtc: u8, v: &Vista, modo: &Modo) {
    let b = base_crtc(dce, crtc);
    let s = &v.superficie;
    mmio.cambiar(b + reg::GRPH_UPDATE, 0, reg::GRPH_UPDATE_LOCK);
    let formato = match s.formato {
        FormatoPixel::Xrgb2101010 => reg::GRPH_FORMAT_ARGB2101010,
        FormatoPixel::Xrgb8888 | FormatoPixel::Argb8888 => reg::GRPH_FORMAT_ARGB8888,
    };
    mmio.escribir(b + reg::GRPH_CONTROL, reg::GRPH_DEPTH_32BPP
        | formato << reg::GRPH_FORMAT_SHIFT
        | reg::GRPH_ARRAY_LINEAR_ALIGNED << reg::GRPH_ARRAY_MODE_SHIFT);
    mmio.escribir(b + reg::GRPH_SWAP_CNTL, 0);
    mmio.escribir(b + reg::GRPH_FLIP_CONTROL, 0);
    direcciones(mmio, b, s.direccion);
    mmio.escribir(b + reg::GRPH_PITCH, s.paso / 4);
    mmio.escribir(b + reg::GRPH_SURFACE_OFFSET_X, 0);
    mmio.escribir(b + reg::GRPH_SURFACE_OFFSET_Y, 0);
    mmio.escribir(b + reg::GRPH_X_START, 0);
    mmio.escribir(b + reg::GRPH_Y_START, 0);
    mmio.escribir(b + reg::GRPH_X_END, s.ancho);
    mmio.escribir(b + reg::GRPH_Y_END, s.alto);
    mmio.escribir(b + reg::GRPH_ENABLE, reg::GRPH_ENABLE_EN);
    let alto_de_linea = if dce == Dce::V6 { reg::DESKTOP_HEIGHT } else { reg::LB_DESKTOP_HEIGHT };
    mmio.escribir(b + alto_de_linea, modo.alto);
    // El hardware pide el origen múltiplo de 4 en x y de 2 en y.
    mmio.escribir(b + reg::VIEWPORT_START, (v.x & !3) << 16 | (v.y & !1));
    mmio.escribir(b + reg::VIEWPORT_SIZE, modo.ancho.next_multiple_of(2) << 16 | modo.alto.next_multiple_of(2));
    if dce < Dce::V11 {
        mmio.escribir(b + reg::MASTER_UPDATE_MODE, 0);
    }
    mmio.cambiar(b + reg::GRPH_UPDATE, reg::GRPH_UPDATE_LOCK, 0);
}

/// Cambia solo la dirección de la imagen: en el blanqueo que viene o, con
/// `ya`, en la línea que viene.
pub fn voltear(mmio: &Mmio, dce: Dce, crtc: u8, direccion: u64, ya: bool) {
    let b = base_crtc(dce, crtc);
    mmio.escribir(b + reg::GRPH_FLIP_CONTROL, if ya { reg::GRPH_SURFACE_UPDATE_H_RETRACE_EN } else { 0 });
    direcciones(mmio, b, direccion);
    let _ = mmio.leer(b + reg::GRPH_PRIMARY_SURFACE_ADDRESS);
}

/// Todavía no entró lo último que se programó.
pub fn pendiente(mmio: &Mmio, dce: Dce, crtc: u8) -> bool {
    mmio.leer(base_crtc(dce, crtc) + reg::GRPH_UPDATE) & reg::GRPH_UPDATE_PENDING != 0
}

/// Deja la tubería sin superficie.
pub fn quitar(mmio: &Mmio, dce: Dce, crtc: u8) {
    mmio.escribir(base_crtc(dce, crtc) + reg::GRPH_ENABLE, 0);
}

// --- Gama -------------------------------------------------------------------------------

/// El valor de una curva de `n` entradas en la entrada `i` de 256, de 0 a 1023.
fn entrada(curva: Option<&[u16]>, i: usize) -> u32 {
    match curva {
        Some(c) if c.len() > 1 => {
            let posicion = i * (c.len() - 1);
            let (n, resto) = (posicion / 255, posicion % 255);
            let a = u32::from(c[n]);
            let b = u32::from(c[(n + 1).min(c.len() - 1)]);
            let v = (u64::from(a) * (255 - resto) as u64 + u64::from(b) * resto as u64) / 255;
            (v as u32) >> 6
        }
        _ => (i as u32) << 2 | (i as u32) >> 6,
    }
}

/// Carga la tabla de color de la tubería (sin `gama`, la recta) y apaga las
/// demás correcciones que pudiera haber dejado el firmware.
pub fn cargar_gama(mmio: &Mmio, dce: Dce, crtc: u8, gama: Option<&Gama>) {
    let b = base_crtc(dce, crtc);
    let poner = |r: u32, v: u32| mmio.escribir(b + r, v);
    poner(reg::INPUT_CSC_CONTROL, 0);
    poner(reg::PRESCALE_GRPH_CONTROL, PRESCALE_BYPASS);
    if dce < Dce::V11 {
        poner(PRESCALE_OVL_CONTROL, PRESCALE_BYPASS);
    }
    poner(reg::INPUT_GAMMA_CONTROL, reg::INPUT_GAMMA_NONE);
    poner(reg::DC_LUT_CONTROL, 0);
    for n in 0..3 {
        poner(reg::DC_LUT_BLACK_OFFSET_BLUE + n, 0);
        poner(reg::DC_LUT_WHITE_OFFSET_BLUE + n, 0xffff);
    }
    poner(reg::DC_LUT_RW_MODE, 0);
    poner(reg::DC_LUT_WRITE_EN_MASK, 7);
    poner(reg::DC_LUT_RW_INDEX, 0);
    let (rojo, verde, azul) = match gama {
        Some(g) => (Some(&g.rojo[..]), Some(&g.verde[..]), Some(&g.azul[..])),
        None => (None, None, None),
    };
    for i in 0..256 {
        poner(reg::DC_LUT_30_COLOR, entrada(rojo, i) << 20 | entrada(verde, i) << 10 | entrada(azul, i));
    }
    poner(reg::DEGAMMA_CONTROL, 0);
    poner(reg::GAMUT_REMAP_CONTROL, 0);
    poner(reg::REGAMMA_CONTROL, 0);
    poner(reg::OUTPUT_CSC_CONTROL, 0);
    poner(DENORM_CONTROL, 0);
    if dce != Dce::V6 {
        poner(ALPHA_CONTROL, CURSOR_ALFA);
    }
}

/// La tabla de color se indexa con 8 bits: una superficie de 10 la salta para
/// no perder los dos bajos, salvo que haya una gama que aplicar.
pub fn saltar_tabla(mmio: &Mmio, dce: Dce, crtc: u8, superficie: Option<&Superficie>, gama: Option<&Gama>) {
    let saltar = gama.is_none() && superficie.is_some_and(|s| s.formato == FormatoPixel::Xrgb2101010);
    mmio.cambiar(base_crtc(dce, crtc) + GRPH_LUT_10BIT_BYPASS, SALTAR_TABLA, if saltar { SALTAR_TABLA } else { 0 });
}

// --- Puntero ----------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct Puntero {
    pub direccion: u64,
    pub ancho: u32,
    pub alto: u32,
    pub punta: (u32, u32),
}

/// Pone, mueve o quita el puntero. `x` e `y` son de la punta en la pantalla.
pub fn puntero(mmio: &Mmio, dce: Dce, crtc: u8, p: Option<&Puntero>, x: i32, y: i32) {
    let b = base_crtc(dce, crtc);
    mmio.cambiar(b + reg::CUR_UPDATE, 0, reg::CURSOR_UPDATE_LOCK);
    match p {
        None => mmio.escribir(b + reg::CUR_CONTROL, 0),
        Some(p) => {
            // La posición no puede ser negativa: lo que sobresale se recorta
            // corriendo la punta.
            let lado = |pos: i32, punta: u32, largo: u32| {
                let esquina = i64::from(pos) - i64::from(punta);
                let posicion = esquina.clamp(0, 0x3fff) as u32;
                let recorte = (-esquina).clamp(0, i64::from(largo.saturating_sub(1))) as u32;
                (posicion, recorte)
            };
            let (px, ox) = lado(x, p.punta.0, p.ancho);
            let (py, oy) = lado(y, p.punta.1, p.alto);
            let fuera = i64::from(x) - i64::from(p.punta.0) + i64::from(p.ancho) <= 0
                || i64::from(y) - i64::from(p.punta.1) + i64::from(p.alto) <= 0;
            mmio.escribir(b + reg::CUR_POSITION, px << 16 | py);
            mmio.escribir(b + reg::CUR_HOT_SPOT, ox << 16 | oy);
            mmio.escribir(b + reg::CUR_SIZE, p.ancho.saturating_sub(1) << 16 | p.alto.saturating_sub(1));
            mmio.escribir(b + reg::CUR_SURFACE_ADDRESS_HIGH, (p.direccion >> 32) as u32);
            mmio.escribir(b + reg::CUR_SURFACE_ADDRESS, p.direccion as u32);
            let control = if fuera {
                0
            } else {
                reg::CURSOR_EN
                    | reg::CURSOR_24_8_PRE_MULT << reg::CURSOR_MODE_SHIFT
                    | reg::CURSOR_URGENT_1_2 << reg::CURSOR_URGENT_SHIFT
            };
            mmio.escribir(b + reg::CUR_CONTROL, control);
        }
    }
    mmio.cambiar(b + reg::CUR_UPDATE, reg::CURSOR_UPDATE_LOCK, 0);
}

// --- Blanqueo vertical ------------------------------------------------------------------

fn registros_vsync(dce: Dce) -> (u32, u32) {
    if dce == Dce::V6 {
        (reg::INT_MASK_DCE6, reg::VBLANK_STATUS_DCE6)
    } else {
        (reg::LB_INTERRUPT_MASK, reg::LB_VBLANK_STATUS)
    }
}

pub fn confirmar_vsync(mmio: &Mmio, dce: Dce, crtc: u8) {
    let (_, estado) = registros_vsync(dce);
    mmio.cambiar(base_crtc(dce, crtc) + estado, 0, reg::VBLANK_ACK);
}

/// Pide o calla la interrupción de cada blanqueo vertical.
pub fn avisar_vsync(mmio: &Mmio, dce: Dce, crtc: u8, si: bool) {
    let (mascara, _) = registros_vsync(dce);
    confirmar_vsync(mmio, dce, crtc);
    mmio.cambiar(base_crtc(dce, crtc) + mascara, reg::VBLANK_INT_MASK, if si { reg::VBLANK_INT_MASK } else { 0 });
}

pub fn en_blanqueo(mmio: &Mmio, dce: Dce, crtc: u8) -> bool {
    mmio.leer(base_crtc(dce, crtc) + reg::CRTC_STATUS) & reg::CRTC_V_BLANK != 0
}

pub fn contador(mmio: &Mmio, dce: Dce, crtc: u8) -> u32 {
    mmio.leer(base_crtc(dce, crtc) + reg::CRTC_STATUS_FRAME_COUNT) & 0x00ff_ffff
}
