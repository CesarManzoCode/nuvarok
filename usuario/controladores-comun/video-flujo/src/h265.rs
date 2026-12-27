//! H.265 (ITU-T H.265): SPS, PPS, la cabecera del primer segmento de cada
//! cuadro, el orden de salida y el conjunto de referencias (RPS). Las listas de
//! escalado quedan en el orden del flujo (diagonal).

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::Res;
use crate::bits::{Lector, sin_escapes, unidades};

const TOPE_REBANADA: usize = 2048;

// Tabla 7-6 (8×8 y mayores), en el orden del flujo.
const INTRA_8: [u8; 64] = [
    16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 16, 17, 16, 17, 18, 17, 18, 18, 17, 18, 21, 19, 20, 21, 20, 19, 21, 24, 22, 22,
    24, 24, 22, 22, 24, 25, 25, 27, 30, 27, 25, 25, 29, 31, 35, 35, 31, 29, 36, 41, 44, 41, 36, 47, 54, 54, 47, 65, 70, 65, 88,
    88, 115,
];
const INTER_8: [u8; 64] = [
    16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 17, 17, 17, 17, 18, 18, 18, 18, 18, 18, 20, 20, 20, 20, 20, 20, 20, 24, 24, 24,
    24, 24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 28, 28, 28, 28, 28, 28, 33, 33, 33, 33, 33, 41, 41, 41, 41, 54, 54, 54, 71,
    71, 91,
];

#[derive(Clone, Copy)]
pub struct Escalado {
    pub de_4: [[u8; 16]; 6],
    pub de_8: [[u8; 64]; 6],
    pub de_16: [[u8; 64]; 6],
    pub de_32: [[u8; 64]; 2],
    pub dc_16: [u8; 6],
    pub dc_32: [u8; 2],
}

impl Escalado {
    pub const PLANO: Escalado = Escalado {
        de_4: [[16; 16]; 6],
        de_8: [[16; 64]; 6],
        de_16: [[16; 64]; 6],
        de_32: [[16; 64]; 2],
        dc_16: [16; 6],
        dc_32: [16; 2],
    };

    fn de_fabrica() -> Escalado {
        let ocho = |i: usize| if i < 3 { INTRA_8 } else { INTER_8 };
        let seis = [ocho(0), ocho(1), ocho(2), ocho(3), ocho(4), ocho(5)];
        Escalado { de_8: seis, de_16: seis, de_32: [INTRA_8, INTER_8], ..Escalado::PLANO }
    }
}

fn listas(l: &mut Lector) -> Res<Escalado> {
    let fabrica = Escalado::de_fabrica();
    let mut e = fabrica;
    for talla in 0..4usize {
        let paso = if talla == 3 { 3 } else { 1 };
        for matriz in (0..6usize).step_by(paso) {
            // En las de 32×32 solo hay dos: la de las matrices 0 y 3.
            let m = if talla == 3 { matriz / 3 } else { matriz };
            if !l.si() {
                let delta = l.ue_hasta(5)? as usize * paso;
                if delta == 0 {
                    match talla {
                        0 => e.de_4[m] = fabrica.de_4[m],
                        1 => e.de_8[m] = fabrica.de_8[m],
                        2 => (e.de_16[m], e.dc_16[m]) = (fabrica.de_16[m], 16),
                        _ => (e.de_32[m], e.dc_32[m]) = (fabrica.de_32[m], 16),
                    }
                } else {
                    let ref_ = matriz.checked_sub(delta).ok_or("lista de escalado que copia una que no existe")?;
                    let r = if talla == 3 { ref_ / 3 } else { ref_ };
                    match talla {
                        0 => e.de_4[m] = e.de_4[r],
                        1 => e.de_8[m] = e.de_8[r],
                        2 => (e.de_16[m], e.dc_16[m]) = (e.de_16[r], e.dc_16[r]),
                        _ => (e.de_32[m], e.dc_32[m]) = (e.de_32[r], e.dc_32[r]),
                    }
                }
                continue;
            }
            let cuantos = 64.min(1usize << (4 + 2 * talla));
            let mut siguiente = 8i32;
            if talla > 1 {
                siguiente = l.se().clamp(-7, 247) + 8;
                if talla == 2 {
                    e.dc_16[m] = siguiente as u8;
                } else {
                    e.dc_32[m] = siguiente as u8;
                }
            }
            for i in 0..cuantos {
                siguiente = (siguiente + l.se().clamp(-128, 127) + 256) % 256;
                let v = siguiente as u8;
                match talla {
                    0 => e.de_4[m][i] = v,
                    1 => e.de_8[m][i] = v,
                    2 => e.de_16[m][i] = v,
                    _ => e.de_32[m][i] = v,
                }
            }
        }
    }
    Ok(e)
}

