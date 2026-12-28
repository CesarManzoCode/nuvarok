//! Las cabeceras de H.265: el conjunto de la secuencia (SPS), el del cuadro
//! (PPS) y la de cada segmento de porción, hasta donde empiezan sus datos.
//! Solo los perfiles Main y Main 10 (4:2:0, sin las extensiones).

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::Fallo;

use super::matrices::{DIAGONAL_4X4, DIAGONAL_8X8, INTER_8X8, INTRA_8X8};
use crate::codec::bits::{Bits, mal};

/// Las matrices de escalado, en filas: por tamaño (4, 8, 16 y 32) y por clase
/// (intra Y, Cb, Cr e inter Y, Cb, Cr). Las de 32 solo usan la 0 y la 3.
#[derive(Clone)]
pub(super) struct Listas {
    pub de_4x4: [[u8; 16]; 6],
    pub de_8x8: [[u8; 64]; 6],
    pub de_16x16: [[u8; 64]; 6],
    pub de_32x32: [[u8; 64]; 6],
    pub dc_16x16: [u8; 6],
    pub dc_32x32: [u8; 6],
}

impl Listas {
    pub fn planas() -> Listas {
        Listas {
            de_4x4: [[16; 16]; 6],
            de_8x8: [[16; 64]; 6],
            de_16x16: [[16; 64]; 6],
            de_32x32: [[16; 64]; 6],
            dc_16x16: [16; 6],
            dc_32x32: [16; 6],
        }
    }

    /// Las de la norma cuando se activan sin mandarlas.
    fn por_omision() -> Listas {
        let mut l = Listas::planas();
        for i in 0..6 {
            let m = if i < 3 { INTRA_8X8 } else { INTER_8X8 };
            l.de_8x8[i] = m;
            l.de_16x16[i] = m;
            l.de_32x32[i] = m;
        }
        l
    }

    /// `scaling_list_data()`.
    fn leer(b: &mut Bits<'_>) -> Result<Listas, Fallo> {
        let mut l = Listas::por_omision();
        for tamano in 0..4usize {
            let paso = if tamano == 3 { 3 } else { 1 };
            for clase in (0..6usize).step_by(paso) {
                if !b.si()? {
                    let delta = b.ue_hasta(5, "scaling_list_pred_matrix_id_delta")? as usize * paso;
                    if delta == 0 {
                        continue;
                    }
                    let de = clase.checked_sub(delta).ok_or_else(|| mal("una lista de escalado que copia a una que no hay"))?;
                    match tamano {
                        0 => l.de_4x4[clase] = l.de_4x4[de],
                        1 => l.de_8x8[clase] = l.de_8x8[de],
                        2 => (l.de_16x16[clase], l.dc_16x16[clase]) = (l.de_16x16[de], l.dc_16x16[de]),
                        _ => (l.de_32x32[clase], l.dc_32x32[clase]) = (l.de_32x32[de], l.dc_32x32[de]),
                    }
                    continue;
                }
                let mut siguiente = 8i32;
                if tamano > 1 {
                    siguiente = b.se_entre(-7, 247, "scaling_list_dc_coef")? + 8;
                    let dc = if tamano == 2 { &mut l.dc_16x16[clase] } else { &mut l.dc_32x32[clase] };
                    *dc = siguiente as u8;
                }
                let destino: &mut [u8] = match tamano {
                    0 => &mut l.de_4x4[clase],
                    1 => &mut l.de_8x8[clase],
                    2 => &mut l.de_16x16[clase],
                    _ => &mut l.de_32x32[clase],
                };
                let orden: &[u8] = if tamano == 0 { &DIAGONAL_4X4 } else { &DIAGONAL_8X8 };
                for &sitio in orden {
                    siguiente = (siguiente + b.se_entre(-128, 127, "scaling_list_delta_coef")? + 256) % 256;
                    if let Some(d) = destino.get_mut(usize::from(sitio)) {
                        *d = siguiente as u8;
                    }
                }
            }
        }
        Ok(l)
    }
}

