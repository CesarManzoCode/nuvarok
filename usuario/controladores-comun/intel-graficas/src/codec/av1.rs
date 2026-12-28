//! AV1 de 8 y 10 bits, perfil principal, en AVP (gen 12 en adelante): las OBU,
//! los ocho huecos de referencia, las probabilidades y mapas que acompañan a
//! cada cuadro y las órdenes. Órdenes y medidas cotejadas con
//! intel-media-driver (`mhw_vdbox_avp_*`, `decode_av1_*`).
//!
//! Un paquete puede traer varios cuadros (uno oculto y otro que se ve): se
//! decodifican todos y sale el que se ve. Los cuadros son de este decodificador;
//! no dependen de los números que ponga quien pide.

mod cabecera;
pub(super) mod tablas;

use alloc::vec;
use alloc::vec::Vec;

use controlador::fallo::{Con, Fallo};
use controlador::familias::video::codec::Decodificar;

use self::cabecera::{Cabecera, Cuadro, Referencia, SIN_PRINCIPAL, Secuencia, distancia};
use self::tablas::{PROBABILIDADES, RELLENO_ANTES, RELLENO_DESPUES, RELLENO_FLUJO, contexto_q, probabilidades};
use super::bits::{Bits, mal};
use super::lote::{Lote, cabecera as orden_de, direccion};
use super::mfx::{self, MFX_WAIT, despertar_pozo};
use super::superficie::Forma;
use super::{Lector, Mesa, Salida};
use crate::chip::Chip;
use crate::memoria::Bufer;

/// Una orden de AVP.
pub(super) const fn avp(cual: u32) -> u32 {
    3 << 29 | 2 << 27 | 3 << 23 | cual << 16
}

const PIPE_MODE_SELECT: u32 = avp(0x00);
pub(super) const SURFACE_STATE: u32 = avp(0x01);
const PIPE_BUF_ADDR_STATE: u32 = avp(0x02);
pub(super) const IND_OBJ_BASE_ADDR_STATE: u32 = avp(0x03);
/// `VD_CONTROL_STATE` para AVP.
const CONTROL_STATE: u32 = avp(0x0a);
pub(super) const TILE_CODING: u32 = avp(0x15);
pub(super) const INTER_PRED_STATE: u32 = avp(0x12);
const BSD_OBJECT: u32 = avp(0x20);
pub(super) const PIC_STATE: u32 = avp(0x30);
pub(super) const SEGMENT_STATE: u32 = avp(0x32);
pub(super) const INLOOP_FILTER_STATE: u32 = avp(0x33);
const VD_PIPELINE_FLUSH: u32 = orden_de(2, 7, 4, 0);

/// Los cuadros que se guardan: los ocho huecos, el que se decodifica y el que sale.
const CUADROS: usize = 10;
/// Las baldosas de un cuadro, como mucho.
const BALDOSAS: u32 = 64 * 64;

/// Cómo crece cada búfer de filas con el cuadro (en líneas de 64 bytes).
#[derive(Clone, Copy)]
pub(super) enum Regla {
    /// Por superbloque del ancho máximo de una baldosa (4096).
    Linea,
    /// Por superbloque del ancho del cuadro.
    Ancho,
    /// Por superbloque del alto.
    Alto,
    /// Por columna de baldosas.
    Columnas,
    /// Por baldosa.
    Baldosas,
    Uno,
}

/// (palabra en `PIPE_BUF_ADDR_STATE`, regla, factor, extra); factor y extra van
/// por {8 bits, 8 bits y sb128, 10 bits, 10 bits y sb128}.
pub(super) type Fila = (usize, Regla, [u32; 4], [u32; 4]);

#[rustfmt::skip]
pub(super) const FILAS: [Fila; 35] = [
    (62, Regla::Linea, [2, 4, 2, 4], [0; 4]),
    (65, Regla::Ancho, [2, 4, 2, 4], [0; 4]),
    (68, Regla::Linea, [2, 4, 4, 8], [0; 4]),
    (71, Regla::Ancho, [2, 4, 4, 8], [0; 4]),
    (74, Regla::Linea, [4, 8, 4, 8], [0; 4]),
    (77, Regla::Ancho, [4, 8, 4, 8], [0; 4]),
    (80, Regla::Alto, [1; 4], [1; 4]),
    (83, Regla::Columnas, [7; 4], [0; 4]),
    (86, Regla::Columnas, [5; 4], [0; 4]),
    (89, Regla::Columnas, [5; 4], [0; 4]),
    (92, Regla::Linea, [9, 17, 11, 21], [0; 4]),
    (95, Regla::Linea, [3, 4, 3, 5], [0; 4]),
    (98, Regla::Linea, [3, 4, 3, 5], [0; 4]),
    (101, Regla::Ancho, [9, 17, 11, 21], [0; 4]),
    (104, Regla::Ancho, [3, 4, 3, 5], [0; 4]),
    (107, Regla::Ancho, [3, 4, 3, 5], [0; 4]),
    (110, Regla::Alto, [8, 16, 10, 20], [0; 4]),
    (113, Regla::Alto, [2, 4, 3, 5], [0; 4]),
    (116, Regla::Alto, [2, 4, 3, 5], [0; 4]),
    (119, Regla::Linea, [8, 16, 10, 20], [1, 1, 2, 2]),
    (128, Regla::Ancho, [8, 16, 10, 20], [1, 1, 2, 2]),
    (137, Regla::Alto, [8, 16, 10, 20], [1, 1, 2, 2]),
    (140, Regla::Columnas, [1; 4], [0; 4]),
    (143, Regla::Alto, [1; 4], [1; 4]),
    (146, Regla::Baldosas, [1; 4], [0; 4]),
    (149, Regla::Alto, [22, 44, 29, 58], [22, 44, 29, 58]),
    (152, Regla::Alto, [8, 16, 10, 20], [8, 16, 10, 20]),
    (155, Regla::Alto, [8, 16, 10, 20], [8, 16, 10, 20]),
    (158, Regla::Alto, [9, 17, 11, 22], [2; 4]),
    (161, Regla::Alto, [5, 9, 6, 12], [1; 4]),
    (164, Regla::Alto, [5, 9, 6, 12], [1; 4]),
    (176, Regla::Uno, [1; 4], [0; 4]),
    (179, Regla::Uno, [1; 4], [0; 4]),
    // Los dos últimos, desde Meteor Lake.
    (170, Regla::Alto, [4, 8, 5, 10], [1; 4]),
    (173, Regla::Alto, [2, 4, 3, 5], [1; 4]),
];

