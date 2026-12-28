//! H.265 para UVD 6 (Fiji, Carrizo, Stoney y Polaris; 10 bits desde Stoney):
//! descripción del cuadro, conjunto de referencias como índices a la lista de
//! imágenes, tabla de escalado y memoria de contexto.

use alloc::vec::Vec;

use controlador::fallo::Fallo;
use video_flujo::Huecos;
use video_flujo::bits::unidades;
use video_flujo::h265::{Cuadro as Leido, Escalado, Flujo};

use super::{Campos, Condiciones, Cuadro, TIPO_H265, con_inicio, flujo_malo, sin_soporte};
use crate::chip::Chip;
use crate::video::uvd::es_polaris;

/// Los huecos de referencia del mensaje.
const HUECOS: usize = 16;
/// Lo que va en la lista donde no hay imagen.
const NINGUNA: u8 = 0x7f;

pub struct Estado {
    flujo: Flujo,
    /// El POC de cada imagen de referencia.
    huecos: Huecos<i32>,
}

impl Estado {
    pub fn nuevo() -> Estado {
        Estado { flujo: Flujo::nuevo(), huecos: Huecos::nuevo(HUECOS) }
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
        let diez = sps.bit_depth_luma_minus8 != 0 || sps.bit_depth_chroma_minus8 != 0;
        if sps.chroma_format_idc != 1
            || !matches!(sps.bit_depth_luma_minus8, 0 | 2)
            || !matches!(sps.bit_depth_chroma_minus8, 0 | 2)
        {
            return Err(sin_soporte("UVD solo decodifica H.265 4:2:0 de 8 o 10 bits"));
        }
        if diez && !(cond.chip == Chip::Stoney || es_polaris(cond.chip)) {
            return Err(sin_soporte("este UVD no decodifica H.265 de 10 bits"));
        }
        if !diez && cond.diez_bits {
            return Err(sin_soporte("un flujo de 8 bits no se escribe en un destino P010"));
        }
        if sps.width < 16 || sps.height < 16 || sps.width > 4096 || sps.height > 4096 {
            return Err(sin_soporte("tamaño de H.265 fuera de lo que decodifica UVD"));
        }

        self.huecos.retener(referencias);
        let irap = (16..=23).contains(&c.tipo);
        if !irap {
            for &r in referencias {
                if self.huecos.buscar(r).is_none() {
                    return Err(flujo_malo("se nombra como referencia un búfer que no se decodificó"));
                }
            }
        }
        let actual = self.huecos.ocupar(destino, c.poc).map_err(flujo_malo)?;
        let cuerpo = self.mensaje(cond, &c, actual, diez)?;

        let escalado = if sps.scaling_list_enabled { pps.escalado.unwrap_or(sps.escalado) } else { Escalado::PLANO };
        let mut tabla = Vec::with_capacity(992);
        tabla.extend(escalado.de_4.iter().flatten());
        tabla.extend(escalado.de_8.iter().flatten());
        tabla.extend(escalado.de_16.iter().flatten());
        tabla.extend(escalado.de_32.iter().flatten());

        let trozos = unidades(datos).into_iter().filter(|u| u.first().is_some_and(|b| (b >> 1 & 0x3f) < 32));
        let datos = con_inicio(trozos);
        if datos.is_empty() {
            return Err(flujo_malo("el cuadro no trae rebanadas"));
        }

        let (ancho, alto) = (u64::from(sps.width).next_multiple_of(16), u64::from(sps.height).next_multiple_of(16));
        let pedidas = u64::from(sps.max_dec_pic_buffering_minus1) + 2;
        let grande = u64::from(sps.width) * u64::from(sps.height) >= 4096 * 2000;
        let cuadros = pedidas.max(if grande { 8 } else { 17 });
        let dpb = if diez {
            (ancho * alto * 9 / 4).next_multiple_of(256) * cuadros
        } else {
            (ancho * alto * 3 / 2).next_multiple_of(256) * cuadros
        };
        let contexto = if diez {
            let ctb = 1u64 << log2_ctb(&c);
            let (ancho_ctb, alto_ctb) = (ancho.div_ceil(ctb), alto.div_ceil(ctb));
            let bloques = (ctb >> 4) * (ctb >> 4);
            let por_fila = (ancho_ctb * bloques * 16).next_multiple_of(256);
            let direcciones = (alto * 8).div_ceil(2048);
            let pixeles_izquierda = 2 * (direcciones * 2 * 2048 + 1024);
            let contexto_izquierda = 4096 / 16 * (32 + 16 * 4);
            cuadros * por_fila * alto_ctb + pixeles_izquierda + contexto_izquierda
        } else {
            (ancho + 255) / 16 * ((alto + 255) / 16) * 16 * cuadros + 52 * 1024
        };

        if !c.referencia {
            self.huecos.retener(referencias);
        }
        Ok(Cuadro {
            tipo: TIPO_H265,
            ancho: sps.width,
            alto: sps.height,
            cuerpo,
            tabla: Some(tabla),
            datos,
            dpb,
            contexto,
            clave: irap,
        })
    }