/// Un conjunto de referencias de corto plazo: (distancia en POC, la usa el
/// cuadro actual). Las de antes, de la más cercana a la más lejana; las de
/// después, igual.
#[derive(Clone, Default)]
pub(super) struct Conjunto {
    pub antes: Vec<(i32, bool)>,
    pub despues: Vec<(i32, bool)>,
}

/// `st_ref_pic_set()`. `previos` son los ya leídos del SPS; `en_porcion` si es
/// el que trae la propia porción.
fn conjunto(b: &mut Bits<'_>, previos: &[Conjunto], en_porcion: bool) -> Result<Conjunto, Fallo> {
    let mut c = Conjunto::default();
    if !previos.is_empty() && b.si()? {
        let atras = if en_porcion { b.ue_hasta(63, "delta_idx")? as usize + 1 } else { 1 };
        let origen = previos.len().checked_sub(atras).and_then(|i| previos.get(i)).ok_or_else(|| mal("un conjunto de referencias que no existe"))?;
        let negativo = b.si()?;
        let magnitud = b.ue_hasta(1 << 15, "abs_delta_rps")? as i32 + 1;
        let delta = if negativo { -magnitud } else { magnitud };
        let cuantas = origen.antes.len() + origen.despues.len();
        // (la usa el actual, entra en el conjunto nuevo)
        let mut marcas = Vec::new();
        for _ in 0..=cuantas {
            let usada = b.si()?;
            let entra = usada || b.si()?;
            marcas.push((usada, entra));
        }
        let marca = |i: usize| marcas.get(i).copied().unwrap_or((false, false));
        let na = origen.antes.len();
        let suma = |d: i32| d.saturating_add(delta);
        for (j, &(d, _)) in origen.despues.iter().enumerate().rev() {
            let (usada, entra) = marca(na + j);
            if suma(d) < 0 && entra {
                c.antes.push((suma(d), usada));
            }
        }
        let (usada, entra) = marca(cuantas);
        if delta < 0 && entra {
            c.antes.push((delta, usada));
        }
        for (j, &(d, _)) in origen.antes.iter().enumerate() {
            let (usada, entra) = marca(j);
            if suma(d) < 0 && entra {
                c.antes.push((suma(d), usada));
            }
        }
        for (j, &(d, _)) in origen.antes.iter().enumerate().rev() {
            let (usada, entra) = marca(j);
            if suma(d) > 0 && entra {
                c.despues.push((suma(d), usada));
            }
        }
        let (usada, entra) = marca(cuantas);
        if delta > 0 && entra {
            c.despues.push((delta, usada));
        }
        for (j, &(d, _)) in origen.despues.iter().enumerate() {
            let (usada, entra) = marca(na + j);
            if suma(d) > 0 && entra {
                c.despues.push((suma(d), usada));
            }
        }
    } else {
        let na = b.ue_hasta(16, "num_negative_pics")?;
        let nd = b.ue_hasta(16, "num_positive_pics")?;
        for (lado, n, signo) in [(&mut c.antes, na, -1), (&mut c.despues, nd, 1)] {
            let mut d = 0i32;
            for _ in 0..n {
                d += signo * (b.ue_hasta(1 << 15, "delta_poc")? as i32 + 1);
                lado.push((d, b.si()?));
            }
        }
    }
    if c.antes.len() + c.despues.len() > 16 {
        return Err(mal("un conjunto con más de 16 referencias"));
    }
    Ok(c)
}

