//! Las cabeceras de H.264 (ISO/IEC 14496-10, 7.3): conjuntos de parámetros,
//! cada rebanada entera y el orden de salida (POC, 8.2.1).
//!
//! La unidad decodifica en formato largo: quien lee las cabeceras es el módulo,
//! que además necesita saber en qué bit empiezan los macrobloques de cada
//! rebanada. La biblioteca compartida (`video_flujo`) lee solo la primera
//! rebanada de un cuadro progresivo; de ella se usan los bits y las tablas.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use video_flujo::bits::{Lector, sin_escapes};
use video_flujo::h264::{Escalado, ZIGZAG_4, ZIGZAG_8};

type Res<T> = Result<T, &'static str>;

/// Lo más que se lee de una rebanada: su cabecera cabe de sobra.
const TOPE_CABECERA: usize = 4096;
/// Lo más que se lee de un conjunto de parámetros.
const TOPE_CONJUNTO: usize = 4096;

pub const TIPO_P: u8 = 0;
pub const TIPO_B: u8 = 1;
pub const TIPO_I: u8 = 2;
pub const TIPO_SP: u8 = 3;
pub const TIPO_SI: u8 = 4;

/// Paridad de un campo; juntos hacen el cuadro.
pub const ARRIBA: u8 = 1;
pub const ABAJO: u8 = 2;
pub const CUADRO: u8 = ARRIBA | ABAJO;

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
fn lista<const N: usize>(l: &mut Lector<'_>, zigzag: &[u8; N]) -> Res<Option<[u8; N]>> {
    let mut flujo = [0u8; N];
    let (mut ultimo, mut siguiente) = (8i32, 8i32);
    for (j, v) in flujo.iter_mut().enumerate() {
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
        *v = ultimo as u8;
    }
    Ok(Some(en_filas(&flujo, zigzag)))
}

/// Las listas de un SPS o PPS, con las reglas de caída (7.4.2.1.1): la que
/// falta copia la anterior de su clase, y la primera de cada clase, la de
/// `base` o la de fábrica.
fn listas(l: &mut Lector<'_>, ocho: usize, base: Option<&Escalado>) -> Res<Escalado> {
    let fabrica_4 = [en_filas(&INTRA_4, &ZIGZAG_4), en_filas(&INTER_4, &ZIGZAG_4)];
    let fabrica_8 = [en_filas(&INTRA_8, &ZIGZAG_8), en_filas(&INTER_8, &ZIGZAG_8)];
    let mut e = Escalado::PLANO;
    for i in 0..6 {
        let clase = i / 3;
        let caida = if i % 3 == 0 {
            base.map_or(fabrica_4[clase], |b| b.de_4[i])
        } else {
            e.de_4[i - 1]
        };
        e.de_4[i] = if l.si() { lista(l, &ZIGZAG_4)?.unwrap_or(fabrica_4[clase]) } else { caida };
    }
    for (i, d) in e.de_8.iter_mut().enumerate() {
        let de_base = base.map_or(fabrica_8[i], |b| b.de_8[i]);
        *d = if i < ocho && l.si() { lista(l, &ZIGZAG_8)?.unwrap_or(fabrica_8[i]) } else { de_base };
    }
    // Las de 4:4:4 se leen para no perder el sitio; no llegan a la unidad.
    for _ in 2..ocho {
        if l.si() {
            lista(l, &ZIGZAG_8)?;
        }
    }
    Ok(e)
}

#[derive(Clone)]
pub struct Sps {
    pub chroma_format_idc: u8,
    pub colores_separados: bool,
    pub bits_de_mas: (u8, u8),
    pub escalado: Option<Escalado>,
    /// Bits de `frame_num`.
    pub bits_frame_num: u32,
    pub tipo_poc: u8,
    pub bits_poc: u32,
    pub delta_siempre_cero: bool,
    pub offset_no_referencia: i32,
    pub offset_campo_de_abajo: i32,
    pub offsets: Vec<i32>,
    pub referencias: u8,
    pub ancho_mbs: u32,
    pub alto_de_mapa: u32,
    pub solo_cuadros: bool,
    pub mbaff: bool,
    pub directo_8x8: bool,
}

