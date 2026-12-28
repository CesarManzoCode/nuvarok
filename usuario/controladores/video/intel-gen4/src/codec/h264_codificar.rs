//! La codificación H.264 con la unidad PAK, de Sandy Bridge a Broadwell y
//! Cherryview.
//!
//! Cada cuadro es intra (IDR) con predicción Intra16x16 en modo DC y CAVLC:
//! la unidad predice, transforma, cuantiza y escribe el flujo; el módulo arma
//! las cabeceras y un objeto por macrobloque. Los cuadros predichos piden la
//! búsqueda de movimiento, que son programas de las unidades de ejecución que
//! este módulo no tiene.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use controlador::familias::video::tipos::Formato;
use controlador::familias::video::{Codificado, Codificar};
use controlador::{Causa, Fallo};

use super::{Interno, MFX_WAIT, Marco, Ordenes, PIPE_BUF_ADDR, QM_STATE, SALIDA_FILTRADA, SURFACE_STATE, Sesion, direccion};
use super::{BSP_BUF_BASE_ADDR, Estado as De, IND_OBJ_BASE_ADDR, NORMA_H264, PIPE_MODE_SELECT};
use crate::memoria::Bufers;
use crate::mmio::Mmio;
use crate::motor::{Motores, PLAZO_US};

const IMG_STATE: u32 = 0x7100_0000;
const AVC_QM_STATE: u32 = 0x7101_0000;
const DIRECTMODE_STATE: u32 = 0x7102_0000;
const SLICE_STATE: u32 = 0x7103_0000;
const FQM_STATE: u32 = 0x7008_0000;
const INSERT_OBJECT: u32 = 0x7048_0000;
// Sandy Bridge tiene las suyas propias de AVC.
const AVC_FQM_STATE: u32 = 0x7142_0000;
const AVC_INSERT_OBJECT: u32 = 0x7148_0000;
const PAK_OBJECT: u32 = 0x7149_0000;

/// Intra16x16, predicción DC, con toda la crominancia y la luminancia
/// codificadas (`mb_type` 1 + 2 + 4·2 + 12).
const TIPO_DE_MACROBLOQUE: u32 = 23;

/// Los resultados sin recoger que se guardan.
const PENDIENTES: usize = 8;

#[derive(Default)]
pub struct Estado {
    cuantizador: u32,
    /// `idr_pic_id` cambia entre dos IDR seguidos.
    par: bool,
    /// La imagen de origen en mosaico, el flujo y lo que la unidad anota de
    /// cada macrobloque.
    pub(super) origen: Option<Interno>,
    pub(super) flujo: Option<Interno>,
    pub(super) anotado: Option<Interno>,
    hechos: BTreeMap<u64, Codificado>,
}

impl Estado {
    pub fn nuevo(cuantizador: u8) -> Estado {
        Estado { cuantizador: u32::from(cuantizador).min(51), ..Estado::default() }
    }

    pub fn tomar(&mut self, trabajo: u64) -> Option<Codificado> {
        self.hechos.remove(&trabajo)
    }
}

/// Escribe bits, del más alto al más bajo.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    /// Los ocupados del último byte (0: está entero).
    usados: u32,
}

impl Bits {
    fn poner(&mut self, n: u32, valor: u32) {
        for i in (0..n).rev() {
            if self.usados == 0 {
                self.bytes.push(0);
            }
            if let Some(b) = self.bytes.last_mut() {
                *b |= ((valor >> i & 1) as u8) << (7 - self.usados);
            }
            self.usados = (self.usados + 1) % 8;
        }
    }

    /// Exp-Golomb sin signo.
    fn ue(&mut self, v: u32) {
        let x = v.saturating_add(1);
        let largo = 32 - x.leading_zeros();
        self.poner(largo - 1, 0);
        self.poner(largo, x);
    }

