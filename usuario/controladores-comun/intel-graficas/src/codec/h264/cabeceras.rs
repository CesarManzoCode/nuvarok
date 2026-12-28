//! Las cabeceras de H.264: el conjunto de la secuencia (SPS), el del cuadro
//! (PPS) y la de cada porción, hasta donde empiezan sus macrobloques.

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::Fallo;

use super::matrices::{POR_OMISION_4X4, POR_OMISION_8X8, ZIGZAG_4X4};
use super::referencias::{ABAJO, ARRIBA, CUADRO};
use crate::codec::bits::{Bits, mal};
use crate::codec::mfx::ZIGZAG;

/// Las matrices de un SPS o PPS, en filas.
#[derive(Clone, Copy)]
pub(super) struct Matrices {
    pub de_4x4: [[u8; 16]; 6],
    pub de_8x8: [[u8; 64]; 2],
}

/// Sin matrices en ninguna parte, todo pesa 16.
const PLANAS: Matrices = Matrices { de_4x4: [[16; 16]; 6], de_8x8: [[16; 64]; 2] };

#[derive(Clone)]
pub(super) struct Sps {
    pub id: u32,
    pub croma: u32,
    pub log2_frame_num: u32,
    pub tipo_poc: u32,
    pub log2_poc_lsb: u32,
    pub delta_siempre_cero: bool,
    pub desfase_no_referencia: i32,
    pub desfase_abajo: i32,
    pub ciclo_poc: Vec<i32>,
    pub referencias_maximas: u32,
    pub ancho_mbs: u32,
    /// El alto del cuadro entero.
    pub alto_mbs: u32,
    pub solo_cuadros: bool,
    pub mbaff: bool,
    pub inferencia_8x8: bool,
    /// Lo que se recorta a la izquierda, derecha, arriba y abajo, en píxeles.
    pub recorte: [u32; 4],
    matrices: Option<Matrices>,
}

#[derive(Clone)]
pub(super) struct Pps {
    pub id: u32,
    pub sps: u32,
    pub cabac: bool,
    pub poc_de_abajo: bool,
    pub refs_l0: u32,
    pub refs_l1: u32,
    pub pesos: bool,
    pub pesos_bi: u32,
    pub qp_inicial: i32,
    pub desfase_croma: i32,
    pub desfase_croma_2: i32,
    pub control_filtro: bool,
    pub intra_restringida: bool,
    pub redundantes: bool,
    pub transformada_8x8: bool,
    /// Las del cuadro, ya resueltas con las de la secuencia.
    pub matrices: Matrices,
}

/// Una lista de escalado, en el orden en que viene (zigzag). `None`: la de
/// omisión de la norma.
fn lista(b: &mut Bits<'_>, destino: &mut [u8]) -> Result<bool, Fallo> {
    let mut ultimo = 8i32;
    let mut siguiente = 8i32;
    for (i, d) in destino.iter_mut().enumerate() {
        if siguiente != 0 {
            let delta = b.se_entre(-128, 127, "un delta de escalado")?;
            siguiente = (ultimo + delta + 256) % 256;
            if i == 0 && siguiente == 0 {
                return Ok(false);
            }
        }
        if siguiente != 0 {
            ultimo = siguiente;
        }
        *d = ultimo as u8;
    }
    Ok(true)
}

/// Las listas de un SPS o PPS. Las que faltan salen de `de_antes` (la regla de
/// repliegue de la norma).
fn matrices(b: &mut Bits<'_>, cuantas_8x8: usize, de_antes: Option<&Matrices>) -> Result<Matrices, Fallo> {
    let mut m = PLANAS;
    for i in 0..6 {
        let clase = i / 3;
        if b.si()? {
            let mut en_zigzag = [0u8; 16];
            if lista(b, &mut en_zigzag)? {
                for (&sitio, v) in ZIGZAG_4X4.iter().zip(en_zigzag) {
                    m.de_4x4[i][usize::from(sitio)] = v;
                }
            } else {
                m.de_4x4[i] = POR_OMISION_4X4[clase];
            }
        } else if i % 3 == 0 {
            m.de_4x4[i] = de_antes.map_or(POR_OMISION_4X4[clase], |a| a.de_4x4[i]);
        } else {
            m.de_4x4[i] = m.de_4x4[i - 1];
        }
    }
    for i in 0..2 {
        if i < cuantas_8x8 && b.si()? {
            let mut en_zigzag = [0u8; 64];
            if lista(b, &mut en_zigzag)? {
                for (&sitio, v) in ZIGZAG.iter().zip(en_zigzag) {
                    m.de_8x8[i][usize::from(sitio)] = v;
                }
            } else {
                m.de_8x8[i] = POR_OMISION_8X8[i];
            }
        } else {
            m.de_8x8[i] = de_antes.map_or(POR_OMISION_8X8[i], |a| a.de_8x8[i]);
        }
    }
    Ok(m)
}