/// Las medidas de un cuadro de las que salen las de los búferes de filas, en
/// superbloques.
pub(super) struct Lados {
    /// Lo más ancho que puede ser una baldosa.
    pub linea: u64,
    pub ancho: u64,
    pub alto: u64,
    /// En baldosas.
    pub columnas: u64,
    pub baldosas: u64,
    /// Cuál de los cuatro juegos de factores.
    pub juego: usize,
}

impl Lados {
    /// Los bytes de uno de los búferes de `FILAS`.
    pub fn bytes(&self, (_, regla, factor, extra): &Fila) -> u64 {
        let (factor, extra) = (u64::from(factor[self.juego]), u64::from(extra[self.juego]));
        let lineas = match regla {
            Regla::Linea => self.linea * factor + extra,
            Regla::Ancho => self.ancho * factor + extra,
            Regla::Alto => self.alto * factor + extra,
            Regla::Columnas => self.columnas * factor,
            Regla::Baldosas => self.baldosas * factor,
            Regla::Uno => factor,
        };
        lineas * 64
    }
}

/// Un cuadro decodificado y lo que AVP dejó de él.
#[derive(Default)]
struct Guardado {
    info: Referencia,
    forma: Option<Forma>,
    /// (columnas, filas) de bloques de 4×4.
    mi: (u32, u32),
    segmentacion: bool,
    hay_mapa: bool,
    superficie: Option<Bufer>,
    /// Las probabilidades con las que sigue quien lo tome de principal.
    probabilidades: Option<Bufer>,
    vectores: Option<Bufer>,
    mapa: Option<Bufer>,
}

/// Lo que se ve de un cuadro guardado, para quien sirve de referencia.
#[derive(Clone, Copy)]
struct Ref {
    va: u64,
    forma: Forma,
    ancho: u32,
    alto: u32,
    orden: u32,
    ordenes: [u32; 7],
    tipo: u32,
    mi: (u32, u32),
    vectores: u64,
}

/// Los datos de una baldosa dentro del paquete.
struct Trozo {
    desde: u32,
    largo: u32,
    grupo: u32,
    en_grupo: u32,
    ultima_del_grupo: bool,
}

/// Un cuadro cuya cabecera ya se leyó y aún junta baldosas.
struct Pendiente {
    c: Cabecera,
    baldosas: Vec<Trozo>,
    grupos: u32,
}

/// La carga de relleno que piden las gráficas de gen 12 antes de cada lote.
#[derive(Default)]
struct Relleno {
    destino: Option<Bufer>,
    flujo: Option<Bufer>,
    vectores: Option<Bufer>,
    probabilidades: Option<Bufer>,
}

#[derive(Default)]
pub(crate) struct Av1 {
    secuencia: Option<Secuencia>,
    sitios: [Option<usize>; 8],
    cuadros: Vec<Guardado>,
    omision: [Option<Bufer>; 4],
    filas: Vec<Option<Bufer>>,
    intrabc: Option<Bufer>,
    relleno: Relleno,
}

/// Una OBU: (tipo, (capa temporal, espacial), dónde empieza su contenido, largo).
fn obu(datos: &[u8], desde: usize) -> Result<(u32, (u32, u32), usize, usize), Fallo> {
    let cortada = || mal("una OBU cortada");
    let cabeza = *datos.get(desde).ok_or_else(cortada)?;
    if cabeza & 0x80 != 0 {
        return Err(mal("una OBU con el bit prohibido"));
    }
    let tipo = u32::from(cabeza >> 3 & 15);
    let mut i = desde + 1;
    let mut capa = (0, 0);
    if cabeza & 4 != 0 {
        let e = *datos.get(i).ok_or_else(cortada)?;
        capa = (u32::from(e >> 5), u32::from(e >> 3 & 3));
        i += 1;
    }
    let largo = if cabeza & 2 != 0 {
        let mut v = 0u64;
        for n in 0..8 {
            let b = *datos.get(i).ok_or_else(cortada)?;
            i += 1;
            v |= u64::from(b & 0x7f) << (7 * n);
            if b & 0x80 == 0 {
                break;
            }
        }
        usize::try_from(v).map_err(|_| cortada())?
    } else {
        datos.len().saturating_sub(i)
    };
    if largo > datos.len().saturating_sub(i) {
        return Err(cortada());
    }
    Ok((tipo, capa, i, largo))
}

