//! Las cabeceras de secuencia que acompañan a un flujo codificado por un motor
//! de video: el motor escribe las rebanadas y quien lo maneja, lo que las
//! precede. Cubre justo lo que esos motores producen: cuadros I y P de una
//! referencia, sin reordenar.

use alloc::vec::Vec;

use crate::bits::Escritor;

/// La forma de un flujo H.264 o H.265.
#[derive(Clone, Copy, Debug)]
pub struct Forma {
    /// Las medidas de la imagen.
    pub ancho: u32,
    pub alto: u32,
    /// Las medidas que se codifican: múltiplos del bloque de la norma.
    pub ancho_codificado: u32,
    pub alto_codificado: u32,
    /// 10 bits (solo H.265, Main 10).
    pub diez: bool,
    /// `level_idc` tal como va en el flujo.
    pub nivel: u32,
    /// El codificador cambia el cuantizador dentro del cuadro (H.265 lo anuncia).
    pub cuantizador_variable: bool,
    /// Bits de `frame_num` en H.264: cada motor escribe sus rebanadas con los
    /// suyos.
    pub bits_de_cuadro: u32,
    /// Las rebanadas H.264 traen el control del filtro.
    pub control_de_filtro: bool,
}

/// Los recortes de la derecha y de abajo, en unidades de 2 (4:2:0).
fn recorte(e: &mut Escritor, f: &Forma) {
    let (derecha, abajo) = (f.ancho_codificado.saturating_sub(f.ancho) / 2, f.alto_codificado.saturating_sub(f.alto) / 2);
    e.si(derecha != 0 || abajo != 0);
    if derecha != 0 || abajo != 0 {
        e.ue(0);
        e.ue(derecha);
        e.ue(0);
        e.ue(abajo);
    }
}

/// Bits con que se escriben `frame_num` en H.264 y el orden en H.265.
pub const BITS_DE_CUENTA: u32 = 8;

/// SPS y PPS de H.264 perfil Main: CABAC, orden de salida igual al de
/// decodificación (`pic_order_cnt_type` 2) y una referencia.
pub fn h264(f: &Forma) -> Vec<u8> {
    let mut s = Escritor::nuevo();
    s.bits(8, 77);
    // constraint_set1: cabe en Main.
    s.bits(8, 0x40);
    s.bits(8, f.nivel);
    s.ue(0);
    s.ue(f.bits_de_cuadro.saturating_sub(4));
    s.ue(2);
    s.ue(1);
    s.bit(0);
    s.ue((f.ancho_codificado / 16).saturating_sub(1));
    s.ue((f.alto_codificado / 16).saturating_sub(1));
    // frame_mbs_only y direct_8x8_inference.
    s.bits(2, 0b11);
    recorte(&mut s, f);
    s.bit(0);
    s.cerrar();

    let mut p = Escritor::nuevo();
    p.ue(0);
    p.ue(0);
    // entropy_coding_mode: CABAC.
    p.bit(1);
    p.bit(0);
    p.ue(0);
    p.ue(0);
    p.ue(0);
    p.bits(3, 0);
    p.se(0);
    p.se(0);
    p.se(0);
    // El control del filtro en la rebanada, si lo trae; sin predicción
    // restringida ni imágenes redundantes.
    p.bits(3, if f.control_de_filtro { 0b100 } else { 0 });
    p.cerrar();

    let mut salida = s.como_nal(&[0x67]);
    salida.extend(p.como_nal(&[0x68]));
    salida
}

/// `profile_tier_level` de una sola capa: Main o Main 10, nivel Main.
fn perfil(e: &mut Escritor, f: &Forma) {
    let perfil = if f.diez { 2 } else { 1 };
    e.bits(2, 0);
    e.bit(0);
    e.bits(5, perfil);
    // Compatibilidad: un flujo Main también lo lee un decodificador Main 10.
    for i in 0..32u32 {
        e.si(i == perfil || (i == 2 && perfil == 1));
    }
    // progressive, interlaced, non_packed y frame_only.
    e.bits(4, 0b1011);
    e.bits(32, 0);
    e.bits(12, 0);
    e.bits(8, f.nivel);
}

/// Los `ue` de tamaños de la DPB: dos imágenes, sin reordenar.
fn imagenes(e: &mut Escritor) {
    e.bit(1);
    e.ue(1);
    e.ue(0);
    e.ue(0);
}