    fn se(&mut self, v: i32) {
        self.ue(if v > 0 { 2 * v.unsigned_abs() - 1 } else { 2 * v.unsigned_abs() });
    }

    /// Un NAL nuevo: su código de inicio y su cabecera.
    fn nal(cabecera: u8) -> Bits {
        Bits { bytes: alloc::vec![0, 0, 0, 1, cabecera], usados: 0 }
    }

    fn cerrar(&mut self) {
        self.poner(1, 1);
        while self.usados != 0 {
            self.poner(1, 0);
        }
    }

    fn total(&self) -> usize {
        self.bytes.len() * 8 - if self.usados == 0 { 0 } else { (8 - self.usados) as usize }
    }
}

fn nivel(macrobloques: u32) -> u32 {
    match macrobloques {
        0..=1620 => 30,
        1621..=3600 => 31,
        3601..=8192 => 40,
        _ => 50,
    }
}

fn parametros(marco: &Marco, ancho: u32, alto: u32) -> (Bits, Bits) {
    let mut s = Bits::nal(0x67);
    s.poner(8, 66); // baseline
    s.poner(8, 0xc0); // constrained_set0 y set1
    s.poner(8, nivel(marco.ancho * marco.alto));
    s.ue(0); // seq_parameter_set_id
    s.ue(0); // log2_max_frame_num_minus4
    s.ue(2); // pic_order_cnt_type: el de salida es el de llegada
    s.ue(1); // max_num_ref_frames
    s.poner(1, 0);
    s.ue(marco.ancho - 1);
    s.ue(marco.alto - 1);
    s.poner(1, 1); // frame_mbs_only_flag
    s.poner(1, 1); // direct_8x8_inference_flag
    let (derecha, abajo) = ((marco.ancho * 16 - ancho) / 2, (marco.alto * 16 - alto) / 2);
    if derecha != 0 || abajo != 0 {
        s.poner(1, 1);
        for v in [0, derecha, 0, abajo] {
            s.ue(v);
        }
    } else {
        s.poner(1, 0);
    }
    s.poner(1, 0); // sin VUI
    s.cerrar();

    let mut p = Bits::nal(0x68);
    p.ue(0); // pic_parameter_set_id
    p.ue(0); // seq_parameter_set_id
    p.poner(1, 0); // CAVLC
    p.poner(1, 0); // bottom_field_pic_order_in_frame_present_flag
    p.ue(0); // un grupo de rebanadas
    p.ue(0); // num_ref_idx_l0
    p.ue(0); // num_ref_idx_l1
    p.poner(3, 0); // sin predicción ponderada
    p.se(0); // pic_init_qp_minus26
    p.se(0); // pic_init_qs_minus26
    p.se(0); // chroma_qp_index_offset
    p.poner(1, 1); // deblocking_filter_control_present_flag
    p.poner(2, 0);
    p.cerrar();
    (s, p)
}

fn cabecera_de_rebanada(cuantizador: u32, par: bool) -> Bits {
    let mut b = Bits::nal(0x65);
    b.ue(0); // first_mb_in_slice
    b.ue(7); // todas I
    b.ue(0); // pic_parameter_set_id
    b.poner(4, 0); // frame_num
    b.ue(u32::from(par)); // idr_pic_id
    b.poner(2, 0); // dec_ref_pic_marking de un IDR
    b.se(cuantizador as i32 - 26);
    b.ue(0); // con filtro de bloques
    b.se(0);
    b.se(0);
    b
}

/// Mete bytes en el flujo. La unidad pone la prevención de emulación después
/// del código de inicio y la cabecera del NAL.
fn insertar(c: &mut Vec<u32>, ordenes: Ordenes, bits: &Bits, ultima: bool) {
    let palabras = bits.bytes.len().div_ceil(4);
    let en_la_ultima = match bits.total() % 32 {
        0 => 32,
        n => n as u32,
    };
    let orden = if ordenes == Ordenes::Sandy { AVC_INSERT_OBJECT } else { INSERT_OBJECT };
    c.push(orden | palabras as u32);
    c.push(en_la_ultima << 8 | 5 << 4 | 1 << 3 | u32::from(ultima) << 2);
    for grupo in bits.bytes.chunks(4) {
        c.push(grupo.iter().enumerate().fold(0, |p, (i, &b)| p | u32::from(b) << (8 * i)));
    }
}

