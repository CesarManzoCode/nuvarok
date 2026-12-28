//! H.264: la parte del mensaje y lo que hay que recordar de las referencias.

use alloc::vec::Vec;

use video_flujo::Huecos;
use video_flujo::h264::{Cuadro, Flujo, Orden};

use super::mensaje::Datos;
use super::norma::{Norma, Preparado, leido};
use crate::interfaz::{Falla, R};

const LARGO: usize = 1124;
/// Referencias que caben en el mensaje.
const REFERENCIAS: usize = 16;

#[derive(Clone, Copy)]
struct Referencia {
    frame_num: u32,
    poc: [i32; 2],
    /// Su índice de largo plazo.
    larga: Option<u32>,
}

pub struct Avc {
    flujo: Flujo,
    huecos: Huecos<Referencia>,
}

impl Avc {
    /// Con sitio para `referencias` imágenes y la que se escribe.
    pub fn nuevo(referencias: usize) -> Avc {
        Avc { flujo: Flujo::nuevo(), huecos: Huecos::nuevo(referencias + 1) }
    }

    /// Aplica lo que el cuadro ordena sobre las referencias que quedan.
    fn marcar(&mut self, c: &Cuadro, actual: usize) {
        let maximo = 1u32 << (u32::from(c.sps.log2_max_frame_num_minus4) + 4).min(16);
        for orden in &c.ordenes {
            match *orden {
                Orden::CortaALarga { diferencia, indice } => {
                    let buscado = (c.frame_num % maximo + maximo - diferencia % maximo) % maximo;
                    let hueco = self
                        .huecos
                        .ocupados()
                        .find(|(h, _, r)| *h != actual && r.larga.is_none() && r.frame_num == buscado)
                        .map(|(h, _, _)| h);
                    if let Some(r) = hueco.and_then(|h| self.huecos.datos_mut(h)) {
                        r.larga = Some(indice);
                    }
                }
                Orden::ActualLarga(indice) => {
                    if let Some(r) = self.huecos.datos_mut(actual) {
                        r.larga = Some(indice);
                    }
                }
                // Lo que deja de ser referencia lo dice el que llama.
                Orden::CortaFuera { .. } | Orden::TopeLargo(_) => {}
                Orden::Todo => {
                    if let Some(r) = self.huecos.datos_mut(actual) {
                        // La cuenta vuelve a empezar en este cuadro.
                        let base = r.poc[0].min(r.poc[1]);
                        r.frame_num = 0;
                        r.poc = [r.poc[0].saturating_sub(base), r.poc[1].saturating_sub(base)];
                    }
                }
            }
        }
        if c.idr && c.idr_larga {
            if let Some(r) = self.huecos.datos_mut(actual) {
                r.larga = Some(0);
            }
        }
    }
}

impl Norma for Avc {
    fn preparar(&mut self, datos: &[u8], destino: u32, referencias: &[u32]) -> R<Vec<Preparado>> {
        let c = leido("H.264", self.flujo.cuadro(datos))?;
        let (s, p) = (&c.sps, &c.pps);
        if s.bit_depth_luma_minus8 != 0 || s.bit_depth_chroma_minus8 != 0 || s.chroma_format_idc != 1 {
            return Err(Falla::nueva("H.264: el motor solo lee 4:2:0 de 8 bits"));
        }
        let perfil = match s.profile_idc {
            66 => 0,
            77 | 88 => 1,
            100 => 2,
            n => return Err(Falla::nueva(alloc::format!("H.264: el motor no lee el perfil {n}"))),
        };
        if c.idr {
            self.huecos.vaciar();
        }
        self.huecos.retener(referencias);

        let mut m = Datos::nuevos(LARGO);
        m.u32(0, perfil);
        m.u32(4, u32::from(s.level_idc));
        // Los bits 0 a 5 del SPS y el 7, que anuncia los campos de extensión.
        let sps = u32::from(s.direct_8x8_inference)
            | u32::from(s.mb_adaptive_frame_field) << 1
            | u32::from(s.frame_mbs_only) << 2
            | u32::from(s.delta_pic_order_always_zero) << 3
            | u32::from(s.gaps_allowed) << 5
            | 1 << 7;
        m.u32(8, sps);
        let pps = u32::from(p.transform_8x8_mode)
            | u32::from(p.redundant_pic_cnt_present) << 1
            | u32::from(p.constrained_intra_pred) << 2
            | u32::from(p.deblocking_control_present) << 3
            | u32::from(p.weighted_bipred_idc) << 4
            | u32::from(p.weighted_pred) << 6
            | u32::from(p.bottom_field_pic_order_present) << 7
            | u32::from(p.entropy_coding_mode) << 8;
        m.u32(12, pps);
        for (en, v) in [
            (16, s.chroma_format_idc),
            (19, s.log2_max_frame_num_minus4),
            (20, s.pic_order_cnt_type),
            (21, s.log2_max_poc_lsb_minus4),
            (22, s.max_num_ref_frames),
            (24, p.pic_init_qp_minus26 as u8),
            (25, p.pic_init_qs_minus26 as u8),
            (26, p.chroma_qp_index_offset as u8),
            (27, p.second_chroma_qp_index_offset as u8),
            (28, p.num_slice_groups_minus1),
            (29, p.slice_group_map_type),
            (30, p.num_ref_idx_l0_minus1),
            (31, p.num_ref_idx_l1_minus1),
        ] {
            m.u8(en, u32::from(v));
        }
        m.u16(32, u32::from(p.slice_group_change_rate_minus1));
        m.u32(260, c.frame_num);
        m.u32(328, c.poc[0] as u32);
        m.u32(332, c.poc[1] as u32);

        let mut cuantas = 0;
        let mut usadas = 0u32;
        m.bytes(472, &[0xff; REFERENCIAS]);
        for (i, (hueco, _, r)) in self.huecos.ocupados().filter(|(_, b, _)| *b != destino).take(REFERENCIAS).enumerate() {
            let larga = if r.larga.is_some() { 0x80 } else { 0 };
            m.u8(472 + i, hueco as u32 | larga);
            m.u32(264 + i * 4, r.larga.unwrap_or(r.frame_num));
            m.u32(336 + i * 8, r.poc[0] as u32);
            m.u32(340 + i * 8, r.poc[1] as u32);
            usadas |= 3 << (2 * i);
            cuantas += 1;
        }
        let actual = leido(
            "H.264",
            self.huecos.ocupar(destino, Referencia { frame_num: c.frame_num, poc: c.poc, larga: None }),
        )?;
        m.u32(464, actual as u32);
        m.u32(468, cuantas);
        m.u32(1120, usadas);
        if c.referencia {
            self.marcar(&c, actual);
        }

        let mut tabla = Vec::with_capacity(224);
        p.escalado.de_4.iter().for_each(|l| tabla.extend_from_slice(l));
        p.escalado.de_8.iter().for_each(|l| tabla.extend_from_slice(l));
        Ok(alloc::vec![Preparado { flujo: datos.to_vec(), parte: m.0, tabla, ancho: s.ancho(), alto: s.alto(), bits: 8 }])
    }
}
