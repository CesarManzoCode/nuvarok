//! H.265 (Main y Main 10): la parte del mensaje y las referencias, que se
//! encuentran por su orden de salida (POC).

use alloc::vec::Vec;

use video_flujo::Huecos;
use video_flujo::h265::{Cuadro, Escalado, Flujo};

use super::mensaje::Datos;
use super::norma::{Norma, Preparado, leido};
use crate::interfaz::{Falla, R};

const LARGO: usize = 296;
const REFERENCIAS: usize = 15;
/// Entrada de la lista de referencias sin usar, y de los conjuntos.
const SIN_REFERENCIA: u8 = 0x7f;
const FUERA_DEL_CONJUNTO: u8 = 0xff;
/// Dónde va cada conjunto (antes, después y de largo plazo), de 8 entradas.
const CONJUNTOS: [usize; 3] = [204, 212, 220];
/// Cómo se pasa de 10 a 8 bits al escribir NV12: con ruido.
pub const TRAMADO: u32 = 5;

pub struct Hevc {
    flujo: Flujo,
    /// El POC de cada referencia.
    huecos: Huecos<i32>,
    /// La salida es de 16 bits por muestra (P010).
    salida_10: bool,
}

/// Los anchos (o altos) de las teselas cuando van repartidas por igual, en
/// bloques grandes, menos uno. La última no se manda.
fn repartidas(total: u32, cuantas: u32) -> impl Iterator<Item = u32> {
    (0..cuantas.saturating_sub(1)).map(move |i| ((i + 1) * total / cuantas - i * total / cuantas).saturating_sub(1))
}

impl Hevc {
    pub fn nuevo(referencias: usize, salida_10: bool) -> Hevc {
        Hevc { flujo: Flujo::nuevo(), huecos: Huecos::nuevo(referencias + 1), salida_10 }
    }

