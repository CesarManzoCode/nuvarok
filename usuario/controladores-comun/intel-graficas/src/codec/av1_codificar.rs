//! Codificar AV1 de 8 y 10 bits con VDEnc y el PAK de AVP, de DG2 a Xe3: una
//! baldosa por cuadro, un cuadro clave a petición y los demás sobre el anterior,
//! que está en los ocho huecos. Sin CDEF, restauración ni superresolución. La
//! secuencia de órdenes y los valores son los de intel-media-driver (MIT); los
//! costes por cuantizador están en `tablas.rs`. Investigación: I-131.

mod cabeceras;
mod tablas;

use alloc::vec::Vec;

use controlador::fallo::{Con, Fallo};
use controlador::familias::video::codec::{Codificado, Tasa};

use self::cabeceras::{Cambios, Medidas};
use self::tablas::Fija;
use super::av1::tablas::{PROBABILIDADES, contexto_q, probabilidades};
use super::av1::{self, FILAS, Lados};
use super::lote::{Lote, direccion};
use super::mfx;
use super::superficie::{self, Forma, Lineal};
use super::tasa::Control;
use super::vdenc::{self, Dejado, Sitios, vdenc};
use super::vp9;
use super::{Escritor, Mesa};
use crate::chip::Chip;
use crate::memoria::Bufer;

const CMD1: u32 = vdenc(1, 0, 0x0a);
const CMD2: u32 = vdenc(1, 0, 9);
const TILE_SLICE_STATE: u32 = vdenc(1, 0, 0x0d);
const PAK_INSERT_OBJECT: u32 = av1::avp(0x22);

/// El contador de bytes de la baldosa con sus cabeceras, desde los registros
/// del VDBOX.
const BYTES_DEL_CUADRO: u32 = 0x2b48;

/// Los cuantizadores que se piden, en la escala de H.264.
const QP_MINIMO: u8 = 10;
const QP_MAXIMO: u8 = 51;

/// Lo más pequeño, y lo más grande que cabe en una baldosa.
pub(crate) const MINIMO: (u32, u32) = (128, 128);
pub(crate) const MAXIMO: (u32, u32) = (4096, 2304);

/// La primera gráfica con VDEnc para AV1.
pub(crate) const PRIMERA: u32 = 1255;

/// Los números de superficie de AVP.
const RECONSTRUIDO: u32 = 0;
const ORIGEN_REDUCIDO: u32 = 1;
const ORIGEN: u32 = 3;
/// El propio cuadro y, detrás, LAST a ALTREF.
const REFERENCIAS: u32 = 6;
const TRAS_CDEF: u32 = 15;

/// Los formatos de `AVP_SURFACE_STATE`.
const NV12: u32 = 4;
const P010: u32 = 13;
const P010_VARIANTE: u32 = 3;

/// Lo que un cuadro deja al siguiente además de lo de `Dejado`.
#[derive(Default)]
struct Resto {
    /// El cuadro tras el CDEF, que en DG2 es la referencia de VDEnc.
    tras_cdef: Option<Bufer>,
    /// Las probabilidades adaptadas.
    probabilidades: Option<Bufer>,
}

pub(crate) struct Codificador {
    registros: u32,
    medidas: Medidas,
    control: Control,
    origen: Option<Bufer>,
    dejados: [Dejado; 2],
    restos: [Resto; 2],
    /// Las probabilidades con las que empieza un cuadro clave.
    iniciales: Option<Bufer>,
    trabajo: Option<Bufer>,
    filas: Option<Bufer>,
    flujo: Option<Bufer>,
    estado: Option<Bufer>,
    /// Cuál de los dos juegos toca escribir.
    turno: usize,
    /// Los cuadros desde el último clave.
    orden: u32,
    hay_referencia: bool,
}

/// Uno de los dos juegos, con todo lo suyo.
#[derive(Clone, Copy, Default)]
struct Juego {
    sitios: Sitios,
    tras_cdef: u64,
    probabilidades: u64,
}

/// Lo que las órdenes necesitan saber de un cuadro.
struct Cuadro {
    version: u32,
    clave: bool,
    /// El índice de cuantizador.
    q: u32,
    /// Los cuadros desde el último clave.
    orden: u32,
    /// El número del juego que sirve de referencia.
    juego: u32,
    filtro: (u32, u32),
    visible: (u32, u32),
    forma: Forma,
    fuente: u64,
    actual: Juego,
    anterior: Juego,
    iniciales: u64,
    trabajo: Trabajo,
    filas: [u64; FILAS.len()],
    flujo: (u64, u64),
}