/// Un `tile_group_obu` que empieza en `desde` del paquete.
fn grupo(p: &mut Pendiente, datos: &[u8], desde: usize, hasta: usize) -> Result<(), Fallo> {
    let t = &p.c.baldosas;
    let n = t.columnas * t.filas;
    let d = datos.get(desde..hasta).ok_or_else(|| mal("un grupo de baldosas cortado"))?;
    let mut b = Bits::nuevo(d);
    let (mut primera, mut ultima) = (0, n.saturating_sub(1));
    if n > 1 && b.si()? {
        primera = b.u(t.bits_columnas + t.bits_filas)?;
        ultima = b.u(t.bits_columnas + t.bits_filas)?;
    }
    if n > BALDOSAS || primera as usize != p.baldosas.len() || ultima < primera || ultima >= n {
        return Err(mal("los grupos de baldosas no van seguidos"));
    }
    let mut i = b.byte_siguiente();
    for baldosa in primera..=ultima {
        let largo = if baldosa == ultima {
            d.len().saturating_sub(i)
        } else {
            let bytes = t.bytes_de_tamano as usize;
            let tamano = d.get(i..i + bytes).ok_or_else(|| mal("falta el tamaño de una baldosa"))?;
            i += bytes;
            tamano.iter().rev().fold(0usize, |v, &x| v << 8 | usize::from(x)).saturating_add(1)
        };
        if largo == 0 || largo > d.len().saturating_sub(i) {
            return Err(mal("una baldosa fuera del paquete"));
        }
        p.baldosas.push(Trozo {
            desde: (desde + i) as u32,
            largo: largo as u32,
            grupo: p.grupos,
            en_grupo: baldosa - primera,
            ultima_del_grupo: baldosa == ultima,
        });
        i += largo;
    }
    p.grupos += 1;
    Ok(())
}

/// Las referencias cuyos vectores AVP proyecta en este cuadro (§7.9).
fn proyeccion(c: &Cabecera, refs: &[Option<Ref>; 7], mi: (u32, u32), bits: u32) -> u32 {
    let orden = |i: usize| refs[i].map_or(0, |r| r.orden);
    let vale = |i: usize| refs[i].is_some_and(|r| r.tipo != 0 && r.tipo != 2 && r.mi == mi);
    let despues = |i: usize| distancia(bits, orden(i), c.orden) > 0;
    let mut quedan = 2i32;
    let mut mascara = 0;
    let mut usar = |i: usize, quedan: &mut i32| {
        if vale(i) {
            mascara |= 1 << i;
            *quedan -= 1;
        }
    };
    if let Some(ultima) = refs[0] {
        if ultima.ordenes[6] != orden(3) {
            usar(0, &mut quedan);
        }
        // LAST gasta su sitio se pueda proyectar o no.
        quedan = 1;
    }
    for i in [4, 5] {
        if despues(i) {
            usar(i, &mut quedan);
        }
    }
    if despues(6) && quedan >= 0 {
        usar(6, &mut quedan);
    }
    if quedan >= 0 {
        usar(1, &mut quedan);
    }
    mascara
}

/// Lo que se calcula de un cuadro antes de escribir sus órdenes.
struct Plan<'a> {
    c: &'a Cabecera,
    s: &'a Secuencia,
    forma: Forma,
    mi: (u32, u32),
    refs: [Option<Ref>; 7],
    mapa_entra: bool,
    mapa_cero: bool,
    mapa_sale: bool,
}