impl Sps {
    /// El alto del cuadro en macrobloques.
    pub fn alto_mbs(&self) -> u32 {
        self.alto_de_mapa * if self.solo_cuadros { 1 } else { 2 }
    }
}

#[derive(Clone)]
pub struct Pps {
    pub sps_id: u8,
    pub cabac: bool,
    pub orden_de_abajo: bool,
    pub grupos_menos_uno: u32,
    pub activos: [u32; 2],
    pub ponderada: bool,
    pub bipred: u8,
    pub qp: i32,
    pub desfase_croma: i32,
    pub desfase_croma_2: i32,
    pub control_de_filtro: bool,
    pub intra_restringida: bool,
    pub redundantes: bool,
    pub de_8x8: bool,
    /// Las propias o, si no trae, las del SPS.
    escalado: Option<Escalado>,
}

/// Los conjuntos de parámetros que han llegado.
#[derive(Default)]
pub struct Conjuntos {
    sps: BTreeMap<u8, Box<Sps>>,
    pps: BTreeMap<u8, Box<Pps>>,
}

impl Conjuntos {
    pub fn sps(&self, id: u8) -> Res<&Sps> {
        self.sps.get(&id).map(|s| &**s).ok_or("falta el SPS de la rebanada")
    }

    pub fn pps(&self, id: u8) -> Res<&Pps> {
        self.pps.get(&id).map(|p| &**p).ok_or("una rebanada nombra un PPS que no ha llegado")
    }

    /// Las matrices que rigen con el PPS `p`.
    pub fn escalado(&self, p: &Pps) -> Escalado {
        p.escalado.or_else(|| self.sps.get(&p.sps_id).and_then(|s| s.escalado)).unwrap_or(Escalado::PLANO)
    }

    pub fn leer_sps(&mut self, cuerpo: &[u8]) -> Res<()> {
        let datos = sin_escapes(cuerpo, TOPE_CONJUNTO);
        let mut l = Lector::nuevo(&datos);
        let perfil = l.bits(8);
        l.saltar(16);
        let id = l.ue_hasta(31)? as u8;
        let (mut croma_formato, mut separado, mut luma, mut croma, mut escalado) = (1u8, false, 0u8, 0u8, None);
        if matches!(perfil, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135) {
            croma_formato = l.ue_hasta(3)? as u8;
            if croma_formato == 3 {
                separado = l.si();
            }
            luma = l.ue_hasta(6)? as u8;
            croma = l.ue_hasta(6)? as u8;
            l.saltar(1);
            if l.si() {
                escalado = Some(listas(&mut l, if croma_formato == 3 { 6 } else { 2 }, None)?);
            }
        }
        let bits_frame_num = l.ue_hasta(12)? + 4;
        let tipo_poc = l.ue_hasta(2)? as u8;
        let (mut bits_poc, mut siempre_cero, mut no_ref, mut abajo, mut offsets) = (4, false, 0, 0, Vec::new());
        if tipo_poc == 0 {
            bits_poc = l.ue_hasta(12)? + 4;
        } else if tipo_poc == 1 {
            siempre_cero = l.si();
            no_ref = l.se();
            abajo = l.se();
            for _ in 0..l.ue_hasta(255)? {
                offsets.push(l.se());
            }
        }
        let referencias = l.ue_hasta(16)? as u8;
        l.saltar(1); // gaps_in_frame_num_value_allowed_flag
        let ancho_mbs = l.ue_hasta(1023)? + 1;
        let alto_de_mapa = l.ue_hasta(1023)? + 1;
        let solo_cuadros = l.si();
        let mbaff = !solo_cuadros && l.si();
        let directo_8x8 = l.si();
        l.fin()?;
        let sps = Sps {
            chroma_format_idc: croma_formato,
            colores_separados: separado,
            bits_de_mas: (luma, croma),
            escalado,
            bits_frame_num,
            tipo_poc,
            bits_poc,
            delta_siempre_cero: siempre_cero,
            offset_no_referencia: no_ref,
            offset_campo_de_abajo: abajo,
            offsets,
            referencias,
            ancho_mbs,
            alto_de_mapa,
            solo_cuadros,
            mbaff,
            directo_8x8,
        };
        self.sps.insert(id, Box::new(sps));
        Ok(())
    }