/// VPS, SPS y PPS de H.265: CTB de 64, sin SAO ni particiones asimétricas y
/// un conjunto de referencias con el cuadro anterior.
pub fn h265(f: &Forma) -> Vec<u8> {
    let mut v = Escritor::nuevo();
    v.bits(4, 0);
    v.bits(2, 0b11);
    v.bits(6, 0);
    v.bits(3, 0);
    v.bit(1);
    v.bits(16, 0xffff);
    perfil(&mut v, f);
    imagenes(&mut v);
    v.bits(6, 0);
    v.ue(0);
    v.bits(2, 0);
    v.cerrar();

    let mut s = Escritor::nuevo();
    s.bits(4, 0);
    s.bits(3, 0);
    s.bit(1);
    perfil(&mut s, f);
    s.ue(0);
    s.ue(1);
    s.ue(f.ancho_codificado);
    s.ue(f.alto_codificado);
    recorte(&mut s, f);
    let extra = if f.diez { 2 } else { 0 };
    s.ue(extra);
    s.ue(extra);
    s.ue(BITS_DE_CUENTA - 4);
    imagenes(&mut s);
    // Bloques de 8 a 64 y transformadas de 4 a 32, con profundidad 4.
    s.ue(0);
    s.ue(3);
    s.ue(0);
    s.ue(3);
    s.ue(4);
    s.ue(4);
    // Sin listas de escalado, AMP, SAO ni PCM.
    s.bits(4, 0);
    s.ue(1);
    s.ue(1);
    s.ue(0);
    s.ue(0);
    s.bit(1);
    // Sin referencias largas ni vectores temporales; suavizado fuerte; sin VUI
    // ni extensiones.
    s.bits(5, 0b00100);
    s.cerrar();

    let mut p = Escritor::nuevo();
    p.ue(0);
    p.ue(0);
    // dependent_slice_segments_enabled.
    p.bit(1);
    p.bits(6, 0);
    p.ue(0);
    p.ue(0);
    p.se(0);
    p.bits(2, 0);
    p.si(f.cuantizador_variable);
    if f.cuantizador_variable {
        p.ue(0);
    }
    p.se(0);
    p.se(0);
    p.bits(6, 0);
    // Filtro entre rebanadas y su control, sin cambios por rebanada.
    p.bits(2, 0b11);
    p.bits(2, 0);
    p.se(0);
    p.se(0);
    p.bits(2, 0);
    p.ue(0);
    p.bits(2, 0);
    p.cerrar();

    let mut salida = v.como_nal(&[0x40, 0x01]);
    salida.extend(s.como_nal(&[0x42, 0x01]));
    salida.extend(p.como_nal(&[0x44, 0x01]));
    salida
}

/// El delimitador temporal que abre cada cuadro AV1.
pub const DELIMITADOR_AV1: [u8; 2] = [0x12, 0x00];

/// Los bits con que se cuenta el orden de un cuadro AV1.
pub const BITS_DE_ORDEN_AV1: u32 = 8;

/// El OBU de cabecera de secuencia AV1, perfil Main 4:2:0: bloques de 64, sin
/// las herramientas que el motor no usa, con orden de cuadros y CDEF. Las
/// medidas son las codificadas (`ancho_codificado`, `alto_codificado`) y
/// `nivel` es el `seq_level_idx`.
pub fn av1_secuencia(f: &Forma) -> Vec<u8> {
    let mut s = Escritor::nuevo();
    // Perfil 0, sin imagen fija, sin datos de tiempo ni retardo de salida.
    s.bits(3, 0);
    s.bits(4, 0);
    // Un punto de operación, el 0.
    s.bits(5, 0);
    s.bits(12, 0);
    s.bits(5, f.nivel);
    if f.nivel > 7 {
        s.bit(0);
    }
    let ancho = f.ancho_codificado.saturating_sub(1);
    let alto = f.alto_codificado.saturating_sub(1);
    let (bits_ancho, bits_alto) = (bits_de(f.ancho_codificado), bits_de(f.alto_codificado));
    s.bits(4, bits_ancho - 1);
    s.bits(4, bits_alto - 1);
    s.bits(bits_ancho, ancho);
    s.bits(bits_alto, alto);
    // Sin números de cuadro, bloques de 128, filtro de intra ni de bordes.
    s.bits(4, 0);
    // Sin predicciones mezcladas, movimiento deformado ni filtro doble.
    s.bits(4, 0);
    // Con orden de cuadros; sin usarlo para mezclar ni proyectar movimiento.
    s.bit(1);
    s.bits(2, 0);
    // Sin herramientas de contenido de pantalla.
    s.bits(2, 0);
    s.bits(3, BITS_DE_ORDEN_AV1 - 1);
    // Sin superresolución; con CDEF; sin restauración.
    s.bits(3, 0b010);
    s.si(f.diez);
    // En color, sin descripción, rango reducido, posición de croma sin decir,
    // sin cuantizador de croma aparte y sin grano.
    s.bits(2, 0);
    s.bit(0);
    s.bits(2, 0);
    s.bits(2, 0);
    s.cerrar();

    let cuerpo = s.bytes();
    // Con su largo en dos bytes LEB128.
    let largo = cuerpo.len();
    let mut salida = alloc::vec![0x0a, (largo & 0x7f) as u8 | 0x80, (largo >> 7) as u8 & 0x7f];
    salida.extend(cuerpo);
    salida
}

/// Bits que hacen falta para escribir `v`.
fn bits_de(v: u32) -> u32 {
    (32 - v.leading_zeros()).max(1)
}