/// Un conjunto de referencias de corto plazo: distancias de POC y si el cuadro
/// actual las usa.
#[derive(Clone, Default)]
pub struct Conjunto {
    pub antes: Vec<(i32, bool)>,
    pub despues: Vec<(i32, bool)>,
}

fn conjunto(l: &mut Lector, indice: usize, total: usize, otros: &[Conjunto]) -> Res<(Conjunto, u32)> {
    let mut c = Conjunto::default();
    if indice != 0 && l.si() {
        let delta_idx = if indice == total { l.ue_hasta(63)? as usize + 1 } else { 1 };
        let base = indice.checked_sub(delta_idx).and_then(|i| otros.get(i)).ok_or("un RPS que parte de uno que no existe")?;
        let signo = l.si();
        let magnitud = l.ue_hasta(0x7fff)? as i32 + 1;
        let d = if signo { -magnitud } else { magnitud };
        let (neg, pos) = (base.antes.len(), base.despues.len());
        let cuantos = neg + pos;
        let marcas: Vec<(bool, bool)> = (0..=cuantos)
            .map(|_| {
                let usada = l.si();
                (usada, usada || l.si())
            })
            .collect();
        let entra = |j: usize| marcas.get(j).is_some_and(|m| m.1);
        let usada = |j: usize| marcas.get(j).is_some_and(|m| m.0);
        for j in (0..pos).rev() {
            let v = base.despues[j].0.saturating_add(d);
            if v < 0 && entra(neg + j) {
                c.antes.push((v, usada(neg + j)));
            }
        }
        if d < 0 && entra(cuantos) {
            c.antes.push((d, usada(cuantos)));
        }
        for j in 0..neg {
            let v = base.antes[j].0.saturating_add(d);
            if v < 0 && entra(j) {
                c.antes.push((v, usada(j)));
            }
        }
        for j in (0..neg).rev() {
            let v = base.antes[j].0.saturating_add(d);
            if v > 0 && entra(j) {
                c.despues.push((v, usada(j)));
            }
        }
        if d > 0 && entra(cuantos) {
            c.despues.push((d, usada(cuantos)));
        }
        for j in 0..pos {
            let v = base.despues[j].0.saturating_add(d);
            if v > 0 && entra(neg + j) {
                c.despues.push((v, usada(neg + j)));
            }
        }
        if c.antes.len() + c.despues.len() > 16 {
            return Err("un RPS con demasiadas referencias");
        }
        return Ok((c, cuantos as u32));
    }
    let neg = l.ue_hasta(16)?;
    let pos = l.ue_hasta(16 - neg)?;
    for (lista, cuantos, sentido) in [(&mut c.antes, neg, -1i32), (&mut c.despues, pos, 1)] {
        let mut acumulado = 0i32;
        for _ in 0..cuantos {
            acumulado = acumulado.saturating_add(sentido * (l.ue_hasta(0x7fff)? as i32 + 1));
            lista.push((acumulado, l.si()));
        }
    }
    Ok((c, 0))
}

#[derive(Clone)]
pub struct Sps {
    pub chroma_format_idc: u8,
    pub separate_colour_plane: bool,
    pub width: u32,
    pub height: u32,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub log2_max_poc_lsb_minus4: u8,
    pub max_dec_pic_buffering_minus1: u8,
    pub log2_min_cb_minus3: u8,
    pub log2_diff_cb: u8,
    pub log2_min_tb_minus2: u8,
    pub log2_diff_tb: u8,
    pub max_depth_inter: u8,
    pub max_depth_intra: u8,
    pub scaling_list_enabled: bool,
    pub escalado: Escalado,
    pub amp: bool,
    pub sao: bool,
    pub pcm: bool,
    pub pcm_depth_luma_minus1: u8,
    pub pcm_depth_chroma_minus1: u8,
    pub log2_min_pcm_minus3: u8,
    pub log2_diff_pcm: u8,
    pub pcm_loop_filter_disabled: bool,
    pub conjuntos: Vec<Conjunto>,
    pub long_term_present: bool,
    /// `lt_ref_pic_poc_lsb_sps` y si se usa.
    pub largas: Vec<(u32, bool)>,
    pub temporal_mvp: bool,
    pub strong_intra_smoothing: bool,
}

