//! El cursor por hardware: lo dibuja cada tubería sobre lo que lee, antes de escalar.

use super::calculo::{Encaje, UNO};
use super::doce;
use super::registros::*;
use crate::interfaz::R;

/// Una imagen de cursor en memoria de video: 32 bits con alfa premultiplicado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImagenCursor {
    pub direccion: u64,
    pub ancho: u32,
    pub alto: u32,
    /// Píxeles de una línea a la siguiente: 64, 128 o 256.
    pub paso: u32,
    /// El punto que señala, desde la esquina superior izquierda.
    pub punta: (u32, u32),
}

impl ImagenCursor {
    pub fn revisar(&self, p: Puerto) -> R<()> {
        let bien = (1..=256).contains(&self.ancho)
            && (1..=256).contains(&self.alto)
            && matches!(self.paso, 64 | 128 | 256)
            && self.paso >= self.ancho
            && self.punta.0 < self.ancho
            && self.punta.1 < self.alto
            && self.direccion % 256 == 0;
        if !bien {
            return Err(falla!("cursor que el aparato no admite (hasta 256x256, líneas de 64, 128 o 256): {:?}", self));
        }
        if doce::es(p) { doce::revisar_cursor(self) } else { Ok(()) }
    }
}

/// Retiene los cambios del cursor de esa salida hasta soltarlos.
pub fn retener(p: Puerto, opp: usize, si: bool) {
    p.e(inst(CERROJO_CURSOR, PASO_CERROJO_CURSOR, opp), u32::from(si));
}

pub fn imagen(p: Puerto, i: usize, c: &ImagenCursor) {
    if doce::es(p) {
        return doce::imagen_cursor(p, i, c);
    }
    let h = |r| inst(r, PASO_HUBP, i);
    p.e(h(CURSOR_DIR_ALTA), (c.direccion >> 32) as u32 & 0xffff);
    p.e(h(CURSOR_DIR_BAJA), c.direccion as u32);
    p.e(h(CURSOR_TAMANO), c.alto | c.ancho << 16);
    let paso = c.paso.trailing_zeros() - 6;
    // Líneas por trozo de 2 KiB, como potencia de dos: 16 hasta 32 píxeles, 2 en 256.
    let lineas = match c.ancho {
        0..=32 => 4,
        33..=64 => 3,
        65..=128 => 2,
        _ => 1,
    };
    // Clase 2: color con alfa premultiplicado.
    p.c(h(CURSOR_CONTROL), 1 << 4 | 7 << 8 | 3 << 16 | 0x1f << 24, 2 << 8 | paso << 16 | lineas << 24);
    p.c(inst(DPP_CURSOR, PASO_DPP, i), 0xfe, 2 << 4);
}

/// Pone la punta del cursor en (`x`, `y`) de la pantalla. La tubería cuenta en
/// píxeles de su superficie.
pub fn mover(p: Puerto, i: usize, c: &ImagenCursor, e: &Encaje, x: i32, y: i32, pixel_khz: u32) {
    let h = |r| inst(r, PASO_HUBP, i);
    let en_origen = |pos: i32, destino: u32, razon: u32| ((i64::from(pos) - i64::from(destino)) * i64::from(razon)) >> 19;
    let px = en_origen(x, e.destino.x, e.h.razon);
    let py = en_origen(y, e.destino.y, e.v.razon);
    let (izquierda, arriba) = (px - i64::from(c.punta.0), py - i64::from(c.punta.1));
    let visible = izquierda < i64::from(e.vista.ancho)
        && arriba < i64::from(e.vista.alto)
        && izquierda + i64::from(c.ancho) > 0
        && arriba + i64::from(c.alto) > 0;
    if visible {
        // Una posición no puede ser negativa: lo que falta se suma a la punta.
        let partir = |pos: i64, punta: u32| if pos < 0 { (0, (i64::from(punta) - pos) as u32) } else { (pos as u32, punta) };
        let (cx, punta_x) = partir(px, c.punta.0);
        let (cy, punta_y) = partir(py, c.punta.1);
        if doce::es(p) {
            doce::mover_cursor(p, i, (cx + e.vista.x, punta_x), (cy + e.vista.y, punta_y));
            return encender(p, i, true);
        }
        p.e(h(CURSOR_POSICION), cy + e.vista.y | (cx + e.vista.x) << 16);
        p.e(h(CURSOR_PUNTA), punta_y & 0xff | (punta_x & 0xff) << 16);
        let ciclos = izquierda.max(0) as u64 * u64::from(p.g.ref_khz) / u64::from(pixel_khz) * u64::from(UNO) / u64::from(e.h.razon);
        p.e(h(CURSOR_DESTINO), ciclos.min(0x1fff) as u32);
    }
    encender(p, i, visible);
}

pub fn encender(p: Puerto, i: usize, si: bool) {
    if doce::es(p) {
        return doce::encender_cursor(p, i, si);
    }
    p.c(inst(CURSOR_CONTROL, PASO_HUBP, i), 1, u32::from(si));
    p.c(inst(DPP_CURSOR, PASO_DPP, i), 1, u32::from(si));
}
