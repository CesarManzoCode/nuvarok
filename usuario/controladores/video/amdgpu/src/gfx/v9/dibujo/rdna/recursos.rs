//! Descriptores de RDNA: búferes, texturas, muestreadores y el del anillo de
//! atributos.

use alloc::format;

use super::Rdna;
use crate::interfaz::{Falla, FormatoPixel, R, Superficie};
use crate::motor::perfil::Gen;

/// Componentes x, y, z, w en su orden.
const EN_ORDEN: u32 = 4 | 5 << 3 | 6 << 6 | 7 << 9;

/// Descriptor de búfer; `cuenta` va en elementos de `paso` bytes, o en bytes si
/// el paso es cero.
pub fn bufer(g: Gen, direccion: u64, cuenta: u32, paso: u32) -> [u32; 4] {
    const ENTERO_32: u32 = 20;
    const POR_INDICE: u32 = 1;
    const CRUDO: u32 = 3;
    let nivel = if g < Gen::G11 { 1 << 24 } else { 0 };
    let fuera = if paso == 0 { CRUDO } else { POR_INDICE };
    [
        direccion as u32,
        (direccion >> 32) as u32 & 0xffff | paso << 16,
        cuenta,
        EN_ORDEN | ENTERO_32 << 12 | nivel | fuera << 28,
    ]
}

/// Por dónde un programa de vértices en ondas de 32 deja sus atributos: 16 bytes
/// por parámetro, entrelazados.
pub fn anillo(r: &Rdna, direccion: u64, parametros: u8) -> [u32; 4] {
    const FLOTANTE_32X4: u32 = 63;
    const ENTRELAZADO: u32 = 3 << 30;
    const ONDA_32: u32 = 2 << 21;
    [
        direccion as u32,
        (direccion >> 32) as u32 & 0xffff | (16 * u32::from(parametros.max(1))) << 16 | ENTRELAZADO,
        r.atributos() as u32,
        EN_ORDEN | FLOTANTE_32X4 << 12 | ONDA_32,
    ]
}

/// Textura lineal de un nivel. La superficie ya está comprobada.
pub fn textura(g: Gen, s: &Superficie) -> R<[u32; 8]> {
    const COMPONENTE_UNO: u32 = 1;
    const COMPONENTE_W: u32 = 7;
    const DOS_DIMENSIONES: u32 = 9;
    let paso = s.paso / 4;
    // RDNA 1 deduce el paso del ancho: no hay dónde decirle otro.
    if g == Gen::G10 && paso != s.ancho.next_multiple_of(64) {
        return Err(Falla::nueva(format!(
            "dibujo: no soportado en RDNA 1: textura de {} píxeles de ancho con paso de {} bytes; el suyo es {}",
            s.ancho,
            s.paso,
            s.ancho.next_multiple_of(64) * 4
        )));
    }
    let diez = s.formato == FormatoPixel::Xrgb2101010;
    let formato = match (g < Gen::G11, diez) {
        (true, false) => 56,
        (true, true) => 50,
        (false, false) => 42,
        (false, true) => 36,
    };
    let alfa = if s.formato == FormatoPixel::Argb8888 { COMPONENTE_W } else { COMPONENTE_UNO };
    let alta = (s.direccion >> 40) as u32 & 0xff;
    let (ancho, alto, ultimo) = (s.ancho - 1, s.alto - 1, paso - 1);
    let formato = if g == Gen::G12 { formato << 17 } else { formato << 20 };
    let nivel = if g < Gen::G11 { 1 << 31 } else { 0 };
    let pasos = match g {
        Gen::G9 | Gen::G10 => 0,
        Gen::G103 | Gen::G11 => ultimo & 0x1fff | (ultimo >> 13 & 1) << 13,
        Gen::G12 => ultimo & 0x3fff | (ultimo >> 14 & 3) << 14,
    };
    Ok([
        (s.direccion >> 8) as u32,
        alta | formato | (ancho & 3) << 30,
        ancho >> 2 | alto << 14 | nivel,
        // El azul está en el componente bajo: rojo = z, verde = y, azul = x.
        6 | 5 << 3 | 4 << 6 | alfa << 9 | DOS_DIMENSIONES << 28,
        pasos,
        4 << 20,
        if g == Gen::G12 { 1 << 15 } else { 0 },
        0,
    ])
}

/// `borde` y `filtro` ya vienen con el número que usa el aparato, igual que en
/// GFX9.
pub fn muestreador(borde: u32, filtro: u32, truncar: u32) -> [u32; 4] {
    const SIN_ANISOTROPIA: u32 = 1 << 29;
    [borde | borde << 3 | borde << 6 | truncar, 0, filtro << 20 | filtro << 22 | SIN_ANISOTROPIA, 0]
}