struct Lugares {
    origen: u64,
    reconstruida: u64,
    anotado: u64,
    fila_intra: u64,
    fila_filtro: u64,
    fila_bsd: u64,
    vectores: u64,
    bytes_de_vectores: u64,
    flujo: u64,
    bytes_de_flujo: u64,
}

fn estados(c: &mut Vec<u32>, ordenes: Ordenes, marco: &Marco, l: &Lugares) {
    c.push(MFX_WAIT);
    // Codificar H.264 con la salida filtrada.
    let modo = NORMA_H264 | SALIDA_FILTRADA | 1 << 4;
    if ordenes == Ordenes::Sandy {
        c.extend_from_slice(&[PIPE_MODE_SELECT | 2, modo, 1 << 6, 0]);
    } else {
        // Formato largo, modo VLD.
        c.extend_from_slice(&[PIPE_MODE_SELECT | 3, modo | 1 << 17 | 1 << 15, 0, 0, 0]);
    }
    c.push(MFX_WAIT);

    c.extend_from_slice(&[SURFACE_STATE | 4, 0]);
    c.push(if ordenes == Ordenes::Sandy {
        (marco.alto * 16 - 1) << 19 | (marco.ancho * 16 - 1) << 6
    } else {
        (marco.alto * 16 - 1) << 18 | (marco.ancho * 16 - 1) << 4
    });
    c.push(4 << 28 | 1 << 27 | (marco.paso() - 1) << 3 | 1 << 1 | 1);
    c.push(marco.linea_croma());
    c.push(0);

    let fin_de_flujo = l.flujo + l.bytes_de_flujo;
    if matches!(ordenes, Ordenes::Sandy | Ordenes::Ivy) {
        let tope = if ordenes == Ordenes::Sandy { 0 } else { 0x8000_0000 };
        c.extend_from_slice(&[IND_OBJ_BASE_ADDR | 9, 0, 0, l.vectores as u32, tope, 0, 0, 0, 0]);
        c.extend_from_slice(&[l.flujo as u32, fin_de_flujo as u32]);
        c.push(PIPE_BUF_ADDR | 22);
        for d in [0, l.reconstruida, l.origen, l.anotado, l.fila_intra, l.fila_filtro] {
            c.push(d as u32);
        }
        c.extend_from_slice(&[0; 16]);
        c.push(l.anotado as u32);
        c.extend_from_slice(&[BSP_BUF_BASE_ADDR | 2, l.fila_bsd as u32, 0, 0]);
    } else {
        let desde = c.len();
        c.push(IND_OBJ_BASE_ADDR | 24);
        c.resize(desde + 6, 0);
        direccion(c, l.vectores);
        c.push(0);
        direccion(c, if ordenes == Ordenes::Haswell { 0x8000_0000 } else { l.vectores + l.bytes_de_vectores });
        c.resize(desde + 21, 0);
        direccion(c, l.flujo);
        c.push(0);
        direccion(c, fin_de_flujo);

        let desde = c.len();
        c.push(PIPE_BUF_ADDR | 59);
        for d in [0, l.reconstruida, l.origen, l.anotado, l.fila_intra, l.fila_filtro] {
            direccion(c, d);
            c.push(0);
        }
        c.resize(desde + 52, 0);
        direccion(c, l.anotado);
        c.resize(desde + 61, 0);

        c.push(BSP_BUF_BASE_ADDR | 8);
        direccion(c, l.fila_bsd);
        c.resize(c.len() + 7, 0);
    }
}