pub(super) fn sps(nal: &[u8]) -> Result<Sps, Fallo> {
    let mut b = Bits::de_nal(nal);
    b.saltar(8)?;
    let perfil = b.u(8)?;
    b.saltar(16)?;
    let id = b.ue_hasta(31, "seq_parameter_set_id")?;
    let mut croma = 1;
    let mut propias = None;
    if [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135].contains(&perfil) {
        croma = b.ue_hasta(3, "chroma_format_idc")?;
        if croma > 1 {
            return Err(Fallo::no_soportado("H.264 4:2:2 o 4:4:4"));
        }
        let (luma, color) = (b.ue_hasta(6, "bit_depth_luma")?, b.ue_hasta(6, "bit_depth_chroma")?);
        if luma != 0 || color != 0 {
            return Err(Fallo::no_soportado(&format!("H.264 de {} bits", 8 + luma.max(color))));
        }
        if b.si()? {
            return Err(Fallo::no_soportado("H.264 sin pérdida (qpprime_y_zero_transform_bypass)"));
        }
        if b.si()? {
            propias = Some(matrices(&mut b, 2, None)?);
        }
    }
    let log2_frame_num = 4 + b.ue_hasta(12, "log2_max_frame_num")?;
    let tipo_poc = b.ue_hasta(2, "pic_order_cnt_type")?;
    let (mut log2_poc_lsb, mut delta_siempre_cero) = (4, false);
    let (mut desfase_no_referencia, mut desfase_abajo, mut ciclo_poc) = (0, 0, Vec::new());
    if tipo_poc == 0 {
        log2_poc_lsb = 4 + b.ue_hasta(12, "log2_max_pic_order_cnt_lsb")?;
    } else if tipo_poc == 1 {
        delta_siempre_cero = b.si()?;
        desfase_no_referencia = b.se()?;
        desfase_abajo = b.se()?;
        for _ in 0..b.ue_hasta(255, "num_ref_frames_in_pic_order_cnt_cycle")? {
            ciclo_poc.push(b.se()?);
        }
    }
    let referencias_maximas = b.ue_hasta(16, "max_num_ref_frames")?;
    b.si()?;
    let ancho_mbs = 1 + b.ue_hasta(255, "pic_width_in_mbs")?;
    let alto_mapa = 1 + b.ue_hasta(255, "pic_height_in_map_units")?;
    let solo_cuadros = b.si()?;
    let mbaff = !solo_cuadros && b.si()?;
    let alto_mbs = alto_mapa * if solo_cuadros { 1 } else { 2 };
    if alto_mbs > 256 {
        return Err(Fallo::no_soportado("H.264 de más de 4096 líneas"));
    }
    let inferencia_8x8 = b.si()?;
    let mut recorte = [0; 4];
    if b.si()? {
        let unidad_y = if solo_cuadros { 2 } else { 4 };
        for (r, unidad) in recorte.iter_mut().zip([2, 2, unidad_y, unidad_y]) {
            *r = b.ue_hasta(2048, "frame_crop_offset")? * unidad;
        }
    }
    Ok(Sps {
        id,
        croma,
        log2_frame_num,
        tipo_poc,
        log2_poc_lsb,
        delta_siempre_cero,
        desfase_no_referencia,
        desfase_abajo,
        ciclo_poc,
        referencias_maximas,
        ancho_mbs,
        alto_mbs,
        solo_cuadros,
        mbaff,
        inferencia_8x8,
        recorte,
        matrices: propias,
    })
}