impl Sps {
    pub fn log2_ctb(&self) -> u32 {
        u32::from(self.log2_min_cb_minus3) + 3 + u32::from(self.log2_diff_cb)
    }
}

#[derive(Clone)]
pub struct Pps {
    pub sps_id: u8,
    pub dependent_slice_segments: bool,
    pub output_flag_present: bool,
    pub extra_slice_header_bits: u8,
    pub sign_data_hiding: bool,
    pub cabac_init_present: bool,
    pub num_ref_idx_l0_minus1: u8,
    pub num_ref_idx_l1_minus1: u8,
    pub init_qp_minus26: i8,
    pub constrained_intra_pred: bool,
    pub transform_skip: bool,
    pub cu_qp_delta: bool,
    pub diff_cu_qp_delta_depth: u8,
    pub cb_qp_offset: i8,
    pub cr_qp_offset: i8,
    pub slice_chroma_qp_offsets: bool,
    pub weighted_pred: bool,
    pub weighted_bipred: bool,
    pub transquant_bypass: bool,
    pub tiles: bool,
    pub entropy_coding_sync: bool,
    pub columnas_minus1: u8,
    pub filas_minus1: u8,
    pub uniform_spacing: bool,
    pub anchos_minus1: [u16; 19],
    pub altos_minus1: [u16; 21],
    pub loop_filter_across_tiles: bool,
    pub loop_filter_across_slices: bool,
    pub deblocking_override: bool,
    pub deblocking_disabled: bool,
    pub beta_offset_div2: i8,
    pub tc_offset_div2: i8,
    pub escalado: Option<Escalado>,
    pub lists_modification: bool,
    pub log2_parallel_merge_minus2: u8,
    pub slice_header_extension: bool,
}

/// Una referencia de largo plazo que nombra un cuadro.
#[derive(Clone, Copy)]
pub struct Larga {
    /// El POC entero o, sin `con_msb`, solo sus bits de abajo.
    pub poc: i32,
    pub con_msb: bool,
    pub usada: bool,
}

pub struct Cuadro {
    pub sps: Box<Sps>,
    pub pps: Box<Pps>,
    pub tipo: u8,
    pub idr: bool,
    /// Si otros cuadros pueden usarlo.
    pub referencia: bool,
    pub poc: i32,
    /// POC de las referencias que el cuadro usa antes y después de él, y de las
    /// que solo se conservan.
    pub antes: Vec<i32>,
    pub despues: Vec<i32>,
    pub largas: Vec<Larga>,
    /// Con un RPS en la cabecera sacado de otro, cuántas tenía ese otro.
    pub delta_pocs_del_origen: u32,
    /// Bits que ocupa el RPS escrito en la cabecera.
    pub bits_del_rps: u32,
}

#[derive(Default)]
pub struct Flujo {
    sps: Vec<(u8, Box<Sps>)>,
    pps: Vec<(u8, Box<Pps>)>,
    /// El POC del último cuadro de la capa base que otros usan.
    poc_anterior: i32,
    empezado: bool,
}

fn guardar<T>(lista: &mut Vec<(u8, Box<T>)>, id: u8, v: T) {
    match lista.iter_mut().find(|p| p.0 == id) {
        Some(p) => p.1 = Box::new(v),
        None => lista.push((id, Box::new(v))),
    }
}

impl Flujo {
    pub fn nuevo() -> Flujo {
        Flujo::default()
    }

    pub fn cuadro(&mut self, datos: &[u8]) -> Res<Cuadro> {
        for unidad in unidades(datos) {
            let [a, b, cuerpo @ ..] = unidad else { continue };
            let tipo = a >> 1 & 0x3f;
            // Las capas añadidas no se decodifican.
            if (a & 1) != 0 || b >> 3 != 0 {
                continue;
            }
            match tipo {
                33 => self.leer_sps(&sin_escapes(cuerpo, 8192))?,
                34 => self.leer_pps(&sin_escapes(cuerpo, 8192))?,
                36 => self.empezado = false,
                0..=31 => return self.leer_rebanada(&sin_escapes(cuerpo, TOPE_REBANADA), tipo, (b & 7).saturating_sub(1)),
                _ => {}
            }
        }
        Err("el cuadro no trae ninguna rebanada H.265")
    }