#[derive(Clone)]
pub(super) struct Sps {
    pub id: u32,
    pub ancho: u32,
    pub alto: u32,
    /// Lo que se recorta a la izquierda, derecha, arriba y abajo, en píxeles.
    pub recorte: [u32; 4],
    pub bits_luma: u32,
    pub bits_croma: u32,
    pub log2_poc_lsb: u32,
    pub log2_cb_minimo: u32,
    pub log2_ctb: u32,
    pub log2_tu_minimo: u32,
    pub log2_tu_maximo: u32,
    pub profundidad_inter: u32,
    pub profundidad_intra: u32,
    pub listas: Option<Listas>,
    pub amp: bool,
    pub sao: bool,
    /// (bits de luma y de croma menos 1, log2 mínimo y máximo menos 3, sin filtro).
    pub pcm: Option<(u32, u32, u32, u32, bool)>,
    pub conjuntos: Vec<Conjunto>,
    /// Las de largo plazo del SPS: (POC lsb, la usa el actual).
    pub largas: Vec<(u32, bool)>,
    pub con_largas: bool,
    pub mvp_temporal: bool,
    pub suavizado_fuerte: bool,
}

impl Sps {
    pub fn ancho_ctbs(&self) -> u32 {
        self.ancho.div_ceil(1 << self.log2_ctb)
    }

    pub fn alto_ctbs(&self) -> u32 {
        self.alto.div_ceil(1 << self.log2_ctb)
    }
}

/// `profile_tier_level()`: dice el perfil general y salta lo demás.
fn perfil(b: &mut Bits<'_>, capas: u32) -> Result<u32, Fallo> {
    b.saltar(3)?;
    let perfil = b.u(5)?;
    b.saltar(32 + 4 + 43 + 1 + 8)?;
    let mut presentes = Vec::new();
    for _ in 0..capas {
        presentes.push((b.si()?, b.si()?));
    }
    if capas > 0 {
        b.saltar(2 * (8 - capas))?;
    }
    for (perfil, nivel) in presentes {
        if perfil {
            b.saltar(88)?;
        }
        if nivel {
            b.saltar(8)?;
        }
    }
    Ok(perfil)
}