/// El PPS necesita su SPS para saber cómo seguir.
pub(super) fn pps(nal: &[u8], de: impl Fn(u32) -> Option<Sps>) -> Result<Pps, Fallo> {
    let mut b = Bits::de_nal(nal);
    b.saltar(8)?;
    let id = b.ue_hasta(255, "pic_parameter_set_id")?;
    let sps = b.ue_hasta(31, "seq_parameter_set_id")?;
    let s = de(sps).ok_or_else(|| mal(&format!("el PPS {id} usa el SPS {sps}, que no llegó")))?;
    let cabac = b.si()?;
    let poc_de_abajo = b.si()?;
    if b.ue()? != 0 {
        return Err(Fallo::no_soportado("H.264 con grupos de porciones (FMO)"));
    }
    let refs_l0 = 1 + b.ue_hasta(31, "num_ref_idx_l0")?;
    let refs_l1 = 1 + b.ue_hasta(31, "num_ref_idx_l1")?;
    let pesos = b.si()?;
    let pesos_bi = b.u(2)?;
    let qp_inicial = 26 + b.se_entre(-26, 25, "pic_init_qp")?;
    b.se()?;
    let desfase_croma = b.se_entre(-12, 12, "chroma_qp_index_offset")?;
    let control_filtro = b.si()?;
    let intra_restringida = b.si()?;
    let redundantes = b.si()?;
    let mut transformada_8x8 = false;
    let mut desfase_croma_2 = desfase_croma;
    let de_la_secuencia = s.matrices;
    let mut del_cuadro = de_la_secuencia.unwrap_or(PLANAS);
    if b.quedan_datos() {
        transformada_8x8 = b.si()?;
        if b.si()? {
            let cuantas = if transformada_8x8 { 2 } else { 0 };
            del_cuadro = matrices(&mut b, cuantas, de_la_secuencia.as_ref())?;
        }
        desfase_croma_2 = b.se_entre(-12, 12, "second_chroma_qp_index_offset")?;
    }
    Ok(Pps {
        id,
        sps,
        cabac,
        poc_de_abajo,
        refs_l0,
        refs_l1,
        pesos,
        pesos_bi,
        qp_inicial,
        desfase_croma,
        desfase_croma_2,
        control_filtro,
        intra_restringida,
        redundantes,
        transformada_8x8,
        matrices: del_cuadro,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Tipo {
    P,
    B,
    I,
}

/// Una operación de marcado de referencias (`memory_management_control_operation`).
#[derive(Clone, Copy)]
pub(super) enum Marcado {
    QuitarCorta(u32),
    QuitarLarga(u32),
    HacerLarga { diferencia: u32, indice: u32 },
    MaximoLargas(u32),
    QuitarTodo,
    EstaEsLarga(u32),
}

/// Un cambio de orden en una lista de referencias.
#[derive(Clone, Copy)]
pub(super) enum Reorden {
    Restar(u32),
    Sumar(u32),
    Larga(u32),
}

/// Los pesos de una referencia: luma y las dos crominancias, (peso, desfase).
pub(super) type Pesos = [(i16, i16); 3];

pub(super) struct Porcion {
    pub tipo: Tipo,
    pub primer_mb: u32,
    pub pps: u32,
    pub frame_num: u32,
    /// `ARRIBA`, `ABAJO` o `CUADRO`.
    pub campo: u8,
    pub idr: bool,
    pub referencia: bool,
    pub poc_lsb: u32,
    pub delta_abajo: i32,
    pub delta_poc: [i32; 2],
    pub redundante: u32,
    pub directa_espacial: bool,
    pub refs: [u32; 2],
    pub reorden: [Vec<Reorden>; 2],
    pub log2_pesos: [u32; 2],
    pub pesos: [Vec<Pesos>; 2],
    /// Con `idr`: la IDR queda como referencia larga.
    pub idr_larga: bool,
    pub marcado: Option<Vec<Marcado>>,
    pub cabac_idc: u32,
    pub qp: i32,
    pub filtro_idc: u32,
    pub alfa: i32,
    pub beta: i32,
    /// Los bits de la cabecera contando la de la NAL, sin los bytes de
    /// prevención: ahí empiezan los macrobloques.
    pub bits: u32,
}

fn tabla_de_pesos(b: &mut Bits<'_>, cuantas: u32, log2: [u32; 2], croma: bool) -> Result<Vec<Pesos>, Fallo> {
    let omision = [(1i16 << log2[0], 0i16), (1i16 << log2[1], 0), (1i16 << log2[1], 0)];
    let mut tabla = Vec::new();
    let par = |b: &mut Bits<'_>| -> Result<(i16, i16), Fallo> {
        Ok((b.se_entre(-128, 127, "un peso")? as i16, b.se_entre(-128, 127, "un desfase de peso")? as i16))
    };
    for _ in 0..cuantas {
        let mut p = omision;
        if b.si()? {
            p[0] = par(b)?;
        }
        if croma && b.si()? {
            p[1] = par(b)?;
            p[2] = par(b)?;
        }
        tabla.push(p);
    }
    Ok(tabla)
}

fn reordenes(b: &mut Bits<'_>) -> Result<Vec<Reorden>, Fallo> {
    let mut v = Vec::new();
    if !b.si()? {
        return Ok(v);
    }
    loop {
        let cual = b.ue_hasta(3, "modification_of_pic_nums_idc")?;
        if cual == 3 {
            return Ok(v);
        }
        let n = b.ue_hasta(1 << 17, "un número de imagen")?;
        v.push(match cual {
            0 => Reorden::Restar(n + 1),
            1 => Reorden::Sumar(n + 1),
            _ => Reorden::Larga(n),
        });
        if v.len() > 64 {
            return Err(mal("demasiados cambios de orden de referencias"));
        }
    }
}

fn marcados(b: &mut Bits<'_>) -> Result<Vec<Marcado>, Fallo> {
    let mut v = Vec::new();
    loop {
        let m = match b.ue_hasta(6, "memory_management_control_operation")? {
            0 => return Ok(v),
            1 => Marcado::QuitarCorta(b.ue_hasta(1 << 17, "difference_of_pic_nums")? + 1),
            2 => Marcado::QuitarLarga(b.ue_hasta(32, "long_term_pic_num")?),
            3 => {
                let diferencia = b.ue_hasta(1 << 17, "difference_of_pic_nums")? + 1;
                Marcado::HacerLarga { diferencia, indice: b.ue_hasta(16, "long_term_frame_idx")? }
            }
            4 => Marcado::MaximoLargas(b.ue_hasta(17, "max_long_term_frame_idx")?),
            5 => Marcado::QuitarTodo,
            _ => Marcado::EstaEsLarga(b.ue_hasta(16, "long_term_frame_idx")?),
        };
        v.push(m);
        if v.len() > 64 {
            return Err(mal("demasiadas operaciones de marcado"));
        }
    }
}

/// La cabecera de una porción (NAL de tipo 1 o 5). `de` da el PPS y su SPS.
pub(super) fn porcion<'a>(nal: &[u8], de: impl Fn(u32) -> Option<(&'a Pps, &'a Sps)>) -> Result<Porcion, Fallo> {
    let cabecera = *nal.first().ok_or_else(|| mal("una NAL vacía"))?;
    let idr = cabecera & 31 == 5;
    let referencia = cabecera >> 5 & 3 != 0;
    let mut b = Bits::de_nal(nal);
    b.saltar(8)?;
    let primer_mb = b.ue_hasta(1 << 16, "first_mb_in_slice")?;
    // 0 es P, 1 B, 2 I, 3 SP y 4 SI.
    let crudo = b.ue_hasta(9, "slice_type")? % 5;
    let tipo = match crudo {
        0 | 3 => Tipo::P,
        1 => Tipo::B,
        _ => Tipo::I,
    };
    let id = b.ue_hasta(255, "pic_parameter_set_id")?;
    let (pps, sps) = de(id).ok_or_else(|| mal(&format!("una porción usa el PPS {id}, que no llegó")))?;
    let frame_num = b.u(sps.log2_frame_num)?;
    let campo = match !sps.solo_cuadros && b.si()? {
        false => CUADRO,
        true if b.si()? => ABAJO,
        true => ARRIBA,
    };
    if idr {
        b.ue()?;
    }
    let (mut poc_lsb, mut delta_abajo, mut delta_poc) = (0, 0, [0; 2]);
    if sps.tipo_poc == 0 {
        poc_lsb = b.u(sps.log2_poc_lsb)?;
        if pps.poc_de_abajo && campo == CUADRO {
            delta_abajo = b.se()?;
        }
    } else if sps.tipo_poc == 1 && !sps.delta_siempre_cero {
        delta_poc[0] = b.se()?;
        if pps.poc_de_abajo && campo == CUADRO {
            delta_poc[1] = b.se()?;
        }
    }
    let redundante = if pps.redundantes { b.ue_hasta(127, "redundant_pic_cnt")? } else { 0 };
    let directa_espacial = tipo == Tipo::B && b.si()?;
    let mut refs = [0, 0];
    if tipo != Tipo::I {
        refs = [pps.refs_l0, if tipo == Tipo::B { pps.refs_l1 } else { 0 }];
        if b.si()? {
            refs[0] = 1 + b.ue_hasta(31, "num_ref_idx_l0")?;
            if tipo == Tipo::B {
                refs[1] = 1 + b.ue_hasta(31, "num_ref_idx_l1")?;
            }
        }
        // En un cuadro, como mucho 16 por lista; en un campo, 32.
        let tope = if campo == CUADRO { 16 } else { 32 };
        if refs[0] > tope || refs[1] > tope {
            return Err(mal(&format!("más de {tope} referencias en una lista")));
        }
    }
    let mut reorden = [Vec::new(), Vec::new()];
    if tipo != Tipo::I {
        reorden[0] = reordenes(&mut b)?;
    }
    if tipo == Tipo::B {
        reorden[1] = reordenes(&mut b)?;
    }
    let mut log2_pesos = [0, 0];
    let mut pesos = [Vec::new(), Vec::new()];
    if (pps.pesos && tipo == Tipo::P) || (pps.pesos_bi == 1 && tipo == Tipo::B) {
        let croma = sps.croma != 0;
        log2_pesos[0] = b.ue_hasta(7, "luma_log2_weight_denom")?;
        if croma {
            log2_pesos[1] = b.ue_hasta(7, "chroma_log2_weight_denom")?;
        }
        for (tabla, n) in pesos.iter_mut().zip(refs) {
            *tabla = tabla_de_pesos(&mut b, n, log2_pesos, croma)?;
        }
    }
    let mut idr_larga = false;
    let mut marcado = None;
    if referencia {
        if idr {
            b.si()?;
            idr_larga = b.si()?;
        } else if b.si()? {
            marcado = Some(marcados(&mut b)?);
        }
    }
    let cabac_idc = if pps.cabac && tipo != Tipo::I { b.ue_hasta(2, "cabac_init_idc")? } else { 0 };
    let qp = pps.qp_inicial.saturating_add(b.se_entre(-87, 87, "slice_qp_delta")?);
    if !(0..=51).contains(&qp) {
        return Err(mal(&format!("un QP de {qp}")));
    }
    // Las porciones SP y SI llevan dos campos más aquí.
    if crudo == 3 || crudo == 4 {
        if crudo == 3 {
            b.si()?;
        }
        b.se()?;
    }
    let (mut filtro_idc, mut alfa, mut beta) = (0, 0, 0);
    if pps.control_filtro {
        filtro_idc = b.ue_hasta(2, "disable_deblocking_filter_idc")?;
        if filtro_idc != 1 {
            alfa = b.se_entre(-6, 6, "slice_alpha_c0_offset")?;
            beta = b.se_entre(-6, 6, "slice_beta_offset")?;
        }
    }
    Ok(Porcion {
        tipo,
        primer_mb,
        pps: id,
        frame_num,
        campo,
        idr,
        referencia,
        poc_lsb,
        delta_abajo,
        delta_poc,
        redundante,
        directa_espacial,
        refs,
        reorden,
        log2_pesos,
        pesos,
        idr_larga,
        marcado,
        cabac_idc,
        qp,
        filtro_idc,
        alfa,
        beta,
        bits: b.leidos(),
    })
}