    fn leer_sps(&mut self, datos: &[u8]) -> Res<()> {
        let mut l = Lector::nuevo(datos);
        l.saltar(4);
        let capas = l.bits(3);
        l.saltar(1);
        // profile_tier_level: lo general y, si las hay, lo de cada subcapa.
        l.saltar(96);
        let presentes: Vec<(bool, bool)> = (0..capas).map(|_| (l.si(), l.si())).collect();
        if capas > 0 {
            l.saltar(2 * (8 - capas));
        }
        for (perfil, nivel) in presentes {
            l.saltar(if perfil { 88 } else { 0 } + if nivel { 8 } else { 0 });
        }
        let id = l.ue_hasta(15)? as u8;
        let chroma = l.ue_hasta(3)? as u8;
        let separado = chroma == 3 && l.si();
        let width = l.ue_hasta(16384)?;
        let height = l.ue_hasta(16384)?;
        if l.si() {
            for _ in 0..4 {
                l.ue();
            }
        }
        let luma = l.ue_hasta(8)? as u8;
        let croma = l.ue_hasta(8)? as u8;
        let log2_poc = l.ue_hasta(12)? as u8;
        let desde = if l.si() { 0 } else { capas };
        let mut bufer = 0;
        for _ in desde..=capas {
            bufer = l.ue_hasta(16)? as u8;
            l.ue();
            l.ue();
        }
        let min_cb = l.ue_hasta(3)? as u8;
        let diff_cb = l.ue_hasta(3)? as u8;
        let min_tb = l.ue_hasta(3)? as u8;
        let diff_tb = l.ue_hasta(3)? as u8;
        let inter = l.ue_hasta(4)? as u8;
        let intra = l.ue_hasta(4)? as u8;
        let con_escalado = l.si();
        let mut escalado = Escalado::PLANO;
        if con_escalado {
            escalado = if l.si() { listas(&mut l)? } else { Escalado::de_fabrica() };
        }
        let amp = l.si();
        let sao = l.si();
        let pcm = l.si();
        let (mut pl, mut pc, mut pmin, mut pdiff, mut pfiltro) = (0, 0, 0, 0, false);
        if pcm {
            pl = l.bits(4) as u8;
            pc = l.bits(4) as u8;
            pmin = l.ue_hasta(3)? as u8;
            pdiff = l.ue_hasta(3)? as u8;
            pfiltro = l.si();
        }
        let n = l.ue_hasta(64)? as usize;
        let mut conjuntos = Vec::with_capacity(n);
        for i in 0..n {
            let (c, _) = conjunto(&mut l, i, n, &conjuntos)?;
            conjuntos.push(c);
        }
        let long_term_present = l.si();
        let mut largas = Vec::new();
        if long_term_present {
            for _ in 0..l.ue_hasta(32)? {
                largas.push((l.bits(u32::from(log2_poc) + 4), l.si()));
            }
        }
        let temporal_mvp = l.si();
        let strong_intra_smoothing = l.si();
        l.fin()?;
        let sps = Sps {
            chroma_format_idc: chroma,
            separate_colour_plane: separado,
            width,
            height,
            bit_depth_luma_minus8: luma,
            bit_depth_chroma_minus8: croma,
            log2_max_poc_lsb_minus4: log2_poc,
            max_dec_pic_buffering_minus1: bufer,
            log2_min_cb_minus3: min_cb,
            log2_diff_cb: diff_cb,
            log2_min_tb_minus2: min_tb,
            log2_diff_tb: diff_tb,
            max_depth_inter: inter,
            max_depth_intra: intra,
            scaling_list_enabled: con_escalado,
            escalado,
            amp,
            sao,
            pcm,
            pcm_depth_luma_minus1: pl,
            pcm_depth_chroma_minus1: pc,
            log2_min_pcm_minus3: pmin,
            log2_diff_pcm: pdiff,
            pcm_loop_filter_disabled: pfiltro,
            conjuntos,
            long_term_present,
            largas,
            temporal_mvp,
            strong_intra_smoothing,
        };
        if !(4..=6).contains(&sps.log2_ctb()) || width == 0 || height == 0 {
            return Err("un SPS H.265 con medidas imposibles");
        }
        guardar(&mut self.sps, id, sps);
        Ok(())
    }