    pub fn leer_pps(&mut self, cuerpo: &[u8]) -> Res<()> {
        let datos = sin_escapes(cuerpo, TOPE_CONJUNTO);
        let mut l = Lector::nuevo(&datos);
        let id = l.ue_hasta(255)? as u8;
        let sps_id = l.ue_hasta(31)? as u8;
        let formato_croma = self.sps.get(&sps_id).ok_or("un PPS nombra un SPS que no ha llegado")?.chroma_format_idc;
        let escalado_sps = self.sps.get(&sps_id).and_then(|s| s.escalado);
        let cabac = l.si();
        let orden_de_abajo = l.si();
        let grupos = l.ue_hasta(7)?;
        if grupos > 0 {
            // El mapa de grupos solo se recorre: la unidad no los admite.
            match l.ue_hasta(6)? {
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
                    l.ue();
                }
                6 => {
                    let unidades = l.ue_hasta(1024 * 1024)?;
                    let bits = 32 - grupos.leading_zeros();
                    for _ in 0..=unidades {
                        l.saltar(bits);
                        l.fin()?;
                    }
                }
                _ => {}
            }
        }
        let l0 = l.ue_hasta(31)? + 1;
        let l1 = l.ue_hasta(31)? + 1;
        let ponderada = l.si();
        let bipred = l.bits(2) as u8;
        let qp = l.se().clamp(-26, 25) + 26;
        l.se(); // pic_init_qs_minus26
        let desfase = l.se().clamp(-12, 12);
        let control_de_filtro = l.si();
        let intra_restringida = l.si();
        let redundantes = l.si();
        let (mut de_8x8, mut escalado, mut segundo) = (false, None, desfase);
        if l.mas_rbsp() {
            de_8x8 = l.si();
            if l.si() {
                let ocho = if de_8x8 { if formato_croma == 3 { 6 } else { 2 } } else { 0 };
                escalado = Some(listas(&mut l, ocho, escalado_sps.as_ref())?);
            }
            segundo = l.se().clamp(-12, 12);
        }
        l.fin()?;
        let pps = Pps {
            sps_id,
            cabac,
            orden_de_abajo,
            grupos_menos_uno: grupos,
            activos: [l0, l1],
            ponderada,
            bipred,
            qp,
            desfase_croma: desfase,
            desfase_croma_2: segundo,
            control_de_filtro,
            intra_restringida,
            redundantes,
            de_8x8,
            escalado,
        };
        self.pps.insert(id, Box::new(pps));
        Ok(())
    }
}

/// Una operación de marcado de referencias (7.4.3.3).
#[derive(Clone, Copy)]
pub enum Marca {
    /// Deja de usarse la de corto plazo con ese `PicNum` de diferencia.
    CortaFuera(u32),
    /// Deja de usarse la de largo plazo con ese `LongTermPicNum`.
    LargaFuera(u32),
    CortaALarga { diferencia: u32, indice: u32 },
    /// Se olvidan las de largo plazo con índice desde este.
    TopeLargo(u32),
    Todo,
    ActualLarga(u32),
}