/// Los búferes que usan los motores mientras codifican.
struct Trabajo {
    /// La fila de predicción intra, que comparten AVP y VDEnc.
    fila_intra: u64,
    intra: u64,
    cuentas_vdenc: u64,
    fila_mosaico: u64,
    cuenta_bloques: u64,
    /// Lo que VDEnc le pasa al PAK.
    objetos: u64,
    tamanos: u64,
    cuentas_pak: u64,
    bloques: u64,
    fila_sse: u64,
    fila_sse_mosaico: u64,
}

impl Trabajo {
    fn repartir(mesa: &mut Mesa<'_>, sitio: &mut Option<Bufer>, f: &Forma) -> Result<Trabajo, Fallo> {
        let ancho = u64::from(f.ancho / 64);
        let bloques = ancho * u64::from(f.alto / 64);
        let sse = (ancho + 3) * 64 * 16 * 2 * 64;
        let [fila_intra, intra, cuentas_vdenc, fila_mosaico, cuenta_bloques, objetos, tamanos, cuentas_pak, por_bloque, fila_sse, fila_sse_mosaico] =
            vdenc::repartir(
                mesa,
                sitio,
                [
                    ancho * 2 * u64::from(f.bytes) * 64 * 64,
                    ancho * 64 * 4,
                    1216,
                    ancho * 2 * 64 * 2,
                    bloques * 4,
                    8 * bloques * (5 + 64 * 8),
                    64,
                    512 * 64,
                    // Ocho bytes por cada uno de los 64 bloques de 8×8.
                    bloques * 64 * 8,
                    sse,
                    sse,
                ],
            )?;
        Ok(Trabajo {
            fila_intra,
            intra,
            cuentas_vdenc,
            fila_mosaico,
            cuenta_bloques,
            objetos,
            tamanos,
            cuentas_pak,
            bloques: por_bloque,
            fila_sse,
            fila_sse_mosaico,
        })
    }
}

impl Codificador {
    pub fn nuevo(registros: u32, visible: (u32, u32), diez_bits: bool, tasa: Option<Tasa>) -> Codificador {
        let muestras = u64::from(visible.0) * u64::from(visible.1);
        Codificador {
            registros,
            medidas: Medidas { visible, diez_bits },
            control: Control::nuevo(tasa, muestras, (QP_MINIMO, QP_MAXIMO)),
            origen: None,
            dejados: Default::default(),
            restos: Default::default(),
            iniciales: None,
            trabajo: None,
            filas: None,
            flujo: None,
            estado: None,
            turno: 0,
            orden: 0,
            hay_referencia: false,
        }
    }

    /// Los búferes del juego `n`.
    fn juego(&mut self, mesa: &mut Mesa<'_>, n: usize, forma: &Forma) -> Result<Juego, Fallo> {
        let bloques = u64::from(forma.ancho / 64) * u64::from(forma.alto / 64);
        let tamano = en_macrobloques(self.medidas.visible);
        let sitios = self.dejados[n].asegurar(mesa, tamano, forma, bloques * 4 * 64)?;
        let r = &mut self.restos[n];
        Ok(Juego {
            sitios,
            tras_cdef: mesa.asegurar(&mut r.tras_cdef, forma.largo())?,
            probabilidades: mesa.asegurar(&mut r.probabilidades, PROBABILIDADES.next_multiple_of(4096) as u64)?,
        })
    }
}

/// Las copias reducidas se miden sobre el tamaño en bloques de 16.
fn en_macrobloques(visible: (u32, u32)) -> (u32, u32) {
    (visible.0.next_multiple_of(16), visible.1.next_multiple_of(16))
}

/// Los niveles del filtro de bloques de luma y croma de un índice.
fn filtro(q: u32) -> (u32, u32) {
    let de = |tabla: &[u8; 254]| tabla.get(q as usize).map_or(0, |&n| u32::from(n));
    match de(&tablas::FILTRO_LUMA) {
        0 => (0, 0),
        luma => (luma, de(&tablas::FILTRO_CROMA)),
    }
}

impl Escritor for Codificador {
    fn olvidar(&mut self) {
        self.hay_referencia = false;
    }