fn estado_del_cuadro(l: &mut Lote, chip: &Chip, p: &Plan<'_>) {
    let (c, s) = (p.c, p.s);
    let diez = u32::from(s.bits > 8);
    let intra = c.intra();
    let o = l.orden(PIC_STATE, if chip.graficos >= 1255 { 76 } else { 51 });
    o[1] = (c.ancho - 1) | (c.alto - 1) << 16;
    o[2] = 1 | diez << 3
        | u32::from(s.sb128) << 7
        | u32::from(s.bits_de_orden > 0) << 9
        | s.bits_de_orden.saturating_sub(1) << 10
        | u32::from(s.filtro_intra) << 16
        | u32::from(s.borde_intra) << 17
        | u32::from(s.filtro_doble) << 18
        | u32::from(s.interintra) << 19
        | u32::from(s.enmascarada) << 20
        | u32::from(s.jnt_comp) << 21;
    o[3] = u32::from(c.pantalla)
        | u32::from(c.entero) << 1
        | u32::from(c.deformado) << 2
        | u32::from(!(c.sin_perdida || c.intrabc || !s.cdef)) << 4
        | u32::from(c.restauracion != [0; 3]) << 6
        | c.tipo << 16
        | u32::from(intra) << 19
        | u32::from(c.resiliente) << 22
        | u32::from(c.intrabc) << 23
        | (c.principal as u32) << 28;
    // El último segmento con algún rasgo y si alguno pide leerlo antes del salto.
    let ultimo = c.rasgos.iter().rposition(|r| r.iter().any(Option::is_some)).filter(|_| c.segmentos).unwrap_or(0);
    let antes_del_salto = c.rasgos.iter().any(|r| r[5..].iter().any(Option::is_some));
    o[4] = u32::from(c.segmentos)
        | u32::from(c.actualiza_mapa) << 1
        | u32::from(!intra && c.prediccion_temporal) << 2
        | u32::from(c.segmentos && antes_del_salto) << 3
        | (ultimo as u32) << 4
        | u32::from(c.delta_q.is_some()) << 7
        | c.delta_q.unwrap_or(0) << 8
        | u32::from(c.sin_perdida) << 10
        | u32::from(p.mapa_cero) << 11
        | u32::from(p.mapa_entra) << 12
        | u32::from(p.mapa_sale) << 13
        | c.q_base << 16
        | (c.dq_y_dc as u32 & 0x7f) << 24;
    let siete = |v: i32| v as u32 & 0x7f;
    o[5] = siete(c.dq_u_dc) | siete(c.dq_u_ac) << 8 | siete(c.dq_v_dc) << 16 | siete(c.dq_v_ac) << 24;
    let mut sesgos = 0;
    let mut lados = 0;
    if !intra && s.bits_de_orden > 0 {
        for (i, r) in (1u32..).zip(&p.refs) {
            let Some(r) = r else {
                continue;
            };
            let d = distancia(s.bits_de_orden, r.orden, c.orden);
            sesgos |= u32::from(d > 0) << i;
            lados |= u32::from(d > 0 || r.orden == c.orden) << i;
        }
    }
    o[6] = u32::from(c.alta_precision)
        | u32::from(c.referencias_dobles) << 1
        | c.filtro_de_interpolacion << 2
        | u32::from(c.modo_conmutable) << 6
        | u32::from(c.usa_vectores_de_referencia) << 7
        | sesgos << 8
        | c.orden << 16;
    let saltos = if c.con_salto { c.salto } else { [0; 2] };
    o[7] = u32::from(c.transformadas_reducidas)
        | c.modo_de_transformada << 1
        | u32::from(c.con_salto) << 4
        | saltos[0] << 5
        | saltos[1] << 9
        | lados << 24;
    for i in 1..8 {
        o[8] |= c.globales_tipo[i] << (3 * i) | u32::from(c.globales_invalidas[i]) << (24 + i);
    }
    // Los coeficientes con la precisión que pide AVP, de dos en dos.
    for i in 1..8 {
        let tipo = c.globales_tipo[i];
        let mut m = c.globales[i];
        if tipo >= 2 {
            m[2] = (m[2] - (1 << 16)) >> 1;
            m[3] >>= 1;
        }
        if tipo == 3 {
            m[4] >>= 1;
            m[5] = (m[5] - (1 << 16)) >> 1;
        } else {
            (m[4], m[5]) = (-m[3], m[2]);
        }
        if tipo >= 1 {
            let corrido = if tipo == 1 { 13 + u32::from(!c.alta_precision) } else { 10 };
            m[0] >>= corrido;
            m[1] >>= corrido;
        }
        for (j, [bajo, alto]) in [[m[0], m[1]], [m[2], m[3]], [m[4], m[5]]].into_iter().enumerate() {
            o[9 + 3 * (i - 1) + j] = bajo as u32 & 0xffff | (alto as u32) << 16;
        }
    }
    // El hueco 0 es el propio cuadro y los demás, LAST a ALTREF en orden.
    o[30] = 0x7654_3210;
    if !intra {
        let propio = (c.ancho - 1) | (c.alto - 1) << 16;
        o[31] = propio;
        o[39] = 1 << 14 | 1 << 30;
        for (i, r) in p.refs.iter().enumerate() {
            let Some(r) = r else {
                continue;
            };
            o[32 + i] = (r.ancho - 1) | (r.alto - 1) << 16;
            // La escala en coma fija de 14 bits, la vertical abajo.
            let escala = |de: u32, a: u32| (de * (1 << 14) + a / 2) / a;
            o[40 + i] = escala(r.alto, c.alto) | escala(r.ancho, c.ancho) << 16;
        }
    }
    let pista = |i: usize| if !intra && s.bits_de_orden > 0 { p.refs[i].map_or(0, |r| r.orden) } else { 0 };
    let propia = if s.bits_de_orden > 0 { c.orden } else { 0 };
    o[47] = propia | pista(0) << 8 | pista(1) << 16 | pista(2) << 24;
    o[48] = pista(3) | pista(4) << 8 | pista(5) << 16 | pista(6) << 24;
}

/// `AVP_INTER_PRED_STATE`: los números de orden de las referencias de cada
/// referencia y cuáles se proyectan.
fn estado_de_prediccion(l: &mut Lote, p: &Plan<'_>) {
    let inter = !p.c.intra() && p.s.bits_de_orden > 0;
    let o = l.orden(INTER_PRED_STATE, 15);
    if !inter {
        return;
    }
    for (i, r) in p.refs.iter().enumerate() {
        let Some(r) = r else {
            continue;
        };
        for (j, &orden) in r.ordenes.iter().enumerate() {
            o[1 + 2 * i + j / 4] |= orden << (8 * (j % 4));
        }
    }
    o[2] |= proyeccion(p.c, &p.refs, p.mi, p.s.bits_de_orden) << 24;
}

fn estados_de_segmento(l: &mut Lote, c: &Cabecera) {
    for n in 0..if c.segmentos { 8usize } else { 1 } {
        let r = if c.segmentos { c.rasgos[n] } else { [None; 8] };
        let valor = |i: usize| r[i].unwrap_or(0) as u32;
        let mascara = r.iter().enumerate().fold(0, |m, (i, x)| m | u32::from(x.is_some()) << i);
        let sin_perdida = c.sin_perdida_por_segmento[n];
        let [qy, qu, qv] = match c.matrices {
            Some(m) if !sin_perdida => m,
            _ => [15; 3],
        };
        let o = l.orden(SEGMENT_STATE, 4);
        o[1] = n as u32;
        o[2] = mascara
            | (valor(0) & 0x1ff) << 8
            | (valor(6) & 1) << 17
            | (valor(7) & 1) << 18
            | u32::from(sin_perdida) << 19
            | qy << 20
            | qu << 24
            | qv << 28;
        let siete = |i: usize| valor(i) & 0x7f;
        o[3] = siete(1) | siete(2) << 7 | siete(3) << 14 | siete(4) << 21 | (valor(5) & 7) << 28;
    }
}

