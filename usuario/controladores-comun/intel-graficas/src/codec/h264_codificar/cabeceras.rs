//! Las cabeceras de H.264 que escribe el codificador: la de secuencia, la de
//! imagen y la de la porción (ITU-T H.264, apartado 7.3), con su código de
//! inicio y sin bytes de prevención, que los mete el motor.

use alloc::vec::Vec;

/// Bits escritos de mayor a menor.
#[derive(Default)]
pub(super) struct Escrito {
    bytes: Vec<u8>,
    bits: usize,
}

impl Escrito {
    pub fn de_bytes(b: &[u8]) -> Escrito {
        Escrito { bytes: b.to_vec(), bits: b.len() * 8 }
    }

    /// Una NAL nueva, con su código de inicio.
    fn nal(referencia: u32, tipo: u32) -> Escrito {
        let mut e = Escrito::de_bytes(&[0, 0, 0, 1]);
        e.u(referencia << 5 | tipo, 8);
        e
    }

    fn u(&mut self, v: u32, n: u32) {
        for i in (0..n).rev() {
            let resto = self.bits % 8;
            if resto == 0 {
                self.bytes.push(0);
            }
            if v >> i & 1 != 0
                && let Some(b) = self.bytes.last_mut()
            {
                *b |= 0x80 >> resto;
            }
            self.bits += 1;
        }
    }

    /// Exp-Golomb sin signo.
    fn ue(&mut self, v: u32) {
        let x = v.saturating_add(1);
        let n = x.ilog2();
        self.u(0, n);
        self.u(x, n + 1);
    }

    /// Exp-Golomb con signo.
    fn se(&mut self, v: i32) {
        let n = if v > 0 { 2 * v.unsigned_abs() - 1 } else { 2 * v.unsigned_abs() };
        self.ue(n);
    }

    /// `rbsp_trailing_bits`.
    fn cerrar(&mut self) {
        self.u(1, 1);
        while self.bits % 8 != 0 {
            self.u(0, 1);
        }
    }

    pub fn largo(&self) -> usize {
        self.bits
    }

    /// En palabras, con los bytes en el orden del flujo.
    pub fn palabras(&self) -> Vec<u32> {
        self.bytes
            .chunks(4)
            .map(|c| {
                let mut b = [0u8; 4];
                b[..c.len()].copy_from_slice(c);
                u32::from_le_bytes(b)
            })
            .collect()
    }
}

/// La cabecera de secuencia: perfil principal, números de cuadro de 8 bits, el
/// orden de salida igual al de decodificación y una referencia.
pub(super) fn secuencia(ancho: u32, alto: u32, nivel: u8) -> Escrito {
    let mut e = Escrito::nal(3, 7);
    e.u(77, 8);
    e.u(0, 8);
    e.u(u32::from(nivel), 8);
    e.ue(0); // seq_parameter_set_id
    e.ue(4); // log2_max_frame_num_minus4
    e.ue(2); // pic_order_cnt_type
    e.ue(1); // max_num_ref_frames
    e.u(0, 1); // gaps_in_frame_num_value_allowed_flag
    e.ue(ancho.div_ceil(16) - 1);
    e.ue(alto.div_ceil(16) - 1);
    e.u(1, 1); // frame_mbs_only_flag
    e.u(1, 1); // direct_8x8_inference_flag
    let (derecha, abajo) = (ancho.next_multiple_of(16) - ancho, alto.next_multiple_of(16) - alto);
    if derecha != 0 || abajo != 0 {
        e.u(1, 1);
        e.ue(0);
        e.ue(derecha / 2);
        e.ue(0);
        e.ue(abajo / 2);
    } else {
        e.u(0, 1);
    }
    e.u(0, 1); // vui_parameters_present_flag
    e.cerrar();
    e
}

/// La cabecera de imagen: CABAC y el QP de partida.
pub(super) fn imagen(qp: u32) -> Escrito {
    let mut e = Escrito::nal(3, 8);
    e.ue(0); // pic_parameter_set_id
    e.ue(0); // seq_parameter_set_id
    e.u(1, 1); // entropy_coding_mode_flag
    e.u(0, 1); // bottom_field_pic_order_in_frame_present_flag
    e.ue(0); // num_slice_groups_minus1
    e.ue(0); // num_ref_idx_l0_default_active_minus1
    e.ue(0); // num_ref_idx_l1_default_active_minus1
    e.u(0, 3); // weighted_pred_flag, weighted_bipred_idc
    e.se(qp as i32 - 26);
    e.se(0); // pic_init_qs_minus26
    e.se(0); // chroma_qp_index_offset
    e.u(1, 1); // deblocking_filter_control_present_flag
    e.u(0, 2); // constrained_intra_pred_flag, redundant_pic_cnt_present_flag
    e.cerrar();
    e
}

/// La cabecera de la única porción, sin el primer cero de su código de inicio,
/// que va aparte. Los datos siguen en el bit donde acaba.
pub(super) fn porcion(clave: bool, numero: u32, idr: u32, delta_qp: i32) -> Escrito {
    let mut e = Escrito::de_bytes(&[0, 0, 1]);
    e.u(if clave { 3 << 5 | 5 } else { 2 << 5 | 1 }, 8);
    e.ue(0); // first_mb_in_slice
    e.ue(if clave { 2 } else { 0 }); // slice_type
    e.ue(0); // pic_parameter_set_id
    e.u(numero, 8); // frame_num
    if clave {
        e.ue(idr);
        e.u(0, 2); // no_output_of_prior_pics_flag, long_term_reference_flag
    } else {
        // Sin otra cuenta de referencias ni reordenar la lista; ventana móvil.
        e.u(0, 3);
        e.ue(0); // cabac_init_idc
    }
    e.se(delta_qp); // slice_qp_delta
    e.ue(0); // disable_deblocking_filter_idc
    e.se(0); // slice_alpha_c0_offset_div2
    e.se(0); // slice_beta_offset_div2
    e
}