    fn soltar(&mut self, mesa: &mut Mesa<'_>) {
        for d in &mut self.dejados {
            d.soltar(mesa);
        }
        let mut sueltos = Vec::from([
            self.origen.take(),
            self.iniciales.take(),
            self.trabajo.take(),
            self.filas.take(),
            self.flujo.take(),
            self.estado.take(),
        ]);
        for r in &mut self.restos {
            sueltos.extend([r.tras_cdef.take(), r.probabilidades.take()]);
        }
        for b in sueltos.into_iter().flatten() {
            mesa.soltar(b);
        }
        self.hay_referencia = false;
    }

    fn cuadro(&mut self, mesa: &mut Mesa<'_>, vdbox: usize, vebox: usize, origen: &Lineal, clave: bool) -> Result<Codificado, Fallo> {
        let clave = clave || !self.hay_referencia;
        let visible = self.medidas.visible;
        let bytes = if self.medidas.diez_bits { 2 } else { 1 };
        let forma = Forma { ancho: visible.0.next_multiple_of(64), alto: visible.1.next_multiple_of(64), bytes };
        let turno = self.turno;

        let fuente = mesa.asegurar(&mut self.origen, forma.largo())?;
        let anterior = self.juego(mesa, 1 - turno, &forma)?;
        let actual = self.juego(mesa, turno, &forma)?;
        let trabajo = Trabajo::repartir(mesa, &mut self.trabajo, &forma)?;
        let lados = Lados {
            linea: 64,
            ancho: u64::from(forma.ancho / 64),
            alto: u64::from(forma.alto / 64),
            columnas: 64,
            baldosas: 64 * 64,
            juego: usize::from(self.medidas.diez_bits) * 2,
        };
        let filas = vdenc::repartir(mesa, &mut self.filas, FILAS.map(|f| lados.bytes(&f)))?;
        // Lo peor que puede ocupar un cuadro, y sus cabeceras.
        let muestras = u64::from(forma.ancho) * u64::from(forma.alto) * u64::from(bytes);
        let largo_flujo = (muestras * 25 / 16 + 4096).next_multiple_of(4096);
        let flujo = mesa.asegurar(&mut self.flujo, largo_flujo)?;
        let estado = mesa.asegurar(&mut self.estado, 4096)?;

        let q = vp9::indice_de(self.control.qp(clave));
        let iniciales = mesa.asegurar(&mut self.iniciales, PROBABILIDADES.next_multiple_of(4096) as u64)?;
        if clave && let Some(b) = &self.iniciales {
            b.memoria.escribir(0, &probabilidades(contexto_q(q))).con("escribir las probabilidades de AV1")?;
        }

        superficie::convertir(mesa, vebox, (fuente, forma), origen, false)?;

        let orden = if clave { 0 } else { self.orden };
        let chip = mesa.chip;
        let c = Cuadro {
            version: chip.graficos,
            clave,
            q,
            orden,
            juego: (1 - turno) as u32,
            filtro: filtro(q),
            visible,
            forma,
            fuente,
            actual,
            anterior,
            iniciales,
            trabajo,
            filas,
            flujo: (flujo, largo_flujo),
        };

        let delante = cabeceras::delante(&self.medidas, clave);
        let cabecera = cabeceras::cuadro(&Cambios { clave, orden, q, filtro: c.filtro });
        let mut l = Lote::default();
        mfx::despertar_pozos(&mut l, chip, mfx::POZO_HCP | mfx::POZO_MFX);
        preparar_vdenc(&mut l, &c);
        preparar_avp(&mut l, chip, &c);
        imagen(&mut l, &c);
        baldosa(&mut l, &c);
        for (e, ultima) in [(&delante, false), (&cabecera, true)] {
            let palabras = e.palabras();
            let o = l.orden(PAK_INSERT_OBJECT, 2 + palabras.len());
            o[1] = u32::from(ultima) << 2 | e.sobran() << 8;
            o[2..].copy_from_slice(&palabras);
        }
        vdenc::pesos_neutros_av1(&mut l);
        costes_1(&mut l, &c);
        recuadro(&mut l, &c);
        costes_2(&mut l, &c);
        vdenc::recorrer(&mut l, (0, 0), (forma.ancho / 64, forma.alto / 64), true);
        vdenc::vaciar(&mut l, vdenc::VDENC_VACIADO);
        vdenc::contar(&mut l, self.registros + BYTES_DEL_CUADRO, estado);
        vdenc::vaciar(&mut l, vdenc::INTERPRETE_LIBRE);
        l.orden(vdenc::MI_FLUSH_DW, 4);
        // Si el trabajo falla, la referencia queda como estaba.
        let mut datos = vdenc::recoger(mesa, vdbox, &l, &self.estado, &self.flujo, largo_flujo)?;
        if !cabeceras::poner_tamano(&mut datos, delante.largo()) {
            return Err(Fallo::protocolo("AVP dio un cuadro sin sus cabeceras"));
        }

        self.control.anotar(clave, datos.len());
        self.turno = 1 - turno;
        self.orden = orden.wrapping_add(1);
        self.hay_referencia = true;
        Ok(Codificado { datos, clave })
    }
}

