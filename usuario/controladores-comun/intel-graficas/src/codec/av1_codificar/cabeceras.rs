//! Las cabeceras de AV1 que escribe el módulo: delimitador, secuencia y cuadro,
//! con las mismas decisiones que lleva `AVP_PIC_STATE`.

use crate::codec::escrito::Escrito;

const SECUENCIA: u32 = 1;
const DELIMITADOR: u32 = 2;
const CUADRO: u32 = 6;

/// Los tipos de cuadro.
const CLAVE: u32 = 0;
const INTER: u32 = 1;

/// Los bits del orden de salida que lleva cada cuadro.
const BITS_DE_ORDEN: u32 = 8;

/// Lo que las cabeceras dicen del video.
pub(super) struct Medidas {
    pub visible: (u32, u32),
    pub diez_bits: bool,
}

/// Una OBU nueva, sin extensión y con su tamaño.
fn obu(e: &mut Escrito, tipo: u32) {
    e.u(tipo << 3 | 1 << 1, 8);
}

/// Los niveles: `seq_level_idx`, muestras, ancho y alto de su cuadro mayor.
/// Todos admiten 30 cuadros por segundo de ese tamaño.
const NIVELES: [(u32, u32, u32, u32); 6] = [
    (0, 147_456, 2048, 1152),
    (1, 278_784, 2816, 1584),
    (4, 665_856, 4352, 2448),
    (5, 1_065_024, 5504, 3096),
    (8, 2_359_296, 6144, 3456),
    (12, 8_912_896, 8192, 4352),
];
/// El 6.0.
const NIVEL_MAYOR: u32 = 16;

fn nivel((ancho, alto): (u32, u32)) -> u32 {
    let cabe = NIVELES.iter().find(|n| ancho * alto <= n.1 && ancho <= n.2 && alto <= n.3);
    cabe.map_or(NIVEL_MAYOR, |n| n.0)
}

/// El delimitador de cada cuadro y, si es clave, la secuencia.
pub(super) fn delante(m: &Medidas, clave: bool) -> Escrito {
    let mut e = Escrito::default();
    obu(&mut e, DELIMITADOR);
    e.u(0, 8);
    if clave {
        let s = secuencia(m);
        obu(&mut e, SECUENCIA);
        e.u(s.largo() as u32, 8); // menos de 128 bytes
        e.seguir(&s);
    }
    e
}

fn secuencia(m: &Medidas) -> Escrito {
    let mut e = Escrito::default();
    let (ancho, alto) = m.visible;
    e.u(0, 3); // seq_profile: 4:2:0 de 8 o 10 bits
    e.u(0, 1); // still_picture
    e.u(0, 1); // reduced_still_picture_header
    e.u(0, 1); // timing_info_present_flag
    e.u(0, 1); // initial_display_delay_present_flag
    e.u(0, 5); // operating_points_cnt_minus_1
    e.u(0, 12); // operating_point_idc
    let nivel = nivel(m.visible);
    e.u(nivel, 5); // seq_level_idx
    if nivel > 7 {
        e.u(0, 1); // seq_tier
    }
    e.u(15, 4); // frame_width_bits_minus_1
    e.u(15, 4); // frame_height_bits_minus_1
    e.u(ancho - 1, 16);
    e.u(alto - 1, 16);
    e.u(0, 1); // frame_id_numbers_present_flag
    e.u(0, 1); // use_128x128_superblock
    e.u(0, 1); // enable_filter_intra
    e.u(0, 1); // enable_intra_edge_filter
    e.u(0, 1); // enable_interintra_compound
    e.u(0, 1); // enable_masked_compound
    e.u(0, 1); // enable_warped_motion
    e.u(0, 1); // enable_dual_filter
    e.u(1, 1); // enable_order_hint
    e.u(0, 1); // enable_jnt_comp
    e.u(0, 1); // enable_ref_frame_mvs
    e.u(0, 1); // seq_choose_screen_content_tools
    e.u(0, 1); // seq_force_screen_content_tools
    e.u(BITS_DE_ORDEN - 1, 3); // order_hint_bits_minus_1
    e.u(0, 1); // enable_superres
    e.u(0, 1); // enable_cdef
    e.u(0, 1); // enable_restoration
    e.u(u32::from(m.diez_bits), 1); // high_bitdepth
    e.u(0, 1); // mono_chrome
    e.u(0, 1); // color_description_present_flag
    e.u(0, 1); // color_range
    e.u(0, 2); // chroma_sample_position
    e.u(0, 1); // separate_uv_delta_q
    e.u(0, 1); // film_grain_params_present
    e.cerrar();
    e
}