    fn leer_pps(&mut self, datos: &[u8]) -> Res<()> {
        let mut l = Lector::nuevo(datos);
        let id = l.ue_hasta(63)? as u8;
        let sps_id = l.ue_hasta(15)? as u8;
        let sps = self.sps.iter().find(|s| s.0 == sps_id).map(|s| &s.1).ok_or("un PPS nombra un SPS que no ha llegado")?;
        let dependent = l.si();
        let output = l.si();
        let extra = l.bits(3) as u8;
        let hiding = l.si();
        let cabac = l.si();
        let l0 = l.ue_hasta(14)? as u8;
        let l1 = l.ue_hasta(14)? as u8;
        let qp = l.se().clamp(-128, 127) as i8;
        let constrained = l.si();
        let skip = l.si();
        let cu_qp = l.si();
        let profundidad = if cu_qp { l.ue_hasta(3)? as u8 } else { 0 };
        let cb = l.se().clamp(-12, 12) as i8;
        let cr = l.se().clamp(-12, 12) as i8;
        let chroma_offsets = l.si();
        let weighted = l.si();
        let bipred = l.si();
        let bypass = l.si();
        let tiles = l.si();
        let sync = l.si();
        let (mut cols, mut filas, mut uniforme, mut entre_tiles) = (0u8, 0u8, true, true);
        let (mut anchos, mut altos) = ([0u16; 19], [0u16; 21]);
        if tiles {
            cols = l.ue_hasta(19)? as u8;
            filas = l.ue_hasta(21)? as u8;
            uniforme = l.si();
            let ctb = 1u32 << sps.log2_ctb();
            for (lista, n, pixeles) in [(&mut anchos[..], cols, sps.width), (&mut altos[..], filas, sps.height)] {
                let en_ctb = pixeles.div_ceil(ctb);
                let partes = u32::from(n) + 1;
                for (i, v) in lista.iter_mut().enumerate().take(usize::from(n)) {
                    *v = if uniforme {
                        let i = i as u32;
                        ((i + 1) * en_ctb / partes - i * en_ctb / partes).saturating_sub(1) as u16
                    } else {
                        l.ue_hasta(1023)? as u16
                    };
                }
            }
            entre_tiles = l.si();
        }
        let entre_rebanadas = l.si();
        let (mut over, mut apagado, mut beta, mut tc) = (false, false, 0i8, 0i8);
        if l.si() {
            over = l.si();
            apagado = l.si();
            if !apagado {
                beta = l.se().clamp(-6, 6) as i8;
                tc = l.se().clamp(-6, 6) as i8;
            }
        }
        let escalado = if l.si() { Some(listas(&mut l)?) } else { None };
        let modificacion = l.si();
        let merge = l.ue_hasta(4)? as u8;
        let extension = l.si();
        l.fin()?;
        let pps = Pps {
            sps_id,
            dependent_slice_segments: dependent,
            output_flag_present: output,
            extra_slice_header_bits: extra,
            sign_data_hiding: hiding,
            cabac_init_present: cabac,
            num_ref_idx_l0_minus1: l0,
            num_ref_idx_l1_minus1: l1,
            init_qp_minus26: qp,
            constrained_intra_pred: constrained,
            transform_skip: skip,
            cu_qp_delta: cu_qp,
            diff_cu_qp_delta_depth: profundidad,
            cb_qp_offset: cb,
            cr_qp_offset: cr,
            slice_chroma_qp_offsets: chroma_offsets,
            weighted_pred: weighted,
            weighted_bipred: bipred,
            transquant_bypass: bypass,
            tiles,
            entropy_coding_sync: sync,
            columnas_minus1: cols,
            filas_minus1: filas,
            uniform_spacing: uniforme,
            anchos_minus1: anchos,
            altos_minus1: altos,
            loop_filter_across_tiles: entre_tiles,
            loop_filter_across_slices: entre_rebanadas,
            deblocking_override: over,
            deblocking_disabled: apagado,
            beta_offset_div2: beta,
            tc_offset_div2: tc,
            escalado,
            lists_modification: modificacion,
            log2_parallel_merge_minus2: merge,
            slice_header_extension: extension,
        };
        guardar(&mut self.pps, id, pps);
        Ok(())
    }

