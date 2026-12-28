//! Las cabeceras de HEVC que escribe el módulo: VPS, SPS, PPS y la de la
//! porción, con las mismas decisiones que lleva `HCP_PIC_STATE`.

use crate::codec::escrito::Escrito;

const VPS: u32 = 32;
const SPS: u32 = 33;
const PPS: u32 = 34;
const IDR_W_RADL: u32 = 19;
const TRAIL_R: u32 = 1;

/// Los tipos de porción.
const B: u32 = 0;
const I: u32 = 2;

/// Los bits del orden de salida que lleva cada porción.
const BITS_DE_ORDEN: u32 = 8;

/// Lo que las cabeceras dicen del video.
pub(super) struct Medidas {
    /// Lo que se ve.
    pub visible: (u32, u32),
    /// Lo que se codifica: múltiplo de 8.
    pub tamano: (u32, u32),
    pub diez_bits: bool,
}

/// Una NAL nueva, con su código de inicio.
fn nal(tipo: u32) -> Escrito {
    let mut e = Escrito::de_bytes(&[0, 0, 0, 1]);
    e.u(tipo << 9 | 1, 16); // capa 0, nuh_temporal_id_plus1 = 1
    e
}

/// Los niveles, en treintavos, y las muestras de luma de su cuadro mayor.
const NIVELES: [(u32, u32); 4] = [(90, 552_960), (93, 983_040), (123, 2_228_224), (153, 8_912_896)];

/// El primer nivel donde caben el cuadro y sus lados.
fn nivel((ancho, alto): (u32, u32)) -> u32 {
    let lado = ancho.max(alto);
    let cabe = |maximo: u32| ancho * alto <= maximo && lado * lado <= 8 * maximo;
    NIVELES.iter().find(|(_, maximo)| cabe(*maximo)).map_or(183, |(n, _)| *n)
}

/// `profile_tier_level`: Main o Main 10, escalón principal.
fn perfil(e: &mut Escrito, m: &Medidas) {
    let perfil = if m.diez_bits { 2 } else { 1 };
    e.u(perfil, 8); // general_profile_space, general_tier_flag, general_profile_idc
    // general_profile_compatibility_flag[j]: Main vale también como Main 10.
    e.u(if m.diez_bits { 1 << 29 } else { 1 << 30 | 1 << 29 }, 32);
    e.u(0b1011, 4); // progresivo, sin entrelazar, sin empaquetar y solo cuadros
    e.u(0, 32); // general_reserved_zero_43bits, general_inbld_flag
    e.u(0, 12);
    e.u(nivel(m.tamano), 8);
}

/// Cuántos cuadros se guardan: el de ahora y el anterior, sin reordenar.
fn almacen(e: &mut Escrito) {
    e.u(1, 1); // sub_layer_ordering_info_present_flag
    e.ue(1); // max_dec_pic_buffering_minus1
    e.ue(0); // max_num_reorder_pics
    e.ue(0); // max_latency_increase_plus1
}

pub(super) fn vps(m: &Medidas) -> Escrito {
    let mut e = nal(VPS);
    e.u(0, 4); // vps_video_parameter_set_id
    e.u(3, 2); // vps_base_layer_internal_flag, vps_base_layer_available_flag
    e.u(0, 6); // vps_max_layers_minus1
    e.u(0, 3); // vps_max_sub_layers_minus1
    e.u(1, 1); // vps_temporal_id_nesting_flag
    e.u(0xffff, 16);
    perfil(&mut e, m);
    almacen(&mut e);
    e.u(0, 6); // vps_max_layer_id
    e.ue(0); // vps_num_layer_sets_minus1
    e.u(0, 1); // vps_timing_info_present_flag
    e.u(0, 1); // vps_extension_flag
    e.cerrar();
    e
}