fn filtros(l: &mut Lote, c: &Cabecera) {
    let o = l.orden(INLOOP_FILTER_STATE, 15);
    let [y0, y1, u, v] = c.niveles;
    let (lf_resolucion, lf_varios) = c.delta_lf.unwrap_or((0, false));
    o[1] = y0
        | y1 << 6
        | u << 12
        | v << 18
        | c.nitidez << 24
        | u32::from(c.deltas_activos) << 27
        | lf_resolucion << 28
        | u32::from(lf_varios) << 30
        | u32::from(c.delta_lf.is_some()) << 31;
    let siete = |v: i32| v as u32 & 0x7f;
    for (i, &d) in c.deltas_de_referencia.iter().enumerate() {
        o[2 + i / 4] |= siete(d) << (8 * (i % 4));
    }
    o[4] = siete(c.deltas_de_modo[0]) | siete(c.deltas_de_modo[1]) << 8;
    for i in 0..8 {
        o[5 + i / 4] |= c.cdef_y[i] << (6 * (i % 4));
        o[7 + i / 4] |= c.cdef_uv[i] << (6 * (i % 4));
    }
    o[5] |= c.cdef_bits << 28 | c.cdef_amortiguacion << 30;
    // Sin superresolución: el ancho de salida es el del cuadro y el divisor, 8.
    o[9] = (c.ancho - 1) | 8 << 16;
    let [ry, ru, rv] = c.restauracion;
    let unidad = if c.restauracion == [0; 3] { 0 } else { c.unidad_de_restauracion + 1 };
    o[10] = ry
        | ru << 2
        | rv << 4
        | unidad << 8
        | u32::from((ru != 0 || rv != 0) && c.unidad_menor_en_croma == 0) << 10;
}

fn superficie_avp(l: &mut Lote, cual: u32, f: &Forma) {
    // NV12 o P010.
    let formato: u32 = if f.bytes == 1 { 4 } else { 13 };
    let o = l.orden(SURFACE_STATE, 5);
    o[1] = (f.paso() - 1) | cual << 28;
    o[2] = f.filas() | formato << 27;
}

/// Abre la tubería de AVP y elige AV1; `modo` es lo demás de la palabra 1, cero
/// al decodificar, y `adelanto`, cuánto se lee por adelantado del origen.
pub(super) fn abrir_tuberia(l: &mut Lote, chip: &Chip, modo: u32, adelanto: u32) {
    l.orden(CONTROL_STATE, 3)[1] = 1 | mfx::sin_ahorro_de_reloj(chip);
    l.palabra(MFX_WAIT);
    let o = l.orden(PIPE_MODE_SELECT, if chip.graficos >= 1255 { 7 } else { 6 });
    o[1] = 2 << 5 | modo;
    if let Some(p) = o.get_mut(6) {
        *p = adelanto;
    }
    l.palabra(MFX_WAIT);
}

/// Las palabras de `AVP_TILE_CODING`.
fn largo_de_baldosa(chip: &Chip) -> usize {
    if chip.graficos >= 1255 { 7 } else { 6 }
}

pub(super) fn buferes(l: &mut Lote, chip: &Chip, direcciones: &[(usize, u64)]) {
    let largo = match chip.graficos {
        g if g >= 2000 => 215,
        g if g >= 1255 => 212,
        _ => 188,
    };
    let o = l.orden(PIPE_BUF_ADDR_STATE, largo);
    for &(palabra, va) in direcciones {
        if va != 0 && palabra + 1 < o.len() {
            direccion(o, palabra, va);
        }
    }
}

fn flujo_de(l: &mut Lote, chip: &Chip, va: u64, largo: usize) {
    let o = l.orden(IND_OBJ_BASE_ADDR_STATE, if chip.graficos >= 1255 { 9 } else { 6 });
    direccion(o, 1, va);
    direccion(o, 4, va + (largo as u64).next_multiple_of(4096));
}

impl Av1 {
    fn referencia(&self, sitio: usize) -> Option<Ref> {
        let g = self.cuadros.get((*self.sitios.get(sitio)?)?)?;
        Some(Ref {
            va: g.superficie.as_ref()?.ggtt,
            forma: g.forma?,
            ancho: g.info.ancho,
            alto: g.info.alto,
            orden: g.info.orden,
            ordenes: g.info.ordenes,
            tipo: g.info.tipo,
            mi: g.mi,
            vectores: g.vectores.as_ref()?.ggtt,
        })
    }

    /// Un cuadro guardado que ya nadie mira, distinto del que va a salir.
    fn libre(&mut self, sale: Option<usize>) -> Result<usize, Fallo> {
        let libre = (0..self.cuadros.len()).find(|&i| Some(i) != sale && !self.sitios.contains(&Some(i)));
        if let Some(i) = libre {
            return Ok(i);
        }
        if self.cuadros.len() >= CUADROS {
            return Err(Fallo::protocolo("AV1 se quedó sin cuadros libres"));
        }
        self.cuadros.push(Guardado::default());
        Ok(self.cuadros.len() - 1)
    }

    fn por_omision(&mut self, mesa: &mut Mesa<'_>, q: usize) -> Result<u64, Fallo> {
        let q = q.min(3);
        if let Some(b) = &self.omision[q] {
            return Ok(b.ggtt);
        }
        let va = mesa.asegurar(&mut self.omision[q], PROBABILIDADES.next_multiple_of(4096) as u64)?;
        if let Some(b) = &self.omision[q] {
            b.memoria.escribir(0, &probabilidades(q)).con("escribir las probabilidades de AV1")?;
        }
        Ok(va)
    }