/// Lo que cambia de un cuadro a otro.
pub(super) struct Cambios {
    pub clave: bool,
    /// Los cuadros desde el último clave.
    pub orden: u32,
    pub q: u32,
    /// El nivel del filtro de bloques, de luma y de croma.
    pub filtro: (u32, u32),
}

/// Los bytes que ocupa el tamaño de la OBU del cuadro.
const BYTES_DE_TAMANO: usize = 4;

/// La OBU del cuadro hasta su única baldosa, con el tamaño en blanco. Cada
/// cuadro ocupa los ocho huecos y el siguiente lo toma en todas sus referencias.
pub(super) fn cuadro(c: &Cambios) -> Escrito {
    let mut e = Escrito::default();
    obu(&mut e, CUADRO);
    e.u(0, 32);
    e.u(0, 1); // show_existing_frame
    e.u(if c.clave { CLAVE } else { INTER }, 2); // frame_type
    e.u(1, 1); // show_frame
    if !c.clave {
        e.u(0, 1); // error_resilient_mode
    }
    e.u(0, 1); // disable_cdf_update
    e.u(0, 1); // frame_size_override_flag
    e.u(c.orden & ((1 << BITS_DE_ORDEN) - 1), BITS_DE_ORDEN); // order_hint
    if c.clave {
        e.u(0, 1); // render_and_frame_size_different
    } else {
        e.u(0, 3); // primary_ref_frame
        e.u(0xff, 8); // refresh_frame_flags
        e.u(0, 1); // frame_refs_short_signaling
        e.u(0, 7 * 3); // ref_frame_idx
        e.u(0, 1); // render_and_frame_size_different
        e.u(0, 1); // allow_high_precision_mv
        e.u(0, 1); // is_filter_switchable
        e.u(0, 2); // interpolation_filter: EIGHTTAP
        e.u(0, 1); // is_motion_mode_switchable
    }
    e.u(0, 1); // disable_frame_end_update_cdf
    e.u(1, 1); // uniform_tile_spacing_flag
    // Desde 128×128 siempre se pregunta si hay más columnas y más filas.
    e.u(0, 1); // increment_tile_cols_log2
    e.u(0, 1); // increment_tile_rows_log2
    e.u(c.q, 8); // base_q_idx
    e.u(0, 1); // DeltaQYDc
    e.u(0, 1); // DeltaQUDc
    e.u(0, 1); // DeltaQUAc
    e.u(0, 1); // using_qmatrix
    e.u(0, 1); // segmentation_enabled
    e.u(0, 1); // delta_q_present
    let (luma, croma) = c.filtro;
    e.u(luma, 6); // loop_filter_level[0]
    e.u(luma, 6); // loop_filter_level[1]
    if luma != 0 {
        e.u(croma, 6); // loop_filter_level[2]
        e.u(croma, 6); // loop_filter_level[3]
    }
    e.u(0, 3); // loop_filter_sharpness
    e.u(0, 1); // loop_filter_delta_enabled
    e.u(1, 1); // tx_mode_select
    if !c.clave {
        e.u(0, 1); // reference_select
    }
    e.u(0, 1); // reduced_tx_set
    if !c.clave {
        e.u(0, 7); // is_global
    }
    e.alinear();
    e
}

/// Escribe el tamaño de la OBU del cuadro, que empieza en `desde` y llega hasta
/// el final de `datos`. Dice si cabía.
pub(super) fn poner_tamano(datos: &mut [u8], desde: usize) -> bool {
    let sitio = desde + 1;
    let Some(largo) = datos.len().checked_sub(sitio + BYTES_DE_TAMANO).filter(|&n| n >> (7 * BYTES_DE_TAMANO) == 0) else {
        return false;
    };
    for (i, b) in datos.iter_mut().skip(sitio).take(BYTES_DE_TAMANO).enumerate() {
        let sigue = if i + 1 < BYTES_DE_TAMANO { 0x80 } else { 0 };
        *b = (largo >> (7 * i)) as u8 & 0x7f | sigue;
    }
    true
}