/// El estado de la imagen: todo cuadro, progresivo, 4:2:0 y CAVLC.
fn imagen(c: &mut Vec<u32>, ordenes: Ordenes, marco: &Marco) {
    let total = marco.ancho * marco.alto;
    if ordenes == Ordenes::Sandy {
        c.extend_from_slice(&[
            IMG_STATE | 11,
            total,
            marco.alto << 16 | marco.ancho,
            1 << 12,
            400 << 16 | 1 << 12 | 1 << 10 | 1 << 2,
            1 << 16 | 1 << 12 | 1 << 9 | 1 << 3 | 1 << 2 | 1 << 1 | 1,
            0x0600_0800,
            0,
            0x0102_0304,
            0xfefd_fcfb,
            0x8060_1004,
            0x0080_0001,
            0,
        ]);
    } else {
        c.extend_from_slice(&[
            IMG_STATE | 14,
            total - 1,
            (marco.alto - 1) << 16 | (marco.ancho - 1),
            0,
            1 << 12 | 1 << 10 | 1 << 2,
            0,
            0x0bb8_0ee8,
            0,
            0,
            0,
            0x8c00_0000,
            0x0001_0000,
            0,
            0x0201_0100,
            0,
            0,
        ]);
    }
}

/// Las matrices planas, para cuantizar y para sus inversas.
fn matrices(c: &mut Vec<u32>, ordenes: Ordenes) {
    if ordenes == Ordenes::Sandy {
        c.extend_from_slice(&[AVC_QM_STATE | 56, 0xff]);
        c.resize(c.len() + 56, 0x1010_1010);
        c.push(AVC_FQM_STATE | 111);
        c.resize(c.len() + 112, 0x1000_1000);
        return;
    }
    // 4×4 intra e inter (tres listas cada una) y 8×8 intra e inter.
    for (cual, palabras) in [(0, 12), (1, 12), (2, 16), (3, 16)] {
        c.extend_from_slice(&[QM_STATE | 16, cual]);
        let desde = c.len();
        c.resize(desde + palabras, 0x1010_1010);
        c.resize(desde + 16, 0);
    }
    for (cual, palabras) in [(0, 24), (1, 24), (2, 32), (3, 32)] {
        c.extend_from_slice(&[FQM_STATE | 32, cual]);
        let desde = c.len();
        c.resize(desde + palabras, 0x1000_1000);
        c.resize(desde + 32, 0);
    }
}

fn rebanada(c: &mut Vec<u32>, ordenes: Ordenes, marco: &Marco, cuantizador: u32, sps: &Bits, pps: &Bits, par: bool) {
    c.extend_from_slice(&[
        SLICE_STATE | 9,
        2, // I
        0,
        cuantizador << 16,
        0,
        marco.alto << 16,
        // Reiniciar el control, última, con cabecera, datos y cola.
        1 << 30 | 4 << 24 | 1 << 19 | 1 << 17 | 1 << 16 | 1 << 15 | 1 << 13,
        0,
        0,
        0,
        0,
    ]);
    insertar(c, ordenes, sps, false);
    insertar(c, ordenes, pps, false);
    insertar(c, ordenes, &cabecera_de_rebanada(cuantizador, par), true);

    let largo: u32 = if matches!(ordenes, Ordenes::Haswell | Ordenes::Broadwell) { 12 } else { 11 };
    for y in 0..marco.alto {
        for x in 0..marco.ancho {
            let ultimo = x + 1 == marco.ancho && y + 1 == marco.alto;
            // Qué vecinos hay para predecir: A y E (izquierda), B (arriba),
            // C (arriba a la derecha) y D (la esquina).
            let vecinos = if x > 0 { 0x60 } else { 0 }
                | if y > 0 { 0x10 } else { 0 }
                | if y > 0 && x + 1 < marco.ancho { 0x08 } else { 0 }
                | if x > 0 && y > 0 { 0x04 } else { 0 };
            c.extend_from_slice(&[
                PAK_OBJECT | (largo - 2),
                0,
                0,
                1 << 19 | 1 << 18 | 1 << 17 | 1 << 13 | TIPO_DE_MACROBLOQUE << 8,
                0xffff << 16 | y << 8 | x,
                0x000f_000f,
                u32::from(ultimo) << 26 | cuantizador,
                0x2222_2222,
                0x2222_2222,
                vecinos,
                0,
            ]);
            if largo == 12 {
                c.push(0);
            }
        }
    }
    // La cola: cinco bytes en cero.
    let cola = if ordenes == Ordenes::Sandy { AVC_INSERT_OBJECT } else { INSERT_OBJECT };
    c.extend_from_slice(&[cola | 2, 8 << 8 | 2 << 4 | 1 << 2 | 1 << 1, 0, 0]);
}