pub(super) fn sps(nal: &[u8]) -> Result<Sps, Fallo> {
    let mut b = Bits::de_nal(nal);
    b.saltar(16 + 4)?;
    let capas = b.u(3)?;
    b.saltar(1)?;
    let perfil = perfil(&mut b, capas)?;
    if perfil >= 4 {
        return Err(Fallo::no_soportado(&format!("H.265 del perfil {perfil} (extensiones de rango o de pantalla)")));
    }
    let id = b.ue_hasta(15, "sps_seq_parameter_set_id")?;
    if b.ue_hasta(3, "chroma_format_idc")? != 1 {
        return Err(Fallo::no_soportado("H.265 que no es 4:2:0"));
    }
    let ancho = b.ue_hasta(8192, "pic_width_in_luma_samples")?;
    let alto = b.ue_hasta(8192, "pic_height_in_luma_samples")?;
    let mut recorte = [0; 4];
    if b.si()? {
        for r in &mut recorte {
            *r = 2 * b.ue_hasta(4096, "conf_win_offset")?;
        }
    }
    let bits_luma = 8 + b.ue_hasta(8, "bit_depth_luma")?;
    let bits_croma = 8 + b.ue_hasta(8, "bit_depth_chroma")?;
    if bits_luma > 10 || bits_croma > 10 {
        return Err(Fallo::no_soportado(&format!("H.265 de {} bits", bits_luma.max(bits_croma))));
    }
    let log2_poc_lsb = 4 + b.ue_hasta(12, "log2_max_pic_order_cnt_lsb")?;
    let desde = if b.si()? { 0 } else { capas };
    for _ in desde..=capas {
        b.ue()?;
        b.ue()?;
        b.ue()?;
    }
    let log2_cb_minimo = 3 + b.ue_hasta(3, "log2_min_luma_coding_block_size")?;
    let log2_ctb = log2_cb_minimo + b.ue_hasta(3, "log2_diff_max_min_luma_coding_block_size")?;
    let log2_tu_minimo = 2 + b.ue_hasta(3, "log2_min_luma_transform_block_size")?;
    let log2_tu_maximo = log2_tu_minimo + b.ue_hasta(3, "log2_diff_max_min_luma_transform_block_size")?;
    if !(4..=6).contains(&log2_ctb) || log2_tu_maximo > 5 || log2_tu_minimo >= log2_cb_minimo {
        return Err(mal("tamaños de bloque que no existen"));
    }
    if ancho == 0 || alto == 0 || ancho % (1 << log2_cb_minimo) != 0 || alto % (1 << log2_cb_minimo) != 0 {
        return Err(mal(&format!("un cuadro de {ancho}×{alto}")));
    }
    let profundidad_inter = b.ue_hasta(4, "max_transform_hierarchy_depth_inter")?;
    let profundidad_intra = b.ue_hasta(4, "max_transform_hierarchy_depth_intra")?;
    let mut listas = None;
    if b.si()? {
        listas = Some(if b.si()? { Listas::leer(&mut b)? } else { Listas::por_omision() });
    }
    let amp = b.si()?;
    let sao = b.si()?;
    let mut pcm = None;
    if b.si()? {
        let luma = b.u(4)?;
        let croma = b.u(4)?;
        let minimo = b.ue_hasta(2, "log2_min_pcm_luma_coding_block_size")?;
        let maximo = minimo + b.ue_hasta(2, "log2_diff_max_min_pcm_luma_coding_block_size")?;
        pcm = Some((luma, croma, minimo, maximo, b.si()?));
    }
    let mut conjuntos = Vec::new();
    for _ in 0..b.ue_hasta(64, "num_short_term_ref_pic_sets")? {
        let c = conjunto(&mut b, &conjuntos, false)?;
        conjuntos.push(c);
    }
    let con_largas = b.si()?;
    let mut largas = Vec::new();
    if con_largas {
        for _ in 0..b.ue_hasta(32, "num_long_term_ref_pics_sps")? {
            largas.push((b.u(log2_poc_lsb)?, b.si()?));
        }
    }
    let mvp_temporal = b.si()?;
    let suavizado_fuerte = b.si()?;
    // Detrás van la VUI y las extensiones, que estos perfiles no usan.
    Ok(Sps {
        id,
        ancho,
        alto,
        recorte,
        bits_luma,
        bits_croma,
        log2_poc_lsb,
        log2_cb_minimo,
        log2_ctb,
        log2_tu_minimo,
        log2_tu_maximo,
        profundidad_inter,
        profundidad_intra,
        listas,
        amp,
        sao,
        pcm,
        conjuntos,
        largas,
        con_largas,
        mvp_temporal,
        suavizado_fuerte,
    })
}

#[derive(Clone)]
pub(super) struct Pps {
    pub id: u32,
    pub sps: u32,
    pub dependientes: bool,
    pub con_salida: bool,
    pub bits_extra: u32,
    pub signo_oculto: bool,
    pub cabac_inicial: bool,
    pub refs_l0: u32,
    pub refs_l1: u32,
    pub qp_inicial: i32,
    pub intra_restringida: bool,
    pub salto_de_transformada: bool,
    /// Con `cu_qp_delta`, su profundidad.
    pub delta_qp: Option<u32>,
    pub desfase_cb: i32,
    pub desfase_cr: i32,
    pub croma_por_porcion: bool,
    pub pesos: bool,
    pub pesos_bi: bool,
    pub sin_cuantizar: bool,
    /// Los anchos y altos de las baldosas en CTB. Vacíos sin baldosas.
    pub columnas: Vec<u32>,
    pub filas: Vec<u32>,
    pub filtro_entre_baldosas: bool,
    pub sincronia_de_filas: bool,
    pub filtro_entre_porciones: bool,
    pub filtro_cambiable: bool,
    pub sin_filtro: bool,
    pub beta: i32,
    pub tc: i32,
    pub listas: Option<Listas>,
    pub cambia_listas: bool,
    pub nivel_paralelo: u32,
    pub extension_de_porcion: bool,
}