/// La cabecera entera de una rebanada.
pub struct Rebanada {
    /// Dónde está su byte de cabecera NAL en los datos, y cuánto ocupa.
    pub inicio: u32,
    pub largo: u32,
    pub referencia: bool,
    pub idr: bool,
    pub primer_mb: u32,
    pub tipo: u8,
    pub pps_id: u8,
    pub frame_num: u32,
    /// `CUADRO`, `ARRIBA` o `ABAJO`.
    pub campo: u8,
    poc_lsb: u32,
    delta_de_abajo: i32,
    delta: [i32; 2],
    pub redundante: u32,
    pub directo_espacial: bool,
    /// Cuántas entradas activas tiene cada lista.
    pub activos: [u32; 2],
    /// Los cambios a cada lista: (operación, valor).
    pub cambios: [Vec<(u32, u32)>; 2],
    pub denominadores: (u32, u32),
    /// Por lista: {peso, desfase} de luma, Cb y Cr de 32 referencias.
    pub pesos: [Vec<[i16; 6]>; 2],
    pub marcas: Vec<Marca>,
    pub idr_larga: bool,
    pub cabac_inicial: u32,
    pub qp_delta: i32,
    /// `disable_deblocking_filter_idc` y sus dos desfases.
    pub filtro: (u32, i32, i32),
    /// El bit donde empiezan los macrobloques, contado desde la cabecera NAL y
    /// sin los bytes de escape.
    pub bit: u32,
}

impl Rebanada {
    pub fn es_b(&self) -> bool {
        self.tipo == TIPO_B
    }

    pub fn es_p(&self) -> bool {
        self.tipo == TIPO_P || self.tipo == TIPO_SP
    }

    pub fn es_intra(&self) -> bool {
        self.tipo == TIPO_I || self.tipo == TIPO_SI
    }

    /// Si es del mismo cuadro o campo que `o` (7.4.1.2.4).
    pub fn misma_imagen(&self, o: &Rebanada) -> bool {
        self.frame_num == o.frame_num
            && self.campo == o.campo
            && self.idr == o.idr
            && self.poc_lsb == o.poc_lsb
            && self.delta == o.delta
    }
}