/// Codifica un cuadro y da el número de su trabajo; lo codificado se recoge
/// con [`Estado::tomar`].
pub fn codificar(
    s: &mut Sesion,
    regs: &Mmio,
    bufers: &mut Bufers,
    motores: &mut Motores,
    pedido: &Codificar,
) -> Result<u64, Fallo> {
    let (marco, ordenes, ancho, alto) = (s.marco, s.ordenes, s.ancho, s.alto);
    let z = pedido.zona;
    let (forma, origen_del_cliente, paso) = bufers.forma(pedido.origen)?;
    let bytes_del_cliente = bufers.dar(pedido.origen)?.bytes;
    let argumento = |e: &'static str| Fallo::nuevo(Causa::Argumento, e);
    if forma.formato != Formato::Nv12 {
        return Err(argumento("lo que se codifica tiene que ser una imagen NV12"));
    }
    if (z.ancho, z.alto) != (ancho, alto)
        || z.x % 4 != 0
        || z.y % 2 != 0
        || paso % 4 != 0
        || z.x.checked_add(z.ancho).is_none_or(|v| v > forma.ancho)
        || z.y.checked_add(z.alto).is_none_or(|v| v > forma.alto)
        || z.x + ancho.next_multiple_of(4) > paso
        || bytes_del_cliente < u64::from(paso) * u64::from(forma.alto + forma.alto.div_ceil(2))
    {
        return Err(argumento("la zona a codificar no coincide con el códec o se sale de la imagen"));
    }

    let mbs = u64::from(marco.ancho) * u64::from(marco.alto);
    let bytes_de_flujo = (mbs * 768 + 4096).next_multiple_of(4096);
    let reconstruida = s.imagen(regs, bufers, 0)?;
    let De::Codificar(e) = &mut s.estado else { return Err(Fallo::protocolo("la sesión no codifica")) };
    let (cuantizador, par) = (e.cuantizador, e.par);
    let origen = Interno::asegurar(&mut e.origen, regs, bufers, marco.bytes())?;
    let anotado = Interno::asegurar(&mut e.anotado, regs, bufers, (mbs * 64).next_multiple_of(4096))?;
    let nuevo = e.flujo.is_none();
    let flujo = Interno::asegurar(&mut e.flujo, regs, bufers, bytes_de_flujo)?;
    let cpu = bufers.dar_mut(flujo.id)?.cpu()?;
    if nuevo {
        // SEGURIDAD: el búfer propio mide al menos `bytes_de_flujo`.
        unsafe { core::ptr::write_bytes(cpu as *mut u8, 0, bytes_de_flujo as usize) };
    }
    let donde = s.vectores.get_mut(0).ok_or_else(|| Fallo::protocolo("un códec sin vectores"))?;
    let vectores = Interno::asegurar(donde, regs, bufers, mbs * 128)?;
    let ancho_en_filas = u64::from(marco.ancho);
    let largos = [ancho_en_filas * 64, ancho_en_filas * 256, ancho_en_filas * 128].map(|l| l.next_multiple_of(4096));
    let filas = Interno::asegurar(&mut s.filas, regs, bufers, largos.iter().sum())?;

    // La zona pedida, al origen en mosaico.
    let base = origen_del_cliente + u64::from(z.x);
    let copia = motores.a_mosaico(
        regs,
        bufers,
        (origen.direccion, marco.paso()),
        (base + u64::from(z.y) * u64::from(paso), base + u64::from(forma.alto + z.y / 2) * u64::from(paso), paso),
        (ancho.next_multiple_of(4), alto, marco.linea_croma()),
    )?;
    motores.esperar(regs, copia, PLAZO_US)?;

    let l = Lugares {
        origen: origen.direccion,
        reconstruida,
        anotado: anotado.direccion,
        fila_intra: filas.direccion,
        fila_filtro: filas.direccion + largos[0],
        fila_bsd: filas.direccion + largos[0] + largos[1],
        vectores: vectores.direccion,
        bytes_de_vectores: vectores.bytes,
        flujo: flujo.direccion,
        bytes_de_flujo,
    };
    let (sps, pps) = parametros(&marco, ancho, alto);
    let mut c = Vec::with_capacity(mbs as usize * 12 + 700);
    estados(&mut c, ordenes, &marco, &l);
    imagen(&mut c, ordenes, &marco);
    matrices(&mut c, ordenes);
    if matches!(ordenes, Ordenes::Sandy | Ordenes::Ivy) {
        c.push(DIRECTMODE_STATE | 67);
        c.extend_from_slice(&[l.vectores as u32; 34]);
        c.extend_from_slice(&[0; 34]);
    } else {
        c.push(DIRECTMODE_STATE | 69);
        for _ in 0..16 {
            direccion(&mut c, l.vectores);
        }
        c.push(0);
        direccion(&mut c, l.vectores);
        c.push(0);
        c.extend_from_slice(&[0; 34]);
    }
    rebanada(&mut c, ordenes, &marco, cuantizador, &sps, &pps, par);
    c.push(MFX_WAIT);

    let video = motores.indice_video()?;
    let numero = motores.enviar_propio(regs, bufers, video, &c)?;
    motores.esperar(regs, numero, PLAZO_US)?;

    // El flujo acaba donde hay cuatro ceros seguidos: dentro de él no puede
    // haberlos.
    let largo = bytes_de_flujo as usize;
    // SEGURIDAD: el búfer propio mide al menos `largo` y la unidad ya acabó.
    let byte = |i: usize| unsafe { core::ptr::read_volatile((cpu + i) as *const u8) };
    let (mut ceros, mut datos) = (0, Vec::new());
    for i in 0..largo {
        let b = byte(i);
        ceros = if b == 0 { ceros + 1 } else { 0 };
        datos.push(b);
        if ceros == 4 {
            break;
        }
    }
    let ocupado = datos.len();
    // SEGURIDAD: `ocupado` no pasa de `largo`; queda en cero para el siguiente.
    unsafe { core::ptr::write_bytes(cpu as *mut u8, 0, ocupado) };
    if ceros != 4 {
        // SEGURIDAD: el mismo búfer, entero.
        unsafe { core::ptr::write_bytes(cpu as *mut u8, 0, largo) };
        return Err(Fallo::protocolo("la unidad llenó el búfer del flujo codificado"));
    }
    while datos.last() == Some(&0) {
        datos.pop();
    }
    if datos.is_empty() {
        return Err(Fallo::protocolo("la unidad no escribió nada al codificar"));
    }
    let De::Codificar(e) = &mut s.estado else { return Err(Fallo::protocolo("la sesión no codifica")) };
    e.par = !par;
    while e.hechos.len() >= PENDIENTES {
        e.hechos.pop_first();
    }
    e.hechos.insert(numero, Codificado { datos, clave: true });
    Ok(numero)
}