    /// La carga de relleno de gen 12: un cuadro de 16×16 que va delante.
    fn rellenar(&mut self, mesa: &mut Mesa<'_>, l: &mut Lote, filas: &[(usize, u64)]) -> Result<(), Fallo> {
        let inicial = self.por_omision(mesa, 3)?;
        let r = &mut self.relleno;
        let nuevo = r.flujo.is_none();
        let forma = Forma { ancho: 16, alto: 16, bytes: 1 };
        let destino = mesa.asegurar(&mut r.destino, forma.largo().max(32 << 10))?;
        let flujo = mesa.asegurar(&mut r.flujo, 4096)?;
        if nuevo && let Some(b) = &r.flujo {
            let bytes: Vec<u8> = RELLENO_FLUJO.iter().flat_map(|p| p.to_le_bytes()).collect();
            b.memoria.escribir(0, &bytes).con("escribir el flujo de relleno")?;
        }
        let vectores = mesa.asegurar(&mut r.vectores, 4096)?;
        let adaptadas = mesa.asegurar(&mut r.probabilidades, PROBABILIDADES.next_multiple_of(4096) as u64)?;
        for p in RELLENO_ANTES {
            l.palabra(p);
        }
        let mut direcciones = vec![(18, destino), (27, inicial), (30, adaptadas), (56, vectores)];
        direcciones.extend_from_slice(filas);
        buferes(l, mesa.chip, &direcciones);
        flujo_de(l, mesa.chip, flujo, RELLENO_FLUJO.len() * 4);
        for p in RELLENO_DESPUES {
            l.palabra(p);
        }
        Ok(())
    }

    /// Los búferes de filas del tamaño del cuadro y dónde va cada uno.
    fn filas(&mut self, mesa: &mut Mesa<'_>, c: &Cabecera, s: &Secuencia, mi: (u32, u32)) -> Result<Vec<(usize, u64)>, Fallo> {
        let mib = if s.sb128 { 5 } else { 4 };
        let columnas = u64::from(c.baldosas.columnas);
        let lados = Lados {
            linea: if s.sb128 { 32 } else { 64 },
            ancho: u64::from(mi.0 >> mib),
            alto: u64::from(mi.1 >> mib),
            columnas,
            baldosas: columnas * u64::from(c.baldosas.filas),
            juego: usize::from(s.bits > 8) * 2 + usize::from(s.sb128),
        };
        let cuantos = if mesa.chip.graficos >= 1270 { FILAS.len() } else { FILAS.len() - 2 };
        let mut v = Vec::with_capacity(cuantos);
        self.filas.resize_with(FILAS.len(), || None);
        for (fila, sitio) in FILAS.iter().zip(&mut self.filas).take(cuantos) {
            v.push((fila.0, mesa.asegurar(sitio, lados.bytes(fila).next_multiple_of(4096))?));
        }
        Ok(v)
    }