/// El modo, las superficies y los búferes de VDEnc.
fn preparar_vdenc(l: &mut Lote, c: &Cuadro) {
    let dg2 = c.version < 1270;
    l.orden(vdenc::CONTROL_STATE, 2)[1] = 1 << 1;
    let o = l.orden(vdenc::PIPE_MODE_SELECT, vdenc::largo_de_modo(c.version));
    // AV1 en 4:2:0, y desde Xe3 un bit propio.
    o[1] = 0x0122_8003 | u32::from(c.forma.bytes == 2) << 13 | u32::from(c.version >= 3000) << 29;
    // Cuánto se lee por adelantado del origen y de las referencias.
    o[2] = match c.version {
        ..1270 if c.clave => 0x0026_0328,
        ..3000 => 0x0026_0329,
        _ => 0x002b_0309,
    };
    // Cada cuánto se mira el final del flujo.
    o[5] = 0x50 << 24 | u32::from(dg2) << 17;
    vdenc::superficie(l, vdenc::ORIGEN, c.visible, &c.forma);
    vdenc::superficie(l, vdenc::REFERENCIA, c.visible, &c.forma);
    vdenc::superficies_reducidas(l, en_macrobloques(c.visible));

    let t = &c.trabajo;
    let o = l.orden(vdenc::PIPE_BUF_ADDR_STATE, vdenc::largo_de_direcciones(c.version));
    if !c.clave {
        let a = &c.anterior;
        direccion(o, 1, a.sitios.octavo);
        direccion(o, 19, a.sitios.vectores);
        direccion(o, 22, if dg2 { a.tras_cdef } else { a.sitios.cuadro });
        direccion(o, 37, a.sitios.cuarto);
    } else if dg2 {
        // El remedio 22011549751: un cuadro I se busca en sí mismo.
        direccion(o, 1, c.actual.sitios.octavo);
        direccion(o, 37, c.actual.sitios.cuarto);
    }
    direccion(o, 10, c.fuente);
    direccion(o, 16, t.intra);
    direccion(o, 34, t.cuentas_vdenc);
    direccion(o, 46, t.objetos);
    direccion(o, 49, c.actual.sitios.octavo);
    direccion(o, 52, c.actual.sitios.cuarto);
    o[vdenc::HISTOGRAMA] = vdenc::SITIO_DEL_HISTOGRAMA;
    direccion(o, 62, t.fila_mosaico);
    direccion(o, 65, t.cuenta_bloques);
    direccion(o, 77, t.fila_intra);
}

/// `AVP_SURFACE_STATE` de un cuadro propio.
fn superficie_avp(l: &mut Lote, cual: u32, c: &Cuadro) {
    let de_origen = matches!(cual, ORIGEN | ORIGEN_REDUCIDO);
    let formato = match c.forma.bytes {
        1 => NV12,
        // DG2 solo da la variante a lo que sale tras el CDEF.
        _ if de_origen || c.version < 1270 && cual != TRAS_CDEF => P010,
        _ => P010_VARIANTE,
    };
    let filas = c.forma.filas();
    let o = l.orden(av1::SURFACE_STATE, 5);
    o[1] = cual << 28 | (c.forma.paso() - 1);
    o[2] = formato << 27 | filas;
    o[3] = filas << 16;
}