/// Las baldosas de un lado: `cuantas` sobre `total` CTB.
fn baldosas(b: &mut Bits<'_>, cuantas: u32, total: u32, uniformes: bool) -> Result<Vec<u32>, Fallo> {
    if uniformes {
        return Ok((0..cuantas).map(|i| (i + 1) * total / cuantas - i * total / cuantas).collect());
    }
    let mut v = Vec::new();
    let mut quedan = total;
    for _ in 1..cuantas {
        let n = 1 + b.ue_hasta(512, "un tamaño de baldosa")?;
        quedan = quedan.checked_sub(n).filter(|&q| q > 0).ok_or_else(|| mal("las baldosas no caben en el cuadro"))?;
        v.push(n);
    }
    v.push(quedan);
    Ok(v)
}

/// El PPS necesita su SPS para repartir las baldosas.
pub(super) fn pps(nal: &[u8], de: impl Fn(u32) -> Option<Sps>) -> Result<Pps, Fallo> {
    let mut b = Bits::de_nal(nal);
    b.saltar(16)?;
    let id = b.ue_hasta(63, "pps_pic_parameter_set_id")?;
    let sps = b.ue_hasta(15, "pps_seq_parameter_set_id")?;
    let s = de(sps).ok_or_else(|| mal(&format!("el PPS {id} usa el SPS {sps}, que no llegó")))?;
    let dependientes = b.si()?;
    let con_salida = b.si()?;
    let bits_extra = b.u(3)?;
    let signo_oculto = b.si()?;
    let cabac_inicial = b.si()?;
    let refs_l0 = 1 + b.ue_hasta(14, "num_ref_idx_l0_default_active")?;
    let refs_l1 = 1 + b.ue_hasta(14, "num_ref_idx_l1_default_active")?;
    let qp_inicial = 26 + b.se_entre(-38, 25, "init_qp")?;
    let intra_restringida = b.si()?;
    let salto_de_transformada = b.si()?;
    let delta_qp = if b.si()? { Some(b.ue_hasta(3, "diff_cu_qp_delta_depth")?) } else { None };
    let desfase_cb = b.se_entre(-12, 12, "pps_cb_qp_offset")?;
    let desfase_cr = b.se_entre(-12, 12, "pps_cr_qp_offset")?;
    let croma_por_porcion = b.si()?;
    let pesos = b.si()?;
    let pesos_bi = b.si()?;
    let sin_cuantizar = b.si()?;
    let hay_baldosas = b.si()?;
    let sincronia_de_filas = b.si()?;
    let (mut columnas, mut filas, mut filtro_entre_baldosas) = (Vec::new(), Vec::new(), true);
    if hay_baldosas {
        let nc = 1 + b.ue_hasta(19, "num_tile_columns")?;
        let nf = 1 + b.ue_hasta(21, "num_tile_rows")?;
        let uniformes = b.si()?;
        columnas = baldosas(&mut b, nc, s.ancho_ctbs(), uniformes)?;
        filas = baldosas(&mut b, nf, s.alto_ctbs(), uniformes)?;
        filtro_entre_baldosas = b.si()?;
    }
    let filtro_entre_porciones = b.si()?;
    let (mut filtro_cambiable, mut sin_filtro, mut beta, mut tc) = (false, false, 0, 0);
    if b.si()? {
        filtro_cambiable = b.si()?;
        sin_filtro = b.si()?;
        if !sin_filtro {
            beta = b.se_entre(-6, 6, "pps_beta_offset")?;
            tc = b.se_entre(-6, 6, "pps_tc_offset")?;
        }
    }
    let listas = if b.si()? { Some(Listas::leer(&mut b)?) } else { None };
    let cambia_listas = b.si()?;
    let nivel_paralelo = b.ue_hasta(4, "log2_parallel_merge_level")?;
    let extension_de_porcion = b.si()?;
    if b.si()? && b.u(4)? != 0 {
        return Err(Fallo::no_soportado("H.265 con extensiones en el PPS"));
    }
    Ok(Pps {
        id,
        sps,
        dependientes,
        con_salida,
        bits_extra,
        signo_oculto,
        cabac_inicial,
        refs_l0,
        refs_l1,
        qp_inicial,
        intra_restringida,
        salto_de_transformada,
        delta_qp,
        desfase_cb,
        desfase_cr,
        croma_por_porcion,
        pesos,
        pesos_bi,
        sin_cuantizar,
        columnas,
        filas,
        filtro_entre_baldosas,
        sincronia_de_filas,
        filtro_entre_porciones,
        filtro_cambiable,
        sin_filtro,
        beta,
        tc,
        listas,
        cambia_listas,
        nivel_paralelo,
        extension_de_porcion,
    })
}