/// Lee la cabecera de la rebanada `unidad` (con su byte NAL), que está en la
/// posición `inicio` de los datos.
pub fn rebanada(c: &Conjuntos, unidad: &[u8], inicio: u32) -> Res<Rebanada> {
    let (&cabecera, cuerpo) = unidad.split_first().ok_or("una unidad NAL vacía")?;
    let (idr, ref_idc) = (cabecera & 0x1f == 5, cabecera >> 5 & 3);
    let datos = sin_escapes(cuerpo, TOPE_CABECERA);
    let mut l = Lector::nuevo(&datos);
    let primer_mb = l.ue_hasta(0x1f_ffff)?;
    let tipo = (l.ue_hasta(9)? % 5) as u8;
    let pps_id = l.ue_hasta(255)? as u8;
    let pps = c.pps(pps_id)?;
    let sps = c.sps(pps.sps_id)?;
    if sps.colores_separados {
        l.saltar(2);
    }
    let frame_num = l.bits(sps.bits_frame_num);
    let mut campo = CUADRO;
    if !sps.solo_cuadros && l.si() {
        campo = if l.si() { ABAJO } else { ARRIBA };
    }
    if idr {
        l.ue(); // idr_pic_id
    }
    let (mut poc_lsb, mut delta_de_abajo, mut delta) = (0, 0, [0; 2]);
    if sps.tipo_poc == 0 {
        poc_lsb = l.bits(sps.bits_poc);
        if pps.orden_de_abajo && campo == CUADRO {
            delta_de_abajo = l.se();
        }
    } else if sps.tipo_poc == 1 && !sps.delta_siempre_cero {
        delta[0] = l.se();
        if pps.orden_de_abajo && campo == CUADRO {
            delta[1] = l.se();
        }
    }
    let redundante = if pps.redundantes { l.ue() } else { 0 };
    let (es_b, es_p) = (tipo == TIPO_B, tipo == TIPO_P || tipo == TIPO_SP);
    let directo_espacial = es_b && l.si();
    let mut activos = [0, 0];
    if es_b || es_p {
        activos = [pps.activos[0], if es_b { pps.activos[1] } else { 0 }];
        if l.si() {
            activos[0] = l.ue_hasta(31)? + 1;
            if es_b {
                activos[1] = l.ue_hasta(31)? + 1;
            }
        }
    }
    let listas_usadas = if es_b { 2 } else { usize::from(es_p) };

    // ref_pic_list_modification
    let mut cambios: [Vec<(u32, u32)>; 2] = [Vec::new(), Vec::new()];
    for lista in cambios.iter_mut().take(listas_usadas) {
        if !l.si() {
            continue;
        }
        loop {
            let op = l.ue_hasta(3)?;
            if op == 3 {
                break;
            }
            lista.push((op, l.ue()));
            l.fin()?;
            if lista.len() > 64 {
                return Err("demasiados cambios a una lista de referencias");
            }
        }
    }

    // pred_weight_table
    let mut denominadores = (0, 0);
    let mut pesos: [Vec<[i16; 6]>; 2] = [Vec::new(), Vec::new()];
    if (pps.ponderada && es_p) || (pps.bipred == 1 && es_b) {
        let con_croma = sps.chroma_format_idc != 0 && !sps.colores_separados;
        denominadores.0 = l.ue_hasta(7)?;
        if con_croma {
            denominadores.1 = l.ue_hasta(7)?;
        }
        let (de_luma, de_croma) = (1i16 << denominadores.0, 1i16 << denominadores.1);
        let corto = |v: i32| v.clamp(-32768, 32767) as i16;
        for (lista, tabla) in pesos.iter_mut().enumerate().take(listas_usadas) {
            tabla.resize(32, [de_luma, 0, de_croma, 0, de_croma, 0]);
            for e in tabla.iter_mut().take(activos[lista].min(32) as usize) {
                if l.si() {
                    e[0] = corto(l.se());
                    e[1] = corto(l.se());
                }
                if con_croma && l.si() {
                    for v in e.iter_mut().skip(2) {
                        *v = corto(l.se());
                    }
                }
            }
            l.fin()?;
        }
    }

    // dec_ref_pic_marking
    let mut marcas = Vec::new();
    let mut idr_larga = false;
    if ref_idc != 0 {
        if idr {
            l.saltar(1);
            idr_larga = l.si();
        } else if l.si() {
            loop {
                let marca = match l.ue_hasta(6)? {
                    0 => break,
                    1 => Marca::CortaFuera(l.ue()),
                    2 => Marca::LargaFuera(l.ue()),
                    3 => {
                        let diferencia = l.ue();
                        Marca::CortaALarga { diferencia, indice: l.ue() }
                    }
                    4 => Marca::TopeLargo(l.ue()),
                    5 => Marca::Todo,
                    _ => Marca::ActualLarga(l.ue()),
                };
                marcas.push(marca);
                l.fin()?;
                if marcas.len() > 64 {
                    return Err("demasiadas órdenes de marcado de referencias");
                }
            }
        }
    }

    let cabac_inicial = if pps.cabac && tipo != TIPO_I && tipo != TIPO_SI { l.ue_hasta(2)? } else { 0 };
    let qp_delta = l.se().clamp(-87, 77);
    if tipo == TIPO_SP || tipo == TIPO_SI {
        if tipo == TIPO_SP {
            l.saltar(1);
        }
        l.se();
    }
    let mut filtro = (0, 0, 0);
    if pps.control_de_filtro {
        filtro.0 = l.ue_hasta(2)?;
        if filtro.0 != 1 {
            filtro.1 = l.se().clamp(-6, 6);
            filtro.2 = l.se().clamp(-6, 6);
        }
    }
    l.fin()?;
    // Con grupos de rebanadas sigue slice_group_change_cycle, que no se lee:
    // esas imágenes se rechazan.
    let mut bit = 8 + l.posicion() as u32;
    // Con CABAC los datos empiezan en un byte entero (7.3.4).
    if pps.cabac {
        bit = bit.next_multiple_of(8);
    }
    Ok(Rebanada {
        inicio,
        largo: unidad.len() as u32,
        referencia: ref_idc != 0,
        idr,
        primer_mb,
        tipo,
        pps_id,
        frame_num,
        campo,
        poc_lsb,
        delta_de_abajo,
        delta,
        redundante,
        directo_espacial,
        activos,
        cambios,
        denominadores,
        pesos,
        marcas,
        idr_larga,
        cabac_inicial,
        qp_delta,
        filtro,
        bit,
    })
}