/// El modo, las superficies y los búferes de AVP.
fn preparar_avp(l: &mut Lote, chip: &Chip, c: &Cuadro) {
    // Cuatro líneas del origen por adelantado; desde Meteor Lake, también del
    // reducido.
    let adelanto = if c.version < 1270 { 0x30 } else { 0x630 };
    // Codificar, con VDEnc.
    av1::abrir_tuberia(l, chip, 1 << 10 | 1, adelanto);
    for cual in [ORIGEN_REDUCIDO, ORIGEN, RECONSTRUIDO, TRAS_CDEF] {
        superficie_avp(l, cual, c);
    }
    if !c.clave {
        for i in 0..8 {
            superficie_avp(l, REFERENCIAS + i, c);
        }
    }

    let t = &c.trabajo;
    let a = &c.actual;
    let mut direcciones: Vec<(usize, u64)> = FILAS.iter().zip(c.filas).map(|(f, va)| (f.0, va)).collect();
    // La 68 la comparte con VDEnc, la 173 es de decodificar y la 170 llega con
    // Meteor Lake.
    direcciones.retain(|&(palabra, _)| !(matches!(palabra, 68 | 173) || palabra == 170 && c.version < 1270));
    direcciones.extend([
        (68, t.fila_intra),
        (18, a.sitios.cuadro),
        (27, if c.clave { c.iniciales } else { c.anterior.probabilidades }),
        (30, a.probabilidades),
        (56, a.sitios.vectores),
        (188, c.fuente),
        (191, c.fuente),
        (194, t.tamanos),
        (197, t.cuentas_pak),
        (200, t.bloques),
        (203, t.fila_sse),
        (206, t.fila_sse_mosaico),
        (209, a.tras_cdef),
    ]);
    // La referencia 0 es el propio cuadro; las demás, el anterior.
    for i in 0..8 {
        let r = if i == 0 || c.clave { &a.sitios } else { &c.anterior.sitios };
        direcciones.extend([(1 + 2 * i, r.cuadro), (39 + 2 * i, r.vectores)]);
    }
    av1::buferes(l, chip, &direcciones);

    // El flujo que sale con su final, y los objetos de VDEnc.
    let o = l.orden(av1::IND_OBJ_BASE_ADDR_STATE, 9);
    direccion(o, 1, c.flujo.0);
    direccion(o, 4, c.flujo.0 + c.flujo.1);
    direccion(o, 6, t.objetos);
}

/// `AVP_PIC_STATE`, las referencias, el segmento y los filtros: lo mismo que
/// dicen las cabeceras.
fn imagen(l: &mut Lote, c: &Cuadro) {
    let diez = c.forma.bytes == 2;
    let lados = (c.visible.1 - 1) << 16 | (c.visible.0 - 1);
    let o = l.orden(av1::PIC_STATE, 76);
    o[1] = lados;
    // 4:2:0, los bits, el número de orden de 8 y las cabeceras ya escritas.
    o[2] = 1 << 23 | 7 << 10 | 1 << 9 | u32::from(diez) << 3 | 1;
    // Clave: intra, resistente a errores y sin referencia principal.
    o[3] = if c.clave { 7 << 28 | 1 << 22 | 1 << 19 } else { 1 << 16 };
    if c.version < 1270 {
        // Saca el cuadro tras el CDEF.
        o[3] |= 1 << 14;
    }
    o[4] = c.q << 16;
    o[6] = (c.orden & 0xff) << 16;
    // Las transformadas las elige cada bloque; en un clave ninguna referencia
    // queda atrás.
    o[7] = 2 << 1 | if c.clave { 0xfe << 24 } else { 0 };
    if !c.clave {
        o[30] = c.juego * 0x1111_1111;
    }
    o[31..39].fill(lados);
    o[39..47].fill(1 << 30 | 1 << 14);
    let previo = c.orden.saturating_sub(1) & 0xff;
    let actual = c.orden & 0xff;
    let ordenes = [actual, previo, previo, previo, previo, previo, previo, previo];
    for (p, v) in o[47..49].iter_mut().zip(ordenes.chunks(4)) {
        *p = v.iter().rev().fold(0, |p, &n| p << 8 | n);
    }
    if c.version >= 1270 {
        o[74] = lambda(c.q, diez);
    }

    // Lo que cada referencia tenía a su vez de referencia.
    let o = l.orden(av1::INTER_PRED_STATE, 15);
    let antes = c.orden.saturating_sub(2) & 0xff;
    for (i, p) in o[1..].iter_mut().enumerate() {
        *p = antes * if i % 2 == 0 { 0x0101_0101 } else { 0x0001_0101 };
    }

    // El segmento 0, sin matrices de cuantización.
    l.orden(av1::SEGMENT_STATE, 4)[2] = 0xfff << 20;

    let (luma, croma) = c.filtro;
    let o = l.orden(av1::INLOOP_FILTER_STATE, 15);
    o[1] = luma | luma << 6 | croma << 12 | croma << 18;
    o[9] = 8 << 16 | (c.visible.0 - 1);
}