    fn parte(&mut self, c: &Cuadro, destino: u32) -> R<(Datos, Escalado)> {
        let (s, p) = (&c.sps, &c.pps);
        let mut m = Datos::nuevos(LARGO);
        let sps = [
            s.scaling_list_enabled,
            s.amp,
            s.sao,
            s.pcm,
            s.pcm_loop_filter_disabled,
            s.long_term_present,
            s.temporal_mvp,
            s.strong_intra_smoothing,
            s.separate_colour_plane,
        ];
        let sps = sps.iter().enumerate().fold(u32::from(c.bits_del_rps != 0) << 11, |v, (i, &b)| v | u32::from(b) << i);
        m.u32(0, sps);
        let pps = [
            p.dependent_slice_segments,
            p.output_flag_present,
            p.sign_data_hiding,
            p.cabac_init_present,
            p.constrained_intra_pred,
            p.transform_skip,
            p.cu_qp_delta,
            p.slice_chroma_qp_offsets,
            p.weighted_pred,
            p.weighted_bipred,
            p.transquant_bypass,
            p.tiles,
            p.entropy_coding_sync,
            p.uniform_spacing,
            p.loop_filter_across_tiles,
            p.loop_filter_across_slices,
            p.deblocking_override,
            p.deblocking_disabled,
            p.lists_modification,
            p.slice_header_extension,
        ];
        m.u32(4, pps.iter().enumerate().fold(0, |v, (i, &b)| v | u32::from(b) << i));
        for (en, v) in [
            (8, s.chroma_format_idc),
            (9, s.bit_depth_luma_minus8),
            (10, s.bit_depth_chroma_minus8),
            (11, s.log2_max_poc_lsb_minus4),
            (12, s.max_dec_pic_buffering_minus1),
            (13, s.log2_min_cb_minus3),
            (14, s.log2_diff_cb),
            (15, s.log2_min_tb_minus2),
            (16, s.log2_diff_tb),
            (17, s.max_depth_inter),
            (18, s.max_depth_intra),
            (19, s.pcm_depth_luma_minus1),
            (20, s.pcm_depth_chroma_minus1),
            (21, s.log2_min_pcm_minus3),
            (22, s.log2_diff_pcm),
            (23, p.extra_slice_header_bits),
            (24, s.conjuntos.len().min(255) as u8),
            (25, s.largas.len().min(255) as u8),
            (26, p.num_ref_idx_l0_minus1),
            (27, p.num_ref_idx_l1_minus1),
            (28, p.cb_qp_offset as u8),
            (29, p.cr_qp_offset as u8),
            (30, p.beta_offset_div2 as u8),
            (31, p.tc_offset_div2 as u8),
            (32, p.diff_cu_qp_delta_depth),
            (33, p.columnas_minus1),
            (34, p.filas_minus1),
            (35, p.log2_parallel_merge_minus2),
            (116, p.init_qp_minus26 as u8),
            (117, c.delta_pocs_del_origen.min(255) as u8),
        ] {
            m.u8(en, u32::from(v));
        }
        if p.tiles && p.uniform_spacing {
            let ctb = 1u32 << s.log2_ctb().min(6);
            for (i, v) in repartidas(s.width.div_ceil(ctb), u32::from(p.columnas_minus1) + 1).take(19).enumerate() {
                m.u16(36 + i * 2, v);
            }
            for (i, v) in repartidas(s.height.div_ceil(ctb), u32::from(p.filas_minus1) + 1).take(21).enumerate() {
                m.u16(74 + i * 2, v);
            }
        } else if p.tiles {
            for (i, v) in p.anchos_minus1.iter().enumerate() {
                m.u16(36 + i * 2, u32::from(*v));
            }
            for (i, v) in p.altos_minus1.iter().enumerate() {
                m.u16(74 + i * 2, u32::from(*v));
            }
        }
        m.u32(120, c.poc as u32);

        // La lista de referencias: el hueco y el POC de cada una.
        let lista: Vec<(usize, i32)> =
            self.huecos.ocupados().filter(|(_, b, _)| *b != destino).map(|(h, _, &poc)| (h, poc)).take(REFERENCIAS).collect();
        for i in 0..16 {
            let (hueco, poc) = lista.get(i).map_or((SIN_REFERENCIA, 0), |&(h, poc)| (h as u8, poc));
            m.u8(124 + i, u32::from(hueco));
            m.u32(140 + i * 4, poc as u32);
        }
        let mascara_lsb = (1i64 << (u32::from(s.log2_max_poc_lsb_minus4) + 4).min(16)) - 1;
        let donde = |poc: i32, entero: bool| -> R<u8> {
            let cumple = |p: i32| if entero { p == poc } else { i64::from(p) & mascara_lsb == i64::from(poc) & mascara_lsb };
            lista.iter().position(|&(_, p)| cumple(p)).map(|i| i as u8).ok_or_else(|| {
                Falla::nueva(alloc::format!("H.265: falta la referencia de POC {poc}: hay que seguir desde un cuadro clave"))
            })
        };
        let antes: Vec<R<u8>> = c.antes.iter().map(|&poc| donde(poc, true)).collect();
        let despues: Vec<R<u8>> = c.despues.iter().map(|&poc| donde(poc, true)).collect();
        let largas: Vec<R<u8>> = c.largas.iter().filter(|l| l.usada).map(|l| donde(l.poc, l.con_msb)).collect();
        for (desde, conjunto) in CONJUNTOS.into_iter().zip([antes, despues, largas]) {
            m.bytes(desde, &[FUERA_DEL_CONJUNTO; 8]);
            for (i, v) in conjunto.into_iter().take(8).enumerate() {
                m.u8(desde + i, u32::from(v?));
            }
        }

        let e = if s.scaling_list_enabled { p.escalado.unwrap_or(s.escalado) } else { Escalado::PLANO };
        m.bytes(228, &e.dc_16);
        m.bytes(234, &e.dc_32);
        // highestTid y si ningún otro cuadro lo usa.
        m.u8(236, 0xff);
        m.u8(237, u32::from(!c.referencia));
        if s.bit_depth_luma_minus8 != 0 || s.bit_depth_chroma_minus8 != 0 {
            if self.salida_10 {
                // P010 con los bits arriba.
                m.u8(238, 1);
                m.u8(239, 1);
            } else {
                m.u8(240, TRAMADO);
                m.u8(241, TRAMADO);
            }
        }
        m.u32(276, c.bits_del_rps);
        let actual = leido("H.265", self.huecos.ocupar(destino, c.poc))?;
        m.u8(118, actual as u32);
        Ok((m, e))
    }
}

impl Norma for Hevc {
    fn preparar(&mut self, datos: &[u8], destino: u32, referencias: &[u32]) -> R<Vec<Preparado>> {
        let c = leido("H.265", self.flujo.cuadro(datos))?;
        let s = &c.sps;
        let bits = s.bit_depth_luma_minus8.max(s.bit_depth_chroma_minus8).saturating_add(8);
        if bits > 10 || s.chroma_format_idc != 1 {
            return Err(Falla::nueva("H.265: el motor solo lee 4:2:0 de 8 y 10 bits"));
        }
        if bits == 8 && self.salida_10 {
            return Err(Falla::nueva("H.265: un flujo de 8 bits se decodifica a NV12"));
        }
        if c.idr {
            self.huecos.vaciar();
        }
        self.huecos.retener(referencias);
        let (ancho, alto) = (s.width, s.height);
        let (m, e) = self.parte(&c, destino)?;
        let mut tabla = Vec::with_capacity(992);
        e.de_4.iter().for_each(|l| tabla.extend_from_slice(l));
        e.de_8.iter().for_each(|l| tabla.extend_from_slice(l));
        e.de_16.iter().for_each(|l| tabla.extend_from_slice(l));
        e.de_32.iter().for_each(|l| tabla.extend_from_slice(l));
        Ok(alloc::vec![Preparado { flujo: datos.to_vec(), parte: m.0, tabla, ancho, alto, bits }])
    }
}