/// Los pesos de una referencia: (diferencia de peso, desfase) de luma, Cb y Cr.
pub(super) type Pesos = [(i32, i32); 3];

/// Una referencia de largo plazo que nombra la porción.
#[derive(Clone, Copy)]
pub(super) struct Larga {
    pub lsb: u32,
    pub usada: bool,
    /// Los ciclos de POC que lleva por detrás, si los dice.
    pub ciclos: Option<u32>,
}

/// Lo que dice un segmento independiente; los dependientes lo heredan.
#[derive(Clone)]
pub(super) struct Porcion {
    pub pps: u32,
    /// 0 B, 1 P, 2 I.
    pub tipo: u32,
    pub poc_lsb: u32,
    pub cortas: Conjunto,
    pub largas: Vec<Larga>,
    pub mvp_temporal: bool,
    pub sao_luma: bool,
    pub sao_croma: bool,
    pub refs: [u32; 2],
    pub cambios: [Option<Vec<u32>>; 2],
    pub mvd_l1_cero: bool,
    pub cabac_inicial: bool,
    pub colocada_de_l0: bool,
    pub colocada: u32,
    pub log2_pesos: [u32; 2],
    pub pesos: [Vec<Pesos>; 2],
    pub candidatos: u32,
    pub qp: i32,
    pub desfase_cb: i32,
    pub desfase_cr: i32,
    pub sin_filtro: bool,
    pub beta: i32,
    pub tc: i32,
    pub filtro_entre_porciones: bool,
}

pub(super) struct Segmento {
    pub primero: bool,
    pub dependiente: bool,
    pub direccion: u32,
    /// `None` en uno dependiente.
    pub porcion: Option<Porcion>,
    pub pps: u32,
    /// Los bytes de la cabecera contando los de la NAL, sin los de prevención.
    pub cabecera: u32,
}

/// Bits que hacen falta para contar de 0 a `n` - 1.
fn bits_para(n: u32) -> u32 {
    32 - n.saturating_sub(1).leading_zeros()
}

fn tabla_de_pesos(b: &mut Bits<'_>, p: &mut Porcion, croma_log2: u32) -> Result<(), Fallo> {
    for lista in 0..2 {
        let n = p.refs[lista];
        let mut luma = Vec::new();
        for _ in 0..n {
            luma.push(b.si()?);
        }
        let mut croma = Vec::new();
        for _ in 0..n {
            croma.push(b.si()?);
        }
        for (l, c) in luma.into_iter().zip(croma) {
            let mut pesos: Pesos = [(0, 0); 3];
            if l {
                pesos[0].0 = b.se_entre(-128, 127, "delta_luma_weight")?;
                pesos[0].1 = b.se_entre(-128, 127, "luma_offset")?;
            }
            if c {
                for par in &mut pesos[1..] {
                    par.0 = b.se_entre(-128, 127, "delta_chroma_weight")?;
                    let delta = b.se_entre(-512, 511, "delta_chroma_offset")?;
                    let peso = (1i32 << croma_log2) + par.0;
                    par.1 = (delta - ((128 * peso) >> croma_log2) + 128).clamp(-128, 127);
                }
            }
            p.pesos[lista].push(pesos);
        }
    }
    Ok(())
}