/// El multiplicador de la tasa frente a la distorsión de un índice.
fn lambda(q: u32, diez_bits: bool) -> u32 {
    let paso = vp9::paso_de_continua(q, diez_bits);
    let v = 88 * paso * paso / 24;
    if diez_bits { (v + 8) >> 4 } else { v }
}

/// `AVP_TILE_CODING`: la única baldosa es la primera y la última de todo.
fn baldosa(l: &mut Lote, c: &Cuadro) {
    let o = l.orden(av1::TILE_CODING, 7);
    o[3] = (c.forma.alto / 64 - 1) << 16 | (c.forma.ancho / 64 - 1);
    o[4] = 1 << 29 | 1 << 28 | 1 << 27 | 1 << 26 | 1 << 25 | 1 << 23;
    o[5] = 1;
}

fn poner(o: &mut [u32], fijas: &[Fija]) {
    for &(i, v) in fijas {
        o[usize::from(i)] = v;
    }
}

/// `VDENC_CMD1`: los costes de los modos y las lambdas.
fn costes_1(l: &mut Lote, c: &Cuadro) {
    let tipo = usize::from(!c.clave);
    let (largo, propias, lambdas) = match c.version {
        ..2000 => (33, &tablas::CMD1_DG2, &tablas::LAMBDAS),
        ..3000 => (39, &tablas::CMD1_XE2, &tablas::LAMBDAS),
        _ => (49, &tablas::CMD1_PTL, &tablas::LAMBDAS_PTL),
    };
    let o = l.orden(CMD1, largo);
    poner(o, &tablas::CMD1);
    poner(o, propias[tipo]);
    o[22] = lambdas[tipo].get(c.q as usize).copied().unwrap_or(lambdas[tipo][253]);
}

/// El redondeo al cuantizar, de inter y de intra.
fn redondeo(c: &Cuadro) -> (u32, u32) {
    match c.version {
        ..2000 => (2, 6),
        ..3000 => {
            let i = ((c.q + 2) / 5).min(51) as usize;
            let [clave, inter, intra] = &tablas::REDONDEO_XE2;
            let (a, b) = if c.clave { (clave[i], clave[i]) } else { (inter[i], intra[i]) };
            (u32::from(a), u32::from(b))
        }
        _ if c.clave => (13, 13),
        _ => (5, 11),
    }
}

/// Los lados del cuadro en múltiplos de 8, menos uno.
fn lados_de_ocho(c: &Cuadro) -> u32 {
    (c.visible.1.next_multiple_of(8) - 1) << 16 | (c.visible.0.next_multiple_of(8) - 1)
}

/// `VDENC_CMD2`: el cuadro, sus referencias y cómo se busca.
fn costes_2(l: &mut Lote, c: &Cuadro) {
    let (largo, propias) = match c.version {
        ..1270 => (62, &tablas::CMD2_DG2),
        ..2000 => (62, &tablas::CMD2_MTL),
        ..3000 => (62, &tablas::CMD2_XE2),
        _ => (65, &tablas::CMD2_PTL),
    };
    let o = l.orden(CMD2, largo);
    poner(o, &tablas::CMD2);
    poner(o, propias[usize::from(!c.clave)]);
    o[1] = lados_de_ocho(c);
    if !c.clave {
        o[11] |= c.juego;
    }
    // El índice de cada uno de los ocho segmentos y el del cuadro.
    o[24] = c.q * 0x0101_0101;
    o[25] = c.q * 0x0101_0101;
    o[27] = 0xffff_0000 | c.q << 8 | c.q;
    let (a, b) = redondeo(c);
    o[32] |= b << 28 | b << 24 | a << 20 | a << 16;
    o[33] |= a << 28 | a << 24 | b << 20 | b << 16 | a << 12 | a << 8 | a << 4 | a;
    o[34] |= a << 20 | a << 16 | b << 12 | b << 8 | a << 4 | a;
}

/// `VDENC_HEVC_VP9_TILE_SLICE_STATE`: la baldosa, del tamaño del cuadro.
fn recuadro(l: &mut Lote, c: &Cuadro) {
    let o = l.orden(TILE_SLICE_STATE, 28);
    o[5] = lados_de_ocho(c);
    o[6..10].fill(1);
    if c.version < 1270 {
        o[14] = 0x3f40_0000;
        o[16] = 0x003f_3f3f;
    }
    o[17] = 1;
}