    /// Manda las órdenes de un cuadro con todas sus baldosas en el hueco `actual`.
    fn emitir(
        &mut self,
        mesa: &mut Mesa<'_>,
        p: &Pendiente,
        s: &Secuencia,
        actual: &mut Guardado,
        flujo: (u64, usize),
    ) -> Result<(), Fallo> {
        let c = &p.c;
        let chip = mesa.chip;
        let mut refs = [None; 7];
        if !c.intra() {
            for (r, &sitio) in refs.iter_mut().zip(&c.indices) {
                let hallada = self.referencia(sitio).ok_or_else(|| mal("falta un cuadro de referencia"))?;
                let vale = |de: u32, a: u32| 2 * a >= de && a <= 16 * de;
                if !vale(hallada.ancho, c.ancho) || !vale(hallada.alto, c.alto) {
                    return Err(mal("una referencia de un tamaño que no se puede escalar"));
                }
                *r = Some(hallada);
            }
        }
        let principal = match c.principal {
            SIN_PRINCIPAL => None,
            n => Some(c.indices.get(n).and_then(|&i| self.sitios.get(i).copied().flatten()).ok_or_else(|| mal("falta la referencia principal"))?),
        };

        let lado = if s.sb128 { 128 } else { 64 };
        let forma = Forma { ancho: c.ancho.next_multiple_of(lado), alto: c.alto.next_multiple_of(lado), bytes: if s.bits > 8 { 2 } else { 1 } };
        let mib = if s.sb128 { 5 } else { 4 };
        let mi = ((c.ancho.next_multiple_of(8) >> 2).next_multiple_of(1 << mib), (c.alto.next_multiple_of(8) >> 2).next_multiple_of(1 << mib));
        let superbloques = u64::from(mi.0 >> mib) * u64::from(mi.1 >> mib);

        let destino = mesa.asegurar(&mut actual.superficie, forma.largo())?;
        let vectores = mesa.asegurar(&mut actual.vectores, (superbloques * if s.sb128 { 16 } else { 4 } * 64).next_multiple_of(4096))?;
        let largo_del_mapa = superbloques * if s.sb128 { 8 } else { 2 } * 64;
        let mapa = mesa.asegurar(&mut actual.mapa, largo_del_mapa.next_multiple_of(4096))?;

        // Las probabilidades de partida y dónde quedan las adaptadas.
        let tamano = PROBABILIDADES.next_multiple_of(4096) as u64;
        let propias = mesa.asegurar(&mut actual.probabilidades, tamano)?;
        let inicial = match principal {
            None => self.por_omision(mesa, contexto_q(c.q_base))?,
            Some(i) => self.cuadros.get(i).and_then(|g| g.probabilidades.as_ref()).ok_or_else(|| Fallo::protocolo("una referencia sin probabilidades"))?.ggtt,
        };
        if c.sin_guardar_probabilidades {
            // El que venga detrás parte de donde partió este.
            let fuente = match principal {
                None => self.omision[contexto_q(c.q_base).min(3)].as_ref(),
                Some(i) => self.cuadros.get(i).and_then(|g| g.probabilidades.as_ref()),
            };
            if let (Some(de), Some(a)) = (fuente, &actual.probabilidades) {
                let mut copia = vec![0; PROBABILIDADES];
                de.memoria.leer(0, &mut copia).con("leer las probabilidades de AV1")?;
                a.memoria.escribir(0, &copia).con("copiar las probabilidades de AV1")?;
            }
        }

        // El mapa de segmentos del principal, si sirve.
        let previo = principal.and_then(|i| self.cuadros.get(i)).filter(|g| g.mi == mi && g.segmentacion && g.hay_mapa);
        let previo = previo.and_then(|g| g.mapa.as_ref());
        if c.segmentos
            && !c.actualiza_mapa
            && let (Some(de), Some(a)) = (previo, &actual.mapa)
        {
            let mut copia = vec![0; largo_del_mapa as usize];
            de.memoria.leer(0, &mut copia).con("leer el mapa de segmentos")?;
            a.memoria.escribir(0, &copia).con("copiar el mapa de segmentos")?;
        }
        let previo = previo.map(|b| b.ggtt);
        let hereda = c.segmentos && (c.prediccion_temporal || !c.actualiza_mapa);
        let entra = previo.filter(|_| hereda);
        let plan = Plan {
            c,
            s,
            forma,
            mi,
            refs,
            mapa_entra: entra.is_some(),
            mapa_cero: hereda && entra.is_none(),
            mapa_sale: c.segmentos && c.actualiza_mapa,
        };

        let filas = self.filas(mesa, c, s, mi)?;
        let intrabc = if c.intrabc { Some(mesa.asegurar(&mut self.intrabc, forma.largo())?) } else { None };

        let mut l = Lote::default();
        despertar_pozo(&mut l, chip, false);
        if chip.graficos < 1255 {
            self.rellenar(mesa, &mut l, &filas)?;
        }
        abrir_tuberia(&mut l, chip, 0, 0);
        superficie_avp(&mut l, 0, &forma);
        if !c.intra() {
            // El 6 es el propio cuadro; del 7 al 13, LAST a ALTREF.
            superficie_avp(&mut l, 6, &forma);
            for (cual, r) in (7..).zip(&plan.refs) {
                superficie_avp(&mut l, cual, r.as_ref().map_or(&plan.forma, |r| &r.forma));
            }
        }
        if intrabc.is_some() {
            superficie_avp(&mut l, 14, &forma);
        }

        let mut direcciones = filas;
        direcciones.extend([(18, destino), (24, intrabc.unwrap_or(0)), (27, inicial), (56, vectores)]);
        if !c.sin_guardar_probabilidades {
            direcciones.push((30, propias));
        }
        if let Some(va) = entra {
            direcciones.push((33, va));
        }
        if plan.mapa_sale {
            direcciones.push((36, mapa));
        }
        if c.tipo != 0 {
            // La referencia 0 y sus vectores son los del propio cuadro.
            direcciones.extend([(1, destino), (39, vectores)]);
            for (i, r) in plan.refs.iter().enumerate() {
                direcciones.push((3 + 2 * i, r.map_or(destino, |r| r.va)));
                direcciones.push((41 + 2 * i, r.map_or(vectores, |r| r.vectores)));
            }
        }
        buferes(&mut l, chip, &direcciones);
        flujo_de(&mut l, chip, flujo.0, flujo.1 + 4096);
        estado_del_cuadro(&mut l, chip, &plan);
        estado_de_prediccion(&mut l, &plan);
        estados_de_segmento(&mut l, c);

        let t = &c.baldosas;
        for (n, trozo) in (0u32..).zip(&p.baldosas) {
            let (columna, fila) = ((n % t.columnas) as usize, (n / t.columnas) as usize);
            let medida = |v: &[u32], i: usize| (v.get(i).copied().unwrap_or(0), v.get(i + 1).copied().unwrap_or(0));
            let (x, x1) = medida(&t.columna, columna);
            let (y, y1) = medida(&t.fila, fila);
            filtros(&mut l, c);
            let ultima_columna = columna + 1 == t.columnas as usize;
            let ultima_fila = fila + 1 == t.filas as usize;
            let o = l.orden(TILE_CODING, largo_de_baldosa(chip));
            o[1] = n | trozo.en_grupo << 12 | trozo.grupo << 24;
            o[2] = x | y << 16;
            o[3] = x1.saturating_sub(x + 1) | y1.saturating_sub(y + 1) << 16;
            o[4] = u32::from(ultima_fila) << 25
                | u32::from(ultima_columna) << 26
                | u32::from(trozo.en_grupo == 0) << 27
                | u32::from(trozo.ultima_del_grupo) << 28
                | u32::from(ultima_fila && ultima_columna) << 29
                | u32::from(c.sin_adaptar) << 30
                | u32::from(c.sin_guardar_probabilidades || n != t.contexto) << 31;
            o[5] = 1 | (t.columnas - 1) << 12 | (t.filas - 1) << 22;
            let o = l.orden(BSD_OBJECT, 3);
            o[1] = trozo.largo;
            o[2] = trozo.desde;
        }
        // Vacía las cachés de la tubería y espera a que AVP acabe.
        let o = l.orden(CONTROL_STATE, 3);
        o[1] = mfx::sin_ahorro_de_reloj(mesa.chip);
        o[2] = 1 << 2;
        // En gen 12, AVP hecho y vaciado; desde DG2 esos bits son del HuC y basta
        // el intérprete de órdenes libre.
        l.orden(VD_PIPELINE_FLUSH, 2)[1] = 1 << 4 | if chip.graficos >= 1255 { 0 } else { 1 << 5 | 1 << 20 };
        mesa.ejecutar(mesa.motor, &l.palabras, "decodificar un cuadro AV1")?;

        actual.forma = Some(forma);
        actual.mi = mi;
        actual.segmentacion = c.segmentos;
        actual.hay_mapa = plan.mapa_sale || (c.segmentos && !c.actualiza_mapa && previo.is_some());
        let ordenes = plan.refs.map(|r| r.map_or(0, |r| r.orden));
        actual.info = c.como_referencia(ordenes, s.bits);
        Ok(())
    }