/// La cabecera de un segmento de porción. `de` da el PPS y su SPS.
pub(super) fn segmento<'a>(nal: &[u8], de: impl Fn(u32) -> Option<(&'a Pps, &'a Sps)>) -> Result<Segmento, Fallo> {
    let tipo_nal = u32::from(*nal.first().ok_or_else(|| mal("una NAL vacía"))? >> 1 & 63);
    let mut b = Bits::de_nal(nal);
    b.saltar(16)?;
    let primero = b.si()?;
    if (16..=23).contains(&tipo_nal) {
        b.si()?;
    }
    let id = b.ue_hasta(63, "slice_pic_parameter_set_id")?;
    let (pps, sps) = de(id).ok_or_else(|| mal(&format!("una porción usa el PPS {id}, que no llegó")))?;
    let (mut dependiente, mut direccion) = (false, 0);
    if !primero {
        if pps.dependientes {
            dependiente = b.si()?;
        }
        let total = sps.ancho_ctbs() * sps.alto_ctbs();
        direccion = b.u(bits_para(total))?;
        if direccion == 0 || direccion >= total {
            return Err(mal("una porción empieza fuera del cuadro"));
        }
    }
    let mut porcion = None;
    if !dependiente {
        porcion = Some(independiente(&mut b, tipo_nal, pps, sps)?);
    }
    if !pps.columnas.is_empty() || pps.sincronia_de_filas {
        let n = b.ue_hasta(8192, "num_entry_point_offsets")?;
        if n > 0 {
            let largo = 1 + b.ue_hasta(31, "offset_len")?;
            for _ in 0..n {
                b.saltar(largo)?;
            }
        }
    }
    if pps.extension_de_porcion {
        let n = b.ue_hasta(256, "slice_segment_header_extension_length")?;
        b.saltar(8 * n)?;
    }
    // byte_alignment(): un 1 y ceros hasta el byte.
    Ok(Segmento { primero, dependiente, direccion, porcion, pps: id, cabecera: b.leidos() / 8 + 1 })
}

