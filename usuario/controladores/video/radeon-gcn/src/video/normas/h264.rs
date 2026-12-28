//! H.264 para UVD: descripción del cuadro, listas de escalado, rebanadas,
//! memoria de referencias según el nivel y la marca de las referencias
//! (7.4.3.3) de las imágenes que el cliente nombra.

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::Fallo;
use video_flujo::Huecos;
use video_flujo::bits::unidades;
use video_flujo::h264::{Escalado, Flujo, Orden};

use super::{
    Campos, Condiciones, Cuadro, TIPO_H264, TIPO_H264_RAPIDO, con_inicio, flujo_malo, imagen, macrobloques, sin_soporte,
};
use crate::video::uvd::{Generacion, es_polaris};

#[derive(Clone, Copy)]
struct Referencia {
    frame_num: u32,
    poc: [i32; 2],
    /// Índice de largo plazo, si lo es.
    larga: Option<u32>,
}

pub struct Estado {
    flujo: Flujo,
    huecos: Huecos<Referencia>,
}

impl Estado {
    pub fn nuevo() -> Estado {
        Estado { flujo: Flujo::nuevo(), huecos: Huecos::nuevo(17) }
    }

    pub fn olvidar(&mut self) {
        self.huecos.vaciar();
    }

    pub fn cuadro(
        &mut self,
        cond: Condiciones,
        datos: &[u8],
        destino: u32,
        referencias: &[u32],
    ) -> Result<Cuadro, Fallo> {
        let c = self.flujo.cuadro(datos).map_err(flujo_malo)?;
        let (sps, pps) = (&c.sps, &c.pps);
        let perfil = match sps.profile_idc {
            66 => 0,
            77 => 1,
            100 => 2,
            otro => return Err(sin_soporte(&format!("UVD no decodifica el perfil {otro} de H.264"))),
        };
        if sps.chroma_format_idc != 1 || sps.bit_depth_luma_minus8 != 0 || sps.bit_depth_chroma_minus8 != 0 {
            return Err(sin_soporte("UVD solo decodifica H.264 4:2:0 de 8 bits"));
        }
        if cond.diez_bits {
            return Err(sin_soporte("un flujo de 8 bits no se escribe en un destino P010"));
        }
        let nivel_tope = if cond.generacion < Generacion::V5 { 41 } else { 52 };
        if sps.level_idc > nivel_tope {
            return Err(sin_soporte(&format!("el nivel {} de H.264 pasa del {nivel_tope} de este UVD", sps.level_idc)));
        }
        let (ancho, alto) = (sps.ancho(), sps.alto());

        self.huecos.retener(referencias);
        let mut nombradas: Vec<Referencia> = Vec::new();
        if !c.idr {
            for &r in referencias {
                let (_, meta) = self
                    .huecos
                    .buscar(r)
                    .ok_or_else(|| flujo_malo("se nombra como referencia un búfer que no se decodificó"))?;
                nombradas.push(*meta);
            }
        }
        if nombradas.len() > 16 {
            return Err(flujo_malo("H.264 no admite más de 16 referencias"));
        }

        // Las marcas del cuadro actúan sobre las anteriores.
        let tope = 1u32 << (u32::from(sps.log2_max_frame_num_minus4) + 4).min(16);
        let mut propia = if c.idr_larga { Some(0) } else { None };
        let mut olvidar_largas: Option<u32> = None;
        for orden in &c.ordenes {
            match *orden {
                Orden::CortaALarga { diferencia, indice } => {
                    let buscada = c.frame_num.wrapping_sub(diferencia) & (tope - 1);
                    let hueco = self
                        .huecos
                        .ocupados()
                        .find(|(_, _, m)| m.larga.is_none() && m.frame_num == buscada)
                        .map(|(i, _, _)| i);
                    if let Some(m) = hueco.and_then(|i| self.huecos.datos_mut(i)) {
                        m.larga = Some(indice);
                    }
                }
                Orden::ActualLarga(indice) => propia = Some(indice),
                Orden::TopeLargo(desde) => olvidar_largas = Some(desde),
                // Las que valen las nombra el cliente en cada cuadro.
                Orden::CortaFuera { .. } | Orden::Todo => {}
            }
        }
        if let Some(desde) = olvidar_largas {
            // Las que sobran dejan de contar aunque el cliente las nombre.
            for i in 0..self.huecos.cuantos() {
                if let Some(m) = self.huecos.datos_mut(i) {
                    if m.larga.is_some_and(|l| l.saturating_add(1) > desde) {
                        m.larga = None;
                    }
                }
            }
        }

        let (ancho_mb, alto_mb) = macrobloques(ancho, alto);
        let por_cuadro = (ancho_mb * alto_mb).max(1);
        let del_nivel: u64 = match sps.level_idc {
            30 => 8_100,
            31 => 18_000,
            32 => 20_480,
            41 => 32_768,
            42 => 34_816,
            50 => 110_400,
            _ => 184_320,
        };
        let pedidas = u64::from(sps.max_num_ref_frames) + 1;
        let cuadros = (del_nivel / por_cuadro + 1).min(17).max(pedidas);
        let rapido = cond.generacion >= Generacion::V5;
        let alineacion = if rapido { 256 } else { 64 };
        let de_contexto = (por_cuadro * 192).next_multiple_of(alineacion) * cuadros;
        let mut dpb = imagen(ancho, alto) * cuadros;
        // Polaris lleva el contexto de macrobloque en un búfer aparte.
        let contexto = if es_polaris(cond.chip) {
            (por_cuadro * 192).next_multiple_of(256) * cuadros
        } else {
            dpb += de_contexto + (por_cuadro * 32).next_multiple_of(alineacion);
            0
        };

        let escalado: Escalado = pps.escalado;
        let mut m = Campos::default();
        m.u32(perfil);
        m.u32(u32::from(sps.level_idc));
        m.u32(
            u32::from(sps.direct_8x8_inference)
                | u32::from(sps.mb_adaptive_frame_field) << 1
                | u32::from(sps.frame_mbs_only) << 2
                | u32::from(sps.delta_pic_order_always_zero) << 3
                | u32::from(sps.gaps_allowed) << 5,
        );
        m.u32(
            u32::from(pps.transform_8x8_mode)
                | u32::from(pps.redundant_pic_cnt_present) << 1
                | u32::from(pps.constrained_intra_pred) << 2
                | u32::from(pps.deblocking_control_present) << 3
                | u32::from(pps.weighted_bipred_idc & 3) << 4
                | u32::from(pps.weighted_pred) << 6
                | u32::from(pps.bottom_field_pic_order_present) << 7
                | u32::from(pps.entropy_coding_mode) << 8,
        );
        for v in [sps.chroma_format_idc, 0, 0, sps.log2_max_frame_num_minus4] {
            m.u8(v);
        }
        for v in [sps.pic_order_cnt_type, sps.log2_max_poc_lsb_minus4, sps.max_num_ref_frames, 0] {
            m.u8(v);
        }
        for v in [
            pps.pic_init_qp_minus26,
            pps.pic_init_qs_minus26,
            pps.chroma_qp_index_offset,
            pps.second_chroma_qp_index_offset,
        ] {
            m.u8(v as u8);
        }
        for v in [
            pps.num_slice_groups_minus1,
            pps.slice_group_map_type,
            pps.num_ref_idx_l0_minus1,
            pps.num_ref_idx_l1_minus1,
        ] {
            m.u8(v);
        }
        m.u16(pps.slice_group_change_rate_minus1);
        m.u16(0);
        let mut tabla = Vec::with_capacity(224);
        tabla.extend(escalado.de_4.iter().flatten());
        tabla.extend(escalado.de_8.iter().flatten());
        m.bytes(&tabla);
        m.u32(c.frame_num);
        // Los números y órdenes de las referencias, en el orden que las nombra
        // el cliente; las de largo plazo van con su índice.
        for i in 0..16 {
            m.u32(nombradas.get(i).map_or(0, |r| r.larga.unwrap_or(r.frame_num)));
        }
        m.i32(c.poc[0]);
        m.i32(c.poc[1]);
        for i in 0..16 {
            let poc = nombradas.get(i).map_or([0, 0], |r| r.poc);
            m.i32(poc[0]);
            m.i32(poc[1]);
        }
        m.u32(c.frame_num);

        let trozos = unidades(datos).into_iter().filter(|u| matches!(u.first().map(|b| b & 0x1f), Some(1..=5)));
        let datos = con_inicio(trozos);
        if datos.is_empty() {
            return Err(flujo_malo("el cuadro no trae rebanadas"));
        }
        if c.referencia {
            let meta = Referencia { frame_num: c.frame_num, poc: c.poc, larga: propia };
            self.huecos.ocupar(destino, meta).map_err(flujo_malo)?;
        }
        Ok(Cuadro {
            tipo: if rapido { TIPO_H264_RAPIDO } else { TIPO_H264 },
            ancho,
            alto,
            cuerpo: m.0,
            tabla: rapido.then_some(tabla),
            datos,
            dpb,
            contexto,
            clave: c.idr,
        })
    }
}