pub(super) fn sps(m: &Medidas) -> Escrito {
    let mut e = nal(SPS);
    e.u(0, 4); // sps_video_parameter_set_id
    e.u(0, 3); // sps_max_sub_layers_minus1
    e.u(1, 1); // sps_temporal_id_nesting_flag
    perfil(&mut e, m);
    e.ue(0); // sps_seq_parameter_set_id
    e.ue(1); // chroma_format_idc
    e.ue(m.tamano.0);
    e.ue(m.tamano.1);
    let (derecha, abajo) = (m.tamano.0 - m.visible.0, m.tamano.1 - m.visible.1);
    let recorta = derecha != 0 || abajo != 0;
    e.u(u32::from(recorta), 1); // conformance_window_flag
    if recorta {
        e.ue(0);
        e.ue(derecha / 2);
        e.ue(0);
        e.ue(abajo / 2);
    }
    let bits = if m.diez_bits { 2 } else { 0 };
    e.ue(bits); // bit_depth_luma_minus8
    e.ue(bits); // bit_depth_chroma_minus8
    e.ue(BITS_DE_ORDEN - 4); // log2_max_pic_order_cnt_lsb_minus4
    almacen(&mut e);
    e.ue(0); // bloques de codificación desde 8
    e.ue(3); // hasta 64
    e.ue(0); // transformadas desde 4
    e.ue(3); // hasta 32
    e.ue(2); // max_transform_hierarchy_depth_inter
    e.ue(2); // max_transform_hierarchy_depth_intra
    e.u(0, 1); // scaling_list_enabled_flag
    e.u(1, 1); // amp_enabled_flag
    e.u(1, 1); // sample_adaptive_offset_enabled_flag
    e.u(0, 1); // pcm_enabled_flag
    e.ue(0); // num_short_term_ref_pic_sets
    e.u(0, 1); // long_term_ref_pics_present_flag
    e.u(0, 1); // sps_temporal_mvp_enabled_flag
    e.u(0, 1); // strong_intra_smoothing_enabled_flag
    e.u(0, 1); // vui_parameters_present_flag
    e.u(0, 1); // sps_extension_present_flag
    e.cerrar();
    e
}

pub(super) fn pps(qp: u32) -> Escrito {
    let mut e = nal(PPS);
    e.ue(0); // pps_pic_parameter_set_id
    e.ue(0); // pps_seq_parameter_set_id
    e.u(0, 1); // dependent_slice_segments_enabled_flag
    e.u(0, 1); // output_flag_present_flag
    e.u(0, 3); // num_extra_slice_header_bits
    e.u(0, 1); // sign_data_hiding_enabled_flag
    e.u(0, 1); // cabac_init_present_flag
    e.ue(0); // num_ref_idx_l0_default_active_minus1
    e.ue(0); // num_ref_idx_l1_default_active_minus1
    e.se(qp as i32 - 26); // init_qp_minus26
    e.u(0, 1); // constrained_intra_pred_flag
    e.u(0, 1); // transform_skip_enabled_flag
    e.u(1, 1); // cu_qp_delta_enabled_flag: VDEnc lo exige
    e.ue(0); // diff_cu_qp_delta_depth
    e.se(0); // pps_cb_qp_offset
    e.se(0); // pps_cr_qp_offset
    e.u(0, 1); // pps_slice_chroma_qp_offsets_present_flag
    e.u(0, 2); // weighted_pred_flag, weighted_bipred_flag
    e.u(0, 1); // transquant_bypass_enabled_flag
    e.u(0, 1); // tiles_enabled_flag
    e.u(0, 1); // entropy_coding_sync_enabled_flag
    e.u(0, 1); // pps_loop_filter_across_slices_enabled_flag
    e.u(0, 1); // deblocking_filter_control_present_flag
    e.u(0, 1); // pps_scaling_list_data_present_flag
    e.u(0, 1); // lists_modification_present_flag
    e.ue(0); // log2_parallel_merge_level_minus2
    e.u(0, 1); // slice_segment_header_extension_present_flag
    e.u(0, 1); // pps_extension_present_flag
    e.cerrar();
    e
}

/// La cabecera de la única porción, con su alineación: tras ella van los datos.
/// `orden`, el de salida desde el último cuadro clave.
pub(super) fn porcion(clave: bool, orden: u32, delta_qp: i32) -> Escrito {
    let mut e = nal(if clave { IDR_W_RADL } else { TRAIL_R });
    e.u(1, 1); // first_slice_segment_in_pic_flag
    if clave {
        e.u(0, 1); // no_output_of_prior_pics_flag
    }
    e.ue(0); // slice_pic_parameter_set_id
    e.ue(if clave { I } else { B });
    if !clave {
        e.u(orden & ((1 << BITS_DE_ORDEN) - 1), BITS_DE_ORDEN); // slice_pic_order_cnt_lsb
        e.u(0, 1); // short_term_ref_pic_set_sps_flag
        e.ue(1); // num_negative_pics
        e.ue(0); // num_positive_pics
        e.ue(0); // delta_poc_s0_minus1
        e.u(1, 1); // used_by_curr_pic_s0_flag
    }
    e.u(3, 2); // slice_sao_luma_flag, slice_sao_chroma_flag
    if !clave {
        e.u(0, 1); // num_ref_idx_active_override_flag
        e.u(0, 1); // mvd_l1_zero_flag
        e.ue(0); // five_minus_max_num_merge_cand
    }
    e.se(delta_qp); // slice_qp_delta
    e.cerrar(); // byte_alignment
    e
}