fn independiente(b: &mut Bits<'_>, tipo_nal: u32, pps: &Pps, sps: &Sps) -> Result<Porcion, Fallo> {
    b.saltar(pps.bits_extra)?;
    let tipo = b.ue_hasta(2, "slice_type")?;
    if pps.con_salida {
        b.si()?;
    }
    let mut p = Porcion {
        pps: pps.id,
        tipo,
        poc_lsb: 0,
        cortas: Conjunto::default(),
        largas: Vec::new(),
        mvp_temporal: false,
        sao_luma: false,
        sao_croma: false,
        refs: [0, 0],
        cambios: [None, None],
        mvd_l1_cero: false,
        cabac_inicial: false,
        colocada_de_l0: true,
        colocada: 0,
        log2_pesos: [0, 0],
        pesos: [Vec::new(), Vec::new()],
        candidatos: 5,
        qp: 0,
        desfase_cb: 0,
        desfase_cr: 0,
        sin_filtro: pps.sin_filtro,
        beta: pps.beta,
        tc: pps.tc,
        filtro_entre_porciones: pps.filtro_entre_porciones,
    };
    // Las IDR (19 y 20) no llevan POC ni referencias.
    if tipo_nal != 19 && tipo_nal != 20 {
        p.poc_lsb = b.u(sps.log2_poc_lsb)?;
        let cuantos = sps.conjuntos.len() as u32;
        if !b.si()? {
            p.cortas = conjunto(b, &sps.conjuntos, true)?;
        } else {
            let i = if cuantos > 1 { b.u(bits_para(cuantos))? } else { 0 };
            p.cortas = sps.conjuntos.get(i as usize).ok_or_else(|| mal("un conjunto de referencias que no existe"))?.clone();
        }
        if sps.con_largas {
            let del_sps = sps.largas.len() as u32;
            let n_sps = if del_sps > 0 { b.ue_hasta(del_sps, "num_long_term_sps")? } else { 0 };
            let n = b.ue_hasta(16, "num_long_term_pics")?;
            let mut ciclos = 0u32;
            for i in 0..n_sps + n {
                let (lsb, usada) = if i < n_sps {
                    let j = if del_sps > 1 { b.u(bits_para(del_sps))? } else { 0 };
                    *sps.largas.get(j as usize).ok_or_else(|| mal("una referencia larga que no existe"))?
                } else {
                    (b.u(sps.log2_poc_lsb)?, b.si()?)
                };
                if i == n_sps {
                    ciclos = 0;
                }
                let con_ciclos = b.si()?;
                if con_ciclos {
                    ciclos = ciclos.saturating_add(b.ue_hasta(1 << 15, "delta_poc_msb_cycle_lt")?);
                }
                p.largas.push(Larga { lsb, usada, ciclos: con_ciclos.then_some(ciclos) });
            }
        }
        if sps.mvp_temporal {
            p.mvp_temporal = b.si()?;
        }
    }
    if sps.sao {
        p.sao_luma = b.si()?;
        p.sao_croma = b.si()?;
    }
    let usadas = p.cortas.antes.iter().chain(&p.cortas.despues).filter(|r| r.1).count() + p.largas.iter().filter(|r| r.usada).count();
    let usadas = usadas as u32;
    if tipo != 2 {
        p.refs = [pps.refs_l0, if tipo == 0 { pps.refs_l1 } else { 0 }];
        if b.si()? {
            p.refs[0] = 1 + b.ue_hasta(14, "num_ref_idx_l0_active")?;
            if tipo == 0 {
                p.refs[1] = 1 + b.ue_hasta(14, "num_ref_idx_l1_active")?;
            }
        }
        if usadas == 0 || usadas > 8 {
            return Err(mal(&format!("una porción inter con {usadas} referencias")));
        }
        if pps.cambia_listas && usadas > 1 {
            for lista in 0..if tipo == 0 { 2 } else { 1 } {
                if b.si()? {
                    let mut v = Vec::new();
                    for _ in 0..p.refs[lista] {
                        v.push(b.u(bits_para(usadas))?);
                    }
                    p.cambios[lista] = Some(v);
                }
            }
        }
        if tipo == 0 {
            p.mvd_l1_cero = b.si()?;
        }
        if pps.cabac_inicial {
            p.cabac_inicial = b.si()?;
        }
        if p.mvp_temporal {
            if tipo == 0 {
                p.colocada_de_l0 = b.si()?;
            }
            if p.refs[usize::from(!p.colocada_de_l0)] > 1 {
                p.colocada = b.ue_hasta(14, "collocated_ref_idx")?;
            }
        }
        if (pps.pesos && tipo == 1) || (pps.pesos_bi && tipo == 0) {
            p.log2_pesos[0] = b.ue_hasta(7, "luma_log2_weight_denom")?;
            let croma = p.log2_pesos[0] as i32 + b.se_entre(-7, 7, "delta_chroma_log2_weight_denom")?;
            if !(0..=7).contains(&croma) {
                return Err(mal("un denominador de pesos de croma que no existe"));
            }
            p.log2_pesos[1] = croma as u32;
            tabla_de_pesos(b, &mut p, croma as u32)?;
        }
        p.candidatos = 5 - b.ue_hasta(4, "five_minus_max_num_merge_cand")?;
    }
    p.qp = pps.qp_inicial.saturating_add(b.se_entre(-87, 87, "slice_qp_delta")?);
    if !(-12..=51).contains(&p.qp) {
        return Err(mal(&format!("un QP de {}", p.qp)));
    }
    if pps.croma_por_porcion {
        p.desfase_cb = b.se_entre(-12, 12, "slice_cb_qp_offset")?;
        p.desfase_cr = b.se_entre(-12, 12, "slice_cr_qp_offset")?;
    }
    if pps.filtro_cambiable && b.si()? {
        p.sin_filtro = b.si()?;
        if !p.sin_filtro {
            p.beta = b.se_entre(-6, 6, "slice_beta_offset")?;
            p.tc = b.se_entre(-6, 6, "slice_tc_offset")?;
        }
    }
    if pps.filtro_entre_porciones && (p.sao_luma || p.sao_croma || !p.sin_filtro) {
        p.filtro_entre_porciones = b.si()?;
    }
    Ok(p)
}