    fn leer_rebanada(&mut self, datos: &[u8], tipo: u8, capa_temporal: u8) -> Res<Cuadro> {
        let mut l = Lector::nuevo(datos);
        if !l.si() {
            return Err("el cuadro no empieza por su primer segmento");
        }
        let irap = (16..=23).contains(&tipo);
        if irap {
            l.saltar(1);
        }
        let pps_id = l.ue_hasta(63)? as u8;
        let pps = self.pps.iter().find(|p| p.0 == pps_id).map(|p| p.1.clone()).ok_or("una rebanada nombra un PPS que no ha llegado")?;
        let sps = self.sps.iter().find(|s| s.0 == pps.sps_id).map(|s| s.1.clone()).ok_or("falta el SPS de la rebanada")?;
        l.saltar(u32::from(pps.extra_slice_header_bits));
        l.ue(); // slice_type
        if pps.output_flag_present {
            l.saltar(1);
        }
        if sps.separate_colour_plane {
            l.saltar(2);
        }
        let idr = tipo == 19 || tipo == 20;
        let log2_lsb = u32::from(sps.log2_max_poc_lsb_minus4) + 4;
        let mut lsb = 0;
        let mut corto = Conjunto::default();
        let (mut del_origen, mut bits_rps) = (0, 0);
        let mut largas_leidas: Vec<(u32, bool, Option<u32>)> = Vec::new();
        if !idr {
            lsb = l.bits(log2_lsb) as i32;
            let n = sps.conjuntos.len();
            if !l.si() {
                let antes = l.posicion();
                let (c, d) = conjunto(&mut l, n, n, &sps.conjuntos)?;
                (corto, del_origen, bits_rps) = (c, d, (l.posicion() - antes) as u32);
            } else {
                let i = if n > 1 { l.bits(usize::BITS - (n - 1).leading_zeros()) as usize } else { 0 };
                corto = sps.conjuntos.get(i).cloned().ok_or("la rebanada nombra un RPS que no existe")?;
            }
            if sps.long_term_present {
                let del_sps = if sps.largas.is_empty() { 0 } else { l.ue_hasta(sps.largas.len() as u32)? };
                let propias = l.ue_hasta(16)?;
                let mut ciclo = 0u32;
                for i in 0..del_sps + propias {
                    let (poc_lsb, usada) = if i < del_sps {
                        let n = sps.largas.len();
                        let k = if n > 1 { l.bits(usize::BITS - (n - 1).leading_zeros()) as usize } else { 0 };
                        *sps.largas.get(k).ok_or("una referencia larga que no existe")?
                    } else {
                        (l.bits(log2_lsb), l.si())
                    };
                    let con_msb = l.si();
                    // La cuenta de vueltas se acumula dentro de cada grupo.
                    if i == 0 || i == del_sps {
                        ciclo = 0;
                    }
                    if con_msb {
                        ciclo = ciclo.saturating_add(l.ue());
                    }
                    largas_leidas.push((poc_lsb, usada, con_msb.then_some(ciclo)));
                }
            }
        }
        l.fin()?;
        let max = 1i32 << log2_lsb;
        // Un IDR, un BLA o el primer CRA empiezan la cuenta.
        let empieza = idr || (16..=18).contains(&tipo) || (irap && !self.empezado);
        let msb = if empieza {
            0
        } else {
            let lsb_antes = self.poc_anterior & (max - 1);
            let msb_antes = self.poc_anterior.saturating_sub(lsb_antes);
            if lsb < lsb_antes && lsb_antes - lsb >= max / 2 {
                msb_antes.saturating_add(max)
            } else if lsb > lsb_antes && lsb - lsb_antes > max / 2 {
                msb_antes.saturating_sub(max)
            } else {
                msb_antes
            }
        };
        let poc = msb.saturating_add(lsb);
        // Los tipos pares por debajo de 16 no los usa nadie de su capa.
        let referencia = !(tipo < 16 && tipo % 2 == 0);
        if capa_temporal == 0 && referencia && !(6..=9).contains(&tipo) {
            self.poc_anterior = poc;
        }
        self.empezado = true;
        let usadas = |v: &[(i32, bool)]| v.iter().filter(|e| e.1).map(|e| poc.saturating_add(e.0)).collect::<Vec<i32>>();
        let largas = largas_leidas
            .iter()
            .map(|&(lsb_larga, usada, ciclo)| match ciclo {
                Some(c) => {
                    let vueltas = (c as i32).saturating_mul(max);
                    let completo = poc.saturating_sub(vueltas).saturating_sub(poc & (max - 1)).saturating_add(lsb_larga as i32);
                    Larga { poc: completo, con_msb: true, usada }
                }
                None => Larga { poc: lsb_larga as i32, con_msb: false, usada },
            })
            .collect();
        Ok(Cuadro {
            antes: usadas(&corto.antes),
            despues: usadas(&corto.despues),
            sps,
            pps,
            tipo,
            idr,
            referencia,
            poc,
            largas,
            delta_pocs_del_origen: del_origen,
            bits_del_rps: bits_rps,
        })
    }
}