/// Lo que se arrastra de un cuadro a otro para el orden de salida (8.2.1).
#[derive(Default)]
pub struct Orden {
    msb: i32,
    lsb: i32,
    frame_num: u32,
    offset: u32,
}

impl Orden {
    /// El orden del campo de arriba y del de abajo de la imagen que empieza con
    /// `r`; en un campo, los dos llevan el suyo.
    pub fn calcular(&mut self, sps: &Sps, r: &Rebanada) -> [i32; 2] {
        let todo = r.marcas.iter().any(|m| matches!(m, Marca::Todo));
        let max_frame_num = 1u32 << sps.bits_frame_num;
        let offset = if r.idr {
            0
        } else if self.frame_num > r.frame_num {
            self.offset.saturating_add(max_frame_num)
        } else {
            self.offset
        };
        let de_campo = |arriba: i32, abajo: i32| match r.campo {
            ARRIBA => [arriba, arriba],
            ABAJO => [abajo, abajo],
            _ => [arriba, abajo],
        };
        let mut poc = match sps.tipo_poc {
            0 => {
                let max = 1i32 << sps.bits_poc.min(16);
                let lsb = r.poc_lsb as i32;
                let (msb_antes, lsb_antes) = if r.idr { (0, 0) } else { (self.msb, self.lsb) };
                let msb = if lsb < lsb_antes && lsb_antes - lsb >= max / 2 {
                    msb_antes.saturating_add(max)
                } else if lsb > lsb_antes && lsb - lsb_antes > max / 2 {
                    msb_antes.saturating_sub(max)
                } else {
                    msb_antes
                };
                if r.referencia {
                    (self.msb, self.lsb) = (msb, lsb);
                }
                let arriba = msb.saturating_add(lsb);
                let abajo = if r.campo == CUADRO { arriba.saturating_add(r.delta_de_abajo) } else { arriba };
                de_campo(arriba, abajo)
            }
            1 => {
                let n = sps.offsets.len() as u32;
                let mut abs = if n != 0 { offset.saturating_add(r.frame_num) } else { 0 };
                if !r.referencia && abs > 0 {
                    abs -= 1;
                }
                let mut esperado = 0i32;
                if abs > 0 && n != 0 {
                    let ciclo = sps.offsets.iter().fold(0i32, |a, v| a.saturating_add(*v));
                    let (vueltas, resto) = ((abs - 1) / n, (abs - 1) % n);
                    esperado = (vueltas as i32).saturating_mul(ciclo);
                    for v in sps.offsets.iter().take(resto as usize + 1) {
                        esperado = esperado.saturating_add(*v);
                    }
                }
                if !r.referencia {
                    esperado = esperado.saturating_add(sps.offset_no_referencia);
                }
                let arriba = esperado.saturating_add(r.delta[0]);
                let abajo = if r.campo == CUADRO {
                    arriba.saturating_add(sps.offset_campo_de_abajo).saturating_add(r.delta[1])
                } else {
                    esperado.saturating_add(sps.offset_campo_de_abajo).saturating_add(r.delta[0])
                };
                de_campo(arriba, abajo)
            }
            _ => {
                let v = if r.idr { 0 } else { offset.saturating_add(r.frame_num).saturating_mul(2) };
                let v = (if r.referencia { v } else { v.saturating_sub(1) }).min(i32::MAX as u32) as i32;
                [v, v]
            }
        };
        let mut frame_num = r.frame_num;
        if todo {
            // Tras «olvidar todo» la imagen cuenta como la primera.
            let base = poc[0].min(poc[1]);
            poc = [poc[0].saturating_sub(base), poc[1].saturating_sub(base)];
            frame_num = 0;
            (self.msb, self.lsb) = (0, if r.campo == ABAJO { 0 } else { poc[0] });
        }
        self.frame_num = frame_num;
        self.offset = if todo { 0 } else { offset };
        poc
    }
}
