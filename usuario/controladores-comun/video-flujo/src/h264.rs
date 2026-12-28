//! H.264 (ISO/IEC 14496-10): conjuntos de parámetros, la cabecera de la primera
//! rebanada de cada cuadro, el orden de salida (POC) y el marcado de
//! referencias. Las listas de escalado quedan en orden de filas.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::Res;
use crate::bits::{Lector, sin_escapes, unidades};

/// Lo más que se lee de una rebanada: su cabecera cabe de sobra.
const TOPE_REBANADA: usize = 512;

/// Recorrido en zigzag de un bloque de 4×4 y de 8×8: posición en filas de cada
/// coeficiente en el orden del flujo.
pub const ZIGZAG_4: [u8; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
pub const ZIGZAG_8: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42,
    49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

// Tablas 7-3 y 7-4, en el orden del flujo.
const INTRA_4: [u8; 16] = [6, 13, 13, 20, 20, 20, 28, 28, 28, 28, 32, 32, 32, 37, 37, 42];
const INTER_4: [u8; 16] = [10, 14, 14, 20, 20, 20, 24, 24, 24, 24, 27, 27, 27, 30, 30, 34];
const INTRA_8: [u8; 64] = [
    6, 10, 10, 13, 11, 13, 16, 16, 16, 16, 18, 18, 18, 18, 18, 23, 23, 23, 23, 23, 23, 25, 25, 25, 25, 25, 25, 25, 27, 27, 27, 27,
    27, 27, 27, 27, 29, 29, 29, 29, 29, 29, 29, 31, 31, 31, 31, 31, 31, 33, 33, 33, 33, 33, 36, 36, 36, 36, 38, 38, 38, 40, 40, 42,
];
const INTER_8: [u8; 64] = [
    9, 13, 13, 15, 13, 15, 17, 17, 17, 17, 19, 19, 19, 19, 19, 21, 21, 21, 21, 21, 21, 22, 22, 22, 22, 22, 22, 22, 24, 24, 24, 24,
    24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 27, 27, 27, 27, 27, 27, 28, 28, 28, 28, 28, 30, 30, 30, 30, 32, 32, 32, 33, 33, 35,
];

/// Matrices de escalado en orden de filas.
#[derive(Clone, Copy)]
pub struct Escalado {
    pub de_4: [[u8; 16]; 6],
    pub de_8: [[u8; 64]; 2],
}

impl Escalado {
    pub const PLANO: Escalado = Escalado { de_4: [[16; 16]; 6], de_8: [[16; 64]; 2] };
}

fn en_filas<const N: usize>(flujo: &[u8; N], zigzag: &[u8; N]) -> [u8; N] {
    let mut salida = [16; N];
    for (v, &p) in flujo.iter().zip(zigzag) {
        if let Some(s) = salida.get_mut(usize::from(p)) {
            *s = *v;
        }
    }
    salida
}

/// Una lista escrita en el flujo; `None` pide la de fábrica.
fn lista<const N: usize>(l: &mut Lector, zigzag: &[u8; N]) -> Res<Option<[u8; N]>> {
    let mut flujo = [0u8; N];
    let (mut ultimo, mut siguiente) = (8i32, 8i32);
    for j in 0..N {
        if siguiente != 0 {
            let delta = l.se();
            if !(-128..=127).contains(&delta) {
                return Err("lista de escalado imposible");
            }
            siguiente = (ultimo + delta + 256) % 256;
            if j == 0 && siguiente == 0 {
                return Ok(None);
            }
        }
        if siguiente != 0 {
            ultimo = siguiente;
        }
        flujo[j] = ultimo as u8;
    }
    Ok(Some(en_filas(&flujo, zigzag)))
}

/// Las listas de un SPS o PPS, con las reglas de caída: la que falta copia la
/// anterior de su clase, y la primera de cada clase, `base` o la de fábrica.
fn listas(l: &mut Lector, ocho: usize, base: Option<&Escalado>) -> Res<Escalado> {
    let fabrica_4 = [en_filas(&INTRA_4, &ZIGZAG_4), en_filas(&INTER_4, &ZIGZAG_4)];
    let fabrica_8 = [en_filas(&INTRA_8, &ZIGZAG_8), en_filas(&INTER_8, &ZIGZAG_8)];
    let mut e = Escalado::PLANO;
    for i in 0..6 {
        let primera = i % 3 == 0;
        let caida = if primera { base.map_or(fabrica_4[i / 3], |b| b.de_4[i]) } else { e.de_4[i - 1] };
        e.de_4[i] = if l.si() { lista(l, &ZIGZAG_4)?.unwrap_or(fabrica_4[i / 3]) } else { caida };
    }
    for i in 0..ocho {
        let caida = if i < 2 { base.map_or(fabrica_8[i], |b| b.de_8[i]) } else { [16; 64] };
        let v = if l.si() { lista(l, &ZIGZAG_8)?.unwrap_or(fabrica_8[i % 2]) } else { caida };
        // Solo las dos de luma llegan al motor: 4:4:4 no se decodifica.
        if let Some(d) = e.de_8.get_mut(i) {
            *d = v;
        }
    }
    if ocho == 0 {
        e.de_8 = base.map_or(fabrica_8, |b| b.de_8);
    }
    Ok(e)
}

#[derive(Clone)]
pub struct Sps {
    pub profile_idc: u8,
    pub level_idc: u8,
    pub chroma_format_idc: u8,
    pub separate_colour_plane: bool,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    /// Las del SPS; `None` si no trae y el PPS decide desde las planas.
    pub escalado: Option<Escalado>,
    pub log2_max_frame_num_minus4: u8,
    pub pic_order_cnt_type: u8,
    pub log2_max_poc_lsb_minus4: u8,
    pub delta_pic_order_always_zero: bool,
    pub offset_no_referencia: i32,
    pub offset_campo_de_abajo: i32,
    pub offsets_de_referencia: Vec<i32>,
    pub max_num_ref_frames: u8,
    pub gaps_allowed: bool,
    pub width_in_mbs: u32,
    pub height_in_map_units: u32,
    pub frame_mbs_only: bool,
    pub mb_adaptive_frame_field: bool,
    pub direct_8x8_inference: bool,
}

impl Sps {
    pub fn ancho(&self) -> u32 {
        self.width_in_mbs * 16
    }

    pub fn alto(&self) -> u32 {
        self.height_in_map_units * 16 * if self.frame_mbs_only { 1 } else { 2 }
    }
}

#[derive(Clone)]
pub struct Pps {
    pub sps_id: u8,
    pub entropy_coding_mode: bool,
    pub bottom_field_pic_order_present: bool,
    pub num_slice_groups_minus1: u8,
    pub slice_group_map_type: u8,
    pub slice_group_change_rate_minus1: u16,
    pub num_ref_idx_l0_minus1: u8,
    pub num_ref_idx_l1_minus1: u8,
    pub weighted_pred: bool,
    pub weighted_bipred_idc: u8,
    pub pic_init_qp_minus26: i8,
    pub pic_init_qs_minus26: i8,
    pub chroma_qp_index_offset: i8,
    pub second_chroma_qp_index_offset: i8,
    pub deblocking_control_present: bool,
    pub constrained_intra_pred: bool,
    pub redundant_pic_cnt_present: bool,
    pub transform_8x8_mode: bool,
    /// Las que rigen: las propias sobre las del SPS.
    pub escalado: Escalado,
}

/// Lo que un cuadro ordena sobre las referencias (7.4.3.3).
#[derive(Clone, Copy, Debug)]
pub enum Orden {
    /// La de corto plazo con ese `frame_num` deja de ser referencia.
    CortaFuera { diferencia: u32 },
    /// Esta queda como de largo plazo con ese índice.
    ActualLarga(u32),
    /// La de corto plazo con ese `frame_num` pasa a largo plazo.
    CortaALarga { diferencia: u32, indice: u32 },
    /// Se olvidan todas las de largo plazo desde ese índice.
    TopeLargo(u32),
    /// Se olvida todo y la cuenta vuelve a empezar.
    Todo,
}

/// La primera rebanada de un cuadro, con el orden de salida ya calculado.
pub struct Cuadro {
    pub sps: Box<Sps>,
    pub pps: Box<Pps>,
    pub idr: bool,
    pub referencia: bool,
    pub frame_num: u32,
    /// Orden de salida del campo de arriba y del de abajo.
    pub poc: [i32; 2],
    pub ordenes: Vec<Orden>,
    /// En un IDR, que queda como referencia de largo plazo.
    pub idr_larga: bool,
}

/// Lo que se recuerda entre cuadros de un mismo flujo.
#[derive(Default)]
pub struct Flujo {
    sps: [Option<Box<Sps>>; 32],
    pps: Vec<(u8, Box<Pps>)>,
    poc_msb: i32,
    poc_lsb: i32,
    frame_num: u32,
    frame_num_offset: u32,
}

impl Flujo {
    pub fn nuevo() -> Flujo {
        Flujo::default()
    }

    /// Lee los conjuntos de parámetros que traiga y la primera rebanada.
    pub fn cuadro(&mut self, datos: &[u8]) -> Res<Cuadro> {
        for unidad in unidades(datos) {
            let Some((&cabecera, cuerpo)) = unidad.split_first() else { continue };
            match cabecera & 0x1f {
                7 => self.leer_sps(&sin_escapes(cuerpo, 4096))?,
                8 => self.leer_pps(&sin_escapes(cuerpo, 4096))?,
                t @ (1 | 5) => return self.leer_rebanada(&sin_escapes(cuerpo, TOPE_REBANADA), t == 5, cabecera >> 5 & 3),
                2..=4 => return Err("no soportado: H.264 con rebanadas partidas"),
                _ => {}
            }
        }
        Err("el cuadro no trae ninguna rebanada H.264")
    }

    fn leer_sps(&mut self, datos: &[u8]) -> Res<()> {
        let mut l = Lector::nuevo(datos);
        let profile_idc = l.bits(8) as u8;
        l.saltar(8);
        let level_idc = l.bits(8) as u8;
        let id = l.ue_hasta(31)? as usize;
        let (mut chroma, mut separado, mut luma, mut croma, mut escalado) = (1u8, false, 0u8, 0u8, None);
        if matches!(profile_idc, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135) {
            chroma = l.ue_hasta(3)? as u8;
            if chroma == 3 {
                separado = l.si();
            }
            luma = l.ue_hasta(6)? as u8;
            croma = l.ue_hasta(6)? as u8;
            l.saltar(1);
            if l.si() {
                escalado = Some(listas(&mut l, if chroma == 3 { 6 } else { 2 }, None)?);
            }
        }
        let log2_max_frame_num_minus4 = l.ue_hasta(12)? as u8;
        let pic_order_cnt_type = l.ue_hasta(2)? as u8;
        let (mut log2_poc, mut siempre_cero, mut no_ref, mut abajo, mut offsets) = (0, false, 0, 0, Vec::new());
        if pic_order_cnt_type == 0 {
            log2_poc = l.ue_hasta(12)? as u8;
        } else if pic_order_cnt_type == 1 {
            siempre_cero = l.si();
            no_ref = l.se();
            abajo = l.se();
            for _ in 0..l.ue_hasta(255)? {
                offsets.push(l.se());
            }
        }
        let max_num_ref_frames = l.ue_hasta(16)? as u8;
        let gaps_allowed = l.si();
        let width_in_mbs = l.ue_hasta(1023)? + 1;
        let height_in_map_units = l.ue_hasta(1023)? + 1;
        let frame_mbs_only = l.si();
        let mbaff = !frame_mbs_only && l.si();
        let direct_8x8_inference = l.si();
        l.fin()?;
        self.sps[id] = Some(Box::new(Sps {
            profile_idc,
            level_idc,
            chroma_format_idc: chroma,
            separate_colour_plane: separado,
            bit_depth_luma_minus8: luma,
            bit_depth_chroma_minus8: croma,
            escalado,
            log2_max_frame_num_minus4,
            pic_order_cnt_type,
            log2_max_poc_lsb_minus4: log2_poc,
            delta_pic_order_always_zero: siempre_cero,
            offset_no_referencia: no_ref,
            offset_campo_de_abajo: abajo,
            offsets_de_referencia: offsets,
            max_num_ref_frames,
            gaps_allowed,
            width_in_mbs,
            height_in_map_units,
            frame_mbs_only,
            mb_adaptive_frame_field: mbaff,
            direct_8x8_inference,
        }));
        Ok(())
    }

    fn leer_pps(&mut self, datos: &[u8]) -> Res<()> {
        let mut l = Lector::nuevo(datos);
        let id = l.ue_hasta(255)? as u8;
        let sps_id = l.ue_hasta(31)? as u8;
        let sps = self.sps[usize::from(sps_id)].as_ref().ok_or("un PPS nombra un SPS que no ha llegado")?;
        let entropy_coding_mode = l.si();
        let bottom_field_pic_order_present = l.si();
        let grupos = l.ue_hasta(7)? as u8;
        let (mut tipo_mapa, mut ritmo) = (0u8, 0u16);
        if grupos > 0 {
            tipo_mapa = l.ue_hasta(6)? as u8;
            match tipo_mapa {
                0 => {
                    for _ in 0..=grupos {
                        l.ue();
                    }
                }
                2 => {
                    for _ in 0..grupos {
                        l.ue();
                        l.ue();
                    }
                }
                3..=5 => {
                    l.saltar(1);
                    ritmo = l.ue_hasta(0xffff)? as u16;
                }
                6 => {
                    let unidades = l.ue_hasta(1024 * 1024)?;
                    let bits = 32 - u32::from(grupos).leading_zeros();
                    for _ in 0..=unidades {
                        l.saltar(bits);
                        l.fin()?;
                    }
                }
                _ => {}
            }
        }
        let l0 = l.ue_hasta(31)? as u8;
        let l1 = l.ue_hasta(31)? as u8;
        let weighted_pred = l.si();
        let weighted_bipred_idc = l.bits(2) as u8;
        let qp = l.se().clamp(-128, 127) as i8;
        let qs = l.se().clamp(-128, 127) as i8;
        let desfase = l.se().clamp(-12, 12) as i8;
        let deblocking_control_present = l.si();
        let constrained_intra_pred = l.si();
        let redundant_pic_cnt_present = l.si();
        let base = sps.escalado.unwrap_or(Escalado::PLANO);
        let (mut transform_8x8_mode, mut escalado, mut segundo) = (false, base, desfase);
        if l.mas_rbsp() {
            transform_8x8_mode = l.si();
            if l.si() {
                let ocho = if transform_8x8_mode { if sps.chroma_format_idc == 3 { 6 } else { 2 } } else { 0 };
                escalado = listas(&mut l, ocho, sps.escalado.as_ref())?;
            }
            segundo = l.se().clamp(-12, 12) as i8;
        }
        l.fin()?;
        let pps = Box::new(Pps {
            sps_id,
            entropy_coding_mode,
            bottom_field_pic_order_present,
            num_slice_groups_minus1: grupos,
            slice_group_map_type: tipo_mapa,
            slice_group_change_rate_minus1: ritmo,
            num_ref_idx_l0_minus1: l0,
            num_ref_idx_l1_minus1: l1,
            weighted_pred,
            weighted_bipred_idc,
            pic_init_qp_minus26: qp,
            pic_init_qs_minus26: qs,
            chroma_qp_index_offset: desfase,
            second_chroma_qp_index_offset: segundo,
            deblocking_control_present,
            constrained_intra_pred,
            redundant_pic_cnt_present,
            transform_8x8_mode,
            escalado,
        });
        match self.pps.iter_mut().find(|p| p.0 == id) {
            Some(p) => p.1 = pps,
            None => self.pps.push((id, pps)),
        }
        Ok(())
    }

    fn leer_rebanada(&mut self, datos: &[u8], idr: bool, ref_idc: u8) -> Res<Cuadro> {
        let mut l = Lector::nuevo(datos);
        l.ue(); // first_mb_in_slice
        let tipo = l.ue_hasta(9)? % 5;
        let pps_id = l.ue_hasta(255)? as u8;
        let pps = self.pps.iter().find(|p| p.0 == pps_id).map(|p| p.1.clone()).ok_or("una rebanada nombra un PPS que no ha llegado")?;
        let sps = self.sps[usize::from(pps.sps_id)].clone().ok_or("falta el SPS de la rebanada")?;
        if sps.separate_colour_plane {
            l.saltar(2);
        }
        let log2_frame_num = u32::from(sps.log2_max_frame_num_minus4) + 4;
        let frame_num = l.bits(log2_frame_num);
        if !sps.frame_mbs_only && l.si() {
            return Err("no soportado: H.264 entrelazado por campos");
        }
        if idr {
            l.ue(); // idr_pic_id
        }
        let (mut lsb, mut abajo, mut delta) = (0i32, 0i32, [0i32; 2]);
        let log2_lsb = u32::from(sps.log2_max_poc_lsb_minus4) + 4;
        if sps.pic_order_cnt_type == 0 {
            lsb = l.bits(log2_lsb) as i32;
            if pps.bottom_field_pic_order_present {
                abajo = l.se();
            }
        } else if sps.pic_order_cnt_type == 1 && !sps.delta_pic_order_always_zero {
            delta[0] = l.se();
            if pps.bottom_field_pic_order_present {
                delta[1] = l.se();
            }
        }
        if pps.redundant_pic_cnt_present {
            l.ue();
        }
        // Lo que separa la cabecera del marcado de referencias.
        let (p, b, sp) = (tipo == 0, tipo == 1, tipo == 3);
        let mut activos = [u32::from(pps.num_ref_idx_l0_minus1), u32::from(pps.num_ref_idx_l1_minus1)];
        if b {
            l.saltar(1);
        }
        if p || sp || b {
            if l.si() {
                activos[0] = l.ue_hasta(31)?;
                if b {
                    activos[1] = l.ue_hasta(31)?;
                }
            }
            for _ in 0..if b { 2 } else { 1 } {
                if l.si() {
                    for _ in 0..64 {
                        let op = l.ue_hasta(3)?;
                        if op == 3 {
                            break;
                        }
                        l.ue();
                    }
                }
            }
        }
        if (pps.weighted_pred && (p || sp)) || (pps.weighted_bipred_idc == 1 && b) {
            let con_croma = sps.chroma_format_idc != 0 && !sps.separate_colour_plane;
            l.ue();
            if con_croma {
                l.ue();
            }
            for lado in 0..if b { 2 } else { 1 } {
                for _ in 0..=activos[lado] {
                    if l.si() {
                        l.se();
                        l.se();
                    }
                    if con_croma && l.si() {
                        for _ in 0..4 {
                            l.se();
                        }
                    }
                }
            }
        }
        let mut ordenes = Vec::new();
        let mut idr_larga = false;
        if ref_idc != 0 {
            if idr {
                l.saltar(1);
                idr_larga = l.si();
            } else if l.si() {
                for _ in 0..64 {
                    let op = l.ue_hasta(6)?;
                    match op {
                        0 => break,
                        // Quien lleva las referencias deja de nombrarla.
                        1 => ordenes.push(Orden::CortaFuera { diferencia: l.ue().saturating_add(1) }),
                        2 => {
                            l.ue();
                        }
                        3 => {
                            let diferencia = l.ue().saturating_add(1);
                            ordenes.push(Orden::CortaALarga { diferencia, indice: l.ue() });
                        }
                        4 => ordenes.push(Orden::TopeLargo(l.ue())),
                        5 => ordenes.push(Orden::Todo),
                        _ => ordenes.push(Orden::ActualLarga(l.ue())),
                    }
                }
            }
        }
        l.fin()?;
        let todo = ordenes.iter().any(|o| matches!(o, Orden::Todo));
        let max_frame_num = 1u32 << log2_frame_num;
        let offset = if idr {
            0
        } else if self.frame_num > frame_num {
            self.frame_num_offset.saturating_add(max_frame_num)
        } else {
            self.frame_num_offset
        };
        let mut poc = match sps.pic_order_cnt_type {
            0 => {
                let max = 1i32 << log2_lsb;
                let (msb_antes, lsb_antes) = if idr { (0, 0) } else { (self.poc_msb, self.poc_lsb) };
                let msb = if lsb < lsb_antes && lsb_antes - lsb >= max / 2 {
                    msb_antes.saturating_add(max)
                } else if lsb > lsb_antes && lsb - lsb_antes > max / 2 {
                    msb_antes.saturating_sub(max)
                } else {
                    msb_antes
                };
                if ref_idc != 0 {
                    (self.poc_msb, self.poc_lsb) = if todo { (0, 0) } else { (msb, lsb) };
                }
                let arriba = msb.saturating_add(lsb);
                [arriba, arriba.saturating_add(abajo)]
            }
            1 => {
                let n = sps.offsets_de_referencia.len() as u32;
                let mut abs = if n != 0 { offset.saturating_add(frame_num) } else { 0 };
                if ref_idc == 0 && abs > 0 {
                    abs -= 1;
                }
                let mut esperado = 0i32;
                if abs > 0 && n != 0 {
                    let ciclo = sps.offsets_de_referencia.iter().fold(0i32, |a, v| a.saturating_add(*v));
                    let (vueltas, resto) = ((abs - 1) / n, (abs - 1) % n);
                    esperado = (vueltas as i32).saturating_mul(ciclo);
                    for v in sps.offsets_de_referencia.iter().take(resto as usize + 1) {
                        esperado = esperado.saturating_add(*v);
                    }
                }
                if ref_idc == 0 {
                    esperado = esperado.saturating_add(sps.offset_no_referencia);
                }
                let arriba = esperado.saturating_add(delta[0]);
                [arriba, arriba.saturating_add(sps.offset_campo_de_abajo).saturating_add(delta[1])]
            }
            _ => {
                let v = if idr { 0 } else { offset.saturating_add(frame_num).saturating_mul(2) };
                let v = (if ref_idc == 0 { v.saturating_sub(1) } else { v }).min(i32::MAX as u32) as i32;
                [v, v]
            }
        };
        let mut num = frame_num;
        if todo {
            // Tras «olvidar todo» el cuadro cuenta como el primero.
            let base = poc[0].min(poc[1]);
            poc = [poc[0].saturating_sub(base), poc[1].saturating_sub(base)];
            num = 0;
        }
        self.frame_num = num;
        self.frame_num_offset = if todo { 0 } else { offset };
        Ok(Cuadro { sps, pps, idr, referencia: ref_idc != 0, frame_num: num, poc, ordenes, idr_larga })
    }
}