    /// El hueco de la imagen con ese POC (o sus bits bajos).
    fn hueco_de(&self, actual: usize, poc: i32, mascara: i32) -> Result<u8, Fallo> {
        self.huecos
            .ocupados()
            .find(|(i, _, p)| *i != actual && (**p & mascara) == (poc & mascara))
            .map(|(i, _, _)| i as u8)
            .ok_or_else(|| flujo_malo("falta una imagen de referencia que el cuadro usa"))
    }

    fn mensaje(&self, cond: Condiciones, c: &Leido, actual: usize, diez: bool) -> Result<Vec<u8>, Fallo> {
        let (sps, pps) = (&c.sps, &c.pps);
        let mut antes = [0xffu8; 8];
        let mut despues = [0xffu8; 8];
        let mut largas = [0xffu8; 8];
        if c.antes.len() > 8 || c.despues.len() > 8 {
            return Err(flujo_malo("el conjunto de referencias es mayor que el de H.265"));
        }
        for (hueco, &poc) in antes.iter_mut().zip(&c.antes) {
            *hueco = self.hueco_de(actual, poc, -1)?;
        }
        for (hueco, &poc) in despues.iter_mut().zip(&c.despues) {
            *hueco = self.hueco_de(actual, poc, -1)?;
        }
        let bajos = (1i32 << (u32::from(sps.log2_max_poc_lsb_minus4) + 4).min(16)) - 1;
        for (hueco, larga) in largas.iter_mut().zip(c.largas.iter().filter(|l| l.usada)) {
            *hueco = self.hueco_de(actual, larga.poc, if larga.con_msb { -1 } else { bajos })?;
        }

        let mut m = Campos::default();
        let mut banderas = u32::from(sps.scaling_list_enabled)
            | u32::from(sps.amp) << 1
            | u32::from(sps.sao) << 2
            | u32::from(sps.pcm) << 3
            | u32::from(sps.pcm_loop_filter_disabled) << 4
            | u32::from(sps.long_term_present) << 5
            | u32::from(sps.temporal_mvp) << 6
            | u32::from(sps.strong_intra_smoothing) << 7
            | u32::from(sps.separate_colour_plane) << 8;
        if cond.chip == Chip::Carrizo {
            banderas |= 1 << 9;
        }
        m.u32(banderas);
        let de_pps = [
            pps.dependent_slice_segments,
            pps.output_flag_present,
            pps.sign_data_hiding,
            pps.cabac_init_present,
            pps.constrained_intra_pred,
            pps.transform_skip,
            pps.cu_qp_delta,
            pps.slice_chroma_qp_offsets,
            pps.weighted_pred,
            pps.weighted_bipred,
            pps.transquant_bypass,
            pps.tiles,
            pps.entropy_coding_sync,
            pps.uniform_spacing,
            pps.loop_filter_across_tiles,
            pps.loop_filter_across_slices,
            pps.deblocking_override,
            pps.deblocking_disabled,
            pps.lists_modification,
            pps.slice_header_extension,
        ];
        m.u32(de_pps.iter().enumerate().fold(0, |v, (n, &b)| v | u32::from(b) << n));
        m.bytes(&[
            sps.chroma_format_idc,
            sps.bit_depth_luma_minus8,
            sps.bit_depth_chroma_minus8,
            sps.log2_max_poc_lsb_minus4,
            sps.max_dec_pic_buffering_minus1,
            sps.log2_min_cb_minus3,
            sps.log2_diff_cb,
            sps.log2_min_tb_minus2,
            sps.log2_diff_tb,
            sps.max_depth_inter,
            sps.max_depth_intra,
            sps.pcm_depth_luma_minus1,
            sps.pcm_depth_chroma_minus1,
            sps.log2_min_pcm_minus3,
            sps.log2_diff_pcm,
            pps.extra_slice_header_bits,
            sps.conjuntos.len() as u8,
            sps.largas.len() as u8,
            pps.num_ref_idx_l0_minus1,
            pps.num_ref_idx_l1_minus1,
            pps.cb_qp_offset as u8,
            pps.cr_qp_offset as u8,
            pps.beta_offset_div2 as u8,
            pps.tc_offset_div2 as u8,
            pps.diff_cu_qp_delta_depth,
            pps.columnas_minus1,
            pps.filas_minus1,
            pps.log2_parallel_merge_minus2,
        ]);
        let ctb = 1u32 << log2_ctb(c);
        for v in anchos::<19>(pps.tiles, pps.uniform_spacing, pps.columnas_minus1, &pps.anchos_minus1, sps.width.div_ceil(ctb))
        {
            m.u16(v);
        }
        for v in anchos::<21>(pps.tiles, pps.uniform_spacing, pps.filas_minus1, &pps.altos_minus1, sps.height.div_ceil(ctb)) {
            m.u16(v);
        }
        m.u8(pps.init_qp_minus26 as u8);
        m.u8(c.delta_pocs_del_origen as u8);
        m.u8(actual as u8);
        m.u8(0);
        m.i32(c.poc);
        let mut lista = [NINGUNA; HUECOS];
        let mut ordenes = [0i32; HUECOS];
        for (i, _, &poc) in self.huecos.ocupados() {
            if i != actual {
                if let (Some(l), Some(p)) = (lista.get_mut(i), ordenes.get_mut(i)) {
                    *l = i as u8;
                    *p = poc;
                }
            }
        }
        m.bytes(&lista);
        for p in ordenes {
            m.i32(p);
        }
        m.bytes(&antes);
        m.bytes(&despues);
        m.bytes(&largas);
        let escalado = if sps.scaling_list_enabled { pps.escalado.unwrap_or(sps.escalado) } else { Escalado::PLANO };
        m.bytes(&escalado.dc_16);
        m.bytes(&escalado.dc_32);
        m.u8(0xff);
        m.u8(u8::from(!c.referencia));
        // Destino de 10 bits (P010) o recorte a 8.
        let modo = match (diez, cond.diez_bits) {
            (true, true) => [1, 1, 0, 0, 0, 0],
            (true, false) => [0, 0, 5, 5, 4, 4],
            _ => [0; 6],
        };
        m.bytes(&modo);
        m.bytes(&[0; 30]);
        Ok(m.0)
    }
}

fn log2_ctb(c: &Leido) -> u32 {
    (u32::from(c.sps.log2_min_cb_minus3) + 3 + u32::from(c.sps.log2_diff_cb)).min(6)
}

/// Los anchos (o altos) de las baldosas en CTB, menos uno. Con reparto
/// uniforme se calculan (6.5.1).
fn anchos<const N: usize>(baldosas: bool, uniforme: bool, menos_uno: u8, dados: &[u16; N], total: u32) -> [u16; N] {
    if !baldosas || !uniforme {
        return *dados;
    }
    let cuantas = u32::from(menos_uno) + 1;
    let mut salida = [0u16; N];
    for (i, v) in salida.iter_mut().enumerate().take(cuantas as usize) {
        let i = i as u32;
        let largo = ((i + 1) * total / cuantas).saturating_sub(i * total / cuantas);
        *v = largo.saturating_sub(1) as u16;
    }
    salida
}