    /// Decodifica el cuadro pendiente y lo pone en sus huecos.
    fn terminar(
        &mut self,
        mesa: &mut Mesa<'_>,
        p: Pendiente,
        s: &Secuencia,
        flujo: (u64, usize),
        sale: Option<usize>,
    ) -> Result<usize, Fallo> {
        let n = self.libre(sale)?;
        let mut actual = core::mem::take(&mut self.cuadros[n]);
        let hecho = self.emitir(mesa, &p, s, &mut actual, flujo);
        self.cuadros[n] = actual;
        hecho?;
        for (i, sitio) in self.sitios.iter_mut().enumerate() {
            if p.c.refrescar & (1 << i) != 0 {
                *sitio = Some(n);
            }
        }
        Ok(n)
    }
}

impl Lector for Av1 {
    fn cuadro(&mut self, mesa: &mut Mesa<'_>, d: &Decodificar<'_>, flujo: u64, _l: &mut Lote) -> Result<Salida, Fallo> {
        let datos = d.datos;
        let mut pendiente: Option<Pendiente> = None;
        // El que se ve y, por si ninguno, el último decodificado.
        let (mut visto, mut ultimo) = (None, None);
        let mut i = 0;
        while i < datos.len() {
            let (tipo, capa, desde, largo) = obu(datos, i)?;
            let hasta = desde + largo;
            i = hasta;
            let contenido = datos.get(desde..hasta).unwrap_or_default();
            match tipo {
                // Secuencia.
                1 => self.secuencia = Some(cabecera::secuencia(contenido)?),
                // Cabecera de cuadro, o cuadro entero.
                3 | 6 => {
                    // Las repetidas de un cuadro a medias no dicen nada nuevo.
                    if pendiente.is_some() {
                        continue;
                    }
                    let s = self.secuencia.as_ref().ok_or_else(|| mal("un cuadro sin cabecera de secuencia"))?;
                    let mut huecos: [Option<&Referencia>; 8] = [None; 8];
                    for (h, sitio) in huecos.iter_mut().zip(self.sitios) {
                        *h = sitio.and_then(|n| self.cuadros.get(n)).map(|g| &g.info);
                    }
                    let mut b = Bits::nuevo(contenido);
                    match cabecera::cuadro(&mut b, s, &huecos, capa)? {
                        Cuadro::Repetido(sitio) => {
                            let n = self.sitios.get(sitio).copied().flatten().ok_or_else(|| mal("repite un cuadro que no está"))?;
                            // Repetir un cuadro clave lo pone en todos los huecos.
                            if self.cuadros.get(n).is_some_and(|g| g.info.tipo == 0) {
                                self.sitios = [Some(n); 8];
                            }
                            visto = Some(n);
                        }
                        Cuadro::Nuevo(c) => {
                            let mut p = Pendiente { c, baldosas: Vec::new(), grupos: 0 };
                            if tipo == 6 {
                                grupo(&mut p, datos, desde + b.byte_siguiente(), hasta)?;
                            }
                            pendiente = Some(p);
                        }
                    }
                }
                // Grupo de baldosas.
                4 => {
                    let p = pendiente.as_mut().ok_or_else(|| mal("baldosas sin cabecera de cuadro"))?;
                    grupo(p, datos, desde, hasta)?;
                }
                8 => return Err(Fallo::no_soportado("AV1 de baldosas a gran escala")),
                _ => {}
            }
            let completo = pendiente.as_ref().is_some_and(|p| p.baldosas.len() as u32 == p.c.baldosas.columnas * p.c.baldosas.filas);
            if completo && let Some(p) = pendiente.take() {
                let visible = p.c.visible;
                let s = self.secuencia.clone().ok_or_else(|| mal("un cuadro sin cabecera de secuencia"))?;
                let n = self.terminar(mesa, p, &s, (flujo, datos.len()), visto)?;
                ultimo = Some(n);
                if visible {
                    visto = Some(n);
                }
            }
        }
        if pendiente.is_some() {
            return Err(mal("al cuadro le faltan baldosas"));
        }
        let g = visto.or(ultimo).and_then(|n| self.cuadros.get(n)).ok_or_else(|| mal("el paquete no trae ningún cuadro"))?;
        let (superficie, forma) = g.superficie.as_ref().zip(g.forma).ok_or_else(|| mal("el cuadro pedido no se decodificó"))?;
        Ok(Salida { va: superficie.ggtt, forma, ancho: g.info.ancho, alto: g.info.alto })
    }

    fn soltar(&mut self, mesa: &mut Mesa<'_>) {
        let mut sueltos = Vec::new();
        for g in core::mem::take(&mut self.cuadros) {
            sueltos.extend([g.superficie, g.probabilidades, g.vectores, g.mapa]);
        }
        let r = core::mem::take(&mut self.relleno);
        sueltos.extend([r.destino, r.flujo, r.vectores, r.probabilidades, self.intrabc.take()]);
        sueltos.extend(self.omision.iter_mut().chain(&mut self.filas).map(Option::take));
        for b in sueltos.into_iter().flatten() {
            mesa.soltar(b);
        }
        self.sitios = [None; 8];
    }
}
