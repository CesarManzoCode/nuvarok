//! Codificar H.264 con VDEnc y el PAK de MFX, de gen 9 a Xe3: perfil
//! principal con CABAC, una porción por cuadro, un cuadro I a petición y los
//! demás P sobre el anterior, con cuantizador fijo o el que ponga el control de
//! tasa por programa. La secuencia de órdenes y los valores de gen 9 son los de
//! `gen9_vdenc.c` de intel-vaapi-driver (MIT); lo que cambia desde gen 11, de
//! intel-media-driver (MIT). Desde DG2 los costes van en `VDENC_CMD3` y la
//! imagen en `VDENC_AVC_IMG_STATE` (`moderno.rs`).
//!
//! El origen lineal pasa a mosaico Y por la VEBOX; el motor deja el cuadro
//! reconstruido y su copia a un cuarto, que son la referencia del siguiente.

mod cabeceras;
mod moderno;
mod tablas;

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::{Con, Fallo};
use controlador::familias::video::codec::{Codificado, Tasa};

use self::tablas::{
    COSTE_HME, COSTE_VECTORES, LAMBDA_I, LAMBDA_P, MODOS, SALTO_P, UMBRAL_0_P, UMBRAL_1_P, UMBRAL_2_P, UMBRAL_3_P,
};
use super::Mesa;
use super::lote::{Lote, direccion};
use super::mfx::{self, mfx};
use super::superficie::{self, Forma, Lineal};
use super::tasa::Control;
use super::vdenc::{self, vdenc};
use crate::memoria::Bufer;

/// El contador de bytes del flujo del cuadro, desde los registros del VDBOX.
const BYTES_DEL_CUADRO: u32 = 0x8a0;
const MI_STORE_REGISTER_MEM: u32 = 0x24 << 23 | 2;
const MI_FLUSH_DW: u32 = 0x26 << 23;
/// Vacía la caché de la tubería de video.
const INVALIDAR_VIDEO: u32 = 1 << 7;

/// Los tipos de cuadro como los nombra VDEnc.
const I: usize = 0;
const P: usize = 1;

/// Los límites de este codificador: los del nivel 5.1 y los de la VEBOX.
pub(crate) const ANCHO_MAXIMO: u32 = 4096;
pub(crate) const ALTO_MAXIMO: u32 = 2304;
pub(crate) const ANCHO_MINIMO: u32 = 64;
pub(crate) const ALTO_MINIMO: u32 = 32;

pub(crate) struct Codificador {
    /// La versión de los motores y dónde empiezan los registros del VDBOX.
    version: u32,
    registros: u32,
    ancho: u32,
    alto: u32,
    control: Control,
    /// El cuantizador de la última cabecera de imagen escrita.
    qp_de_imagen: u32,
    /// Los búferes de fila y las estadísticas, en un solo búfer.
    filas: Option<Bufer>,
    origen: Option<Bufer>,
    reconstruidos: [Option<Bufer>; 2],
    reducidos: [Option<Bufer>; 2],
    flujo: Option<Bufer>,
    estado: Option<Bufer>,
    /// Cuál de las dos reconstrucciones toca escribir.
    turno: usize,
    numero: u32,
    idr: u32,
    hay_referencia: bool,
}

/// Lo de un cuadro que comparten las órdenes.
struct Cuadro {
    version: u32,
    /// El tamaño del video, sin redondear a macrobloques.
    ancho: u32,
    tipo: usize,
    qp: u32,
    mbs: (u32, u32),
    origen: (u64, Forma),
    reconstruido: u64,
    reducido: (u64, Forma),
    /// La referencia y su copia a un cuarto; cero en un cuadro I.
    referencia: (u64, u64),
    nivel: u8,
    /// El número del cuadro desde el último clave.
    numero: u32,
}

impl Cuadro {
    /// DG2 y posteriores: otras órdenes de imagen y de costes.
    fn moderno(&self) -> bool {
        self.version >= vdenc::DG2
    }
}

/// El nivel más bajo en cuyo tamaño de cuadro cabe, con margen de ritmo.
fn nivel(macrobloques: u32) -> u8 {
    match macrobloques {
        ..=1620 => 30,
        ..=3600 => 32,
        ..=8704 => 42,
        _ => 51,
    }
}

/// El coste en el formato de 4+4 bits del motor: desplazamiento y mantisa.
fn coste(v: u16, maximo: u8) -> u32 {
    let v = u32::from(v);
    if v == 0 {
        return 0;
    }
    if v >= u32::from(maximo & 15) << (maximo >> 4) {
        return u32::from(maximo);
    }
    let d = v.ilog2().saturating_sub(3);
    let r = (d << 4) + ((v + if d == 0 { 0 } else { 1 << (d - 1) }) >> d);
    if r & 0xf == 0 { r | 8 } else { r }
}

/// Cuatro costes en una palabra.
fn cuatro(c: [u32; 4]) -> u32 {
    c[0] | c[1] << 8 | c[2] << 16 | c[3] << 24
}

/// La forma de la copia a un cuarto que acompaña a cada reconstrucción.
fn a_un_cuarto(mbs_ancho: u32, mbs_alto: u32) -> Forma {
    let ancho = (mbs_ancho * 4).div_ceil(16) * 16;
    let alto = ((((mbs_alto * 4).div_ceil(16) + 1) >> 1) * 16).next_multiple_of(32) << 1;
    Forma { ancho, alto, bytes: 1 }
}

impl Codificador {
    pub fn nuevo(version: u32, registros: u32, ancho: u32, alto: u32, tasa: Option<Tasa>) -> Codificador {
        // Por debajo de 10 y por encima de 51 los umbrales no alcanzan.
        let control = Control::nuevo(tasa, u64::from(ancho) * u64::from(alto), (10, 51));
        Codificador {
            version,
            registros,
            ancho,
            alto,
            control,
            qp_de_imagen: 26,
            filas: None,
            origen: None,
            reconstruidos: [None, None],
            reducidos: [None, None],
            flujo: None,
            estado: None,
            turno: 0,
            numero: 0,
            idr: 0,
            hay_referencia: false,
        }
    }

    /// Lo que se perdió al dormir: el siguiente cuadro vuelve a ser clave.
    pub fn olvidar(&mut self) {
        self.hay_referencia = false;
    }

    pub fn soltar(&mut self, mesa: &mut Mesa<'_>) {
        let [r0, r1] = core::mem::take(&mut self.reconstruidos);
        let [c0, c1] = core::mem::take(&mut self.reducidos);
        let sueltos = [self.filas.take(), self.origen.take(), r0, r1, c0, c1, self.flujo.take(), self.estado.take()];
        for b in sueltos.into_iter().flatten() {
            mesa.soltar(b);
        }
        self.hay_referencia = false;
    }

    /// Codifica `origen`, del tamaño del códec, en el VDBOX `vdbox` (el primero).
    pub fn cuadro(&mut self, mesa: &mut Mesa<'_>, vdbox: usize, vebox: usize, origen: &Lineal, clave: bool) -> Result<Codificado, Fallo> {
        let clave = clave || !self.hay_referencia;
        let tipo = if clave { I } else { P };
        let (mbw, mbh) = (self.ancho.div_ceil(16), self.alto.div_ceil(16));
        let forma = Forma { ancho: mbw * 16, alto: mbh * 16, bytes: 1 };
        let cuarto = a_un_cuarto(mbw, mbh);
        let turno = self.turno;

        let fuente = mesa.asegurar(&mut self.origen, forma.largo())?;
        let reconstruido = mesa.asegurar(&mut self.reconstruidos[turno], forma.largo())?;
        let reducido = mesa.asegurar(&mut self.reducidos[turno], cuarto.largo())?;
        let referencia = match (&self.reconstruidos[1 - turno], &self.reducidos[1 - turno]) {
            (Some(r), Some(c)) if !clave => (r.ggtt, c.ggtt),
            _ => (0, 0),
        };
        // Lo peor que puede ocupar un cuadro, y sus cabeceras.
        let largo_flujo = (u64::from(mbw * mbh) * 400 + 4096).next_multiple_of(4096);
        let flujo = mesa.asegurar(&mut self.flujo, largo_flujo)?;
        let filas = mesa.asegurar(&mut self.filas, filas_de(mbw).iter().sum())?;
        let estado = mesa.asegurar(&mut self.estado, 4096)?;

        superficie::convertir(mesa, vebox, (fuente, forma), origen, false)?;

        let qp = self.control.qp(clave);
        let numero = if clave { 0 } else { self.numero };
        let cuadro = Cuadro {
            version: self.version,
            ancho: self.ancho,
            tipo,
            qp,
            mbs: (mbw, mbh),
            origen: (fuente, forma),
            reconstruido,
            reducido: (reducido, cuarto),
            referencia,
            nivel: nivel(mbw * mbh),
            numero,
        };
        let idr = self.idr;

        let mut l = Lote::default();
        mfx::despertar_pozo(&mut l, mesa.chip, true);
        if self.version >= 1200 {
            // `VDENC_CONTROL_STATE`: pone en marcha la tubería de VDEnc.
            l.orden(vdenc::CONTROL_STATE, 2)[1] = 1 << 1;
        }
        preparar_mfx(&mut l, &cuadro, filas, flujo, largo_flujo);
        preparar_vdenc(&mut l, &cuadro, filas);
        estados_de_imagen(&mut l, &cuadro);
        matrices(&mut l);
        porcion(&mut l, &cuadro);
        if clave {
            insertar(&mut l, &cabeceras::secuencia(self.ancho, self.alto, cuadro.nivel), Insercion::Cabecera);
            insertar(&mut l, &cabeceras::imagen(cuadro.qp), Insercion::Cabecera);
        }
        let qp_de_imagen = if clave { qp } else { self.qp_de_imagen };
        // Un byte cero aparte y la cabecera de la porción sin el suyo.
        insertar(&mut l, &cabeceras::Escrito::de_bytes(&[0]), Insercion::Cero);
        insertar(&mut l, &cabeceras::porcion(clave, numero, idr, qp as i32 - qp_de_imagen as i32), Insercion::Porcion);
        terminar_porcion(&mut l, &cuadro);

        let o = l.orden(MI_FLUSH_DW, 4);
        o[0] |= INVALIDAR_VIDEO;
        l.palabra(MI_STORE_REGISTER_MEM);
        l.palabra(self.registros + BYTES_DEL_CUADRO);
        l.palabra(estado as u32);
        l.palabra((estado >> 32) as u32);

        if let Some(b) = &self.estado {
            b.memoria.escribir(0, &[0; 4]).con("limpiar el contador del cuadro")?;
        }
        // Si el trabajo falla, la referencia queda como estaba.
        mesa.ejecutar(vdbox, &l.palabras, "codificar un cuadro")?;

        let mut cuantos = [0u8; 4];
        if let Some(b) = &self.estado {
            b.memoria.leer(0, &mut cuantos).con("leer cuánto ocupa el cuadro")?;
        }
        let cuantos = u32::from_le_bytes(cuantos) as usize;
        if cuantos == 0 || cuantos as u64 > largo_flujo {
            return Err(Fallo::protocolo(format!("VDEnc dio un cuadro de {cuantos} bytes")));
        }
        let mut datos = Vec::new();
        datos.resize(cuantos, 0);
        if let Some(b) = &self.flujo {
            b.memoria.leer(0, &mut datos).con("leer el cuadro codificado")?;
        }

        self.control.anotar(clave, datos.len());
        self.qp_de_imagen = qp_de_imagen;
        self.turno = 1 - turno;
        self.hay_referencia = true;
        self.numero = (numero + 1) & 0xff;
        if clave {
            self.idr = (idr + 1) & 0xffff;
        }
        Ok(Codificado { datos, clave })
    }
}

/// Lo que ocupan, en páginas: intra, filtro, BSD/MPC, VDEnc, estadísticas del
/// PAK y de VDEnc.
fn filas_de(mbs_ancho: u32) -> [u64; 6] {
    let a = u64::from(mbs_ancho);
    [a * 64, a * 256, a * 128, a * 64, 256, 128].map(|n| n.next_multiple_of(4096))
}

/// Dónde queda cada una de `filas_de` en el búfer.
fn sitios(mbs_ancho: u32, base: u64) -> [u64; 6] {
    let mut va = base;
    filas_de(mbs_ancho).map(|n| {
        let este = va;
        va += n;
        este
    })
}

/// `MFX_SURFACE_STATE` o las de VDEnc en gen 9: un cuadro 4:2:0 en mosaico Y.
fn superficie_de(l: &mut Lote, orden: u32, palabra_1: u32, f: &Forma) {
    let o = l.orden(orden, 6);
    o[1] = palabra_1;
    o[2] = (f.alto - 1) << 18 | (f.ancho - 1) << 4;
    o[3] = 4 << 28 | 1 << 27 | (f.paso() - 1) << 3 | 1 << 1 | 1;
    o[4] = f.filas();
    o[5] = f.filas();
}

/// Las tres de VDEnc (`cual`: 1 el origen, 2 la referencia, 3 la reducida).
/// Desde gen 11 el formato va un bit más abajo y la reducida admite dos.
fn superficie_vdenc(l: &mut Lote, version: u32, cual: u32, f: &Forma) {
    if version < 1100 {
        return superficie_de(l, vdenc(1, 0, cual), 0, f);
    }
    let o = l.orden(vdenc(1, 0, cual), if cual == 3 { 10 } else { 6 });
    o[2] = (f.alto - 1) << 18 | (f.ancho - 1) << 4;
    // NV12 en mosaico Y; en el origen, el filtro de crominancia por omisión.
    let filtro = if cual == 1 { 7 << 20 } else { 0 };
    o[3] = 4 << 27 | filtro | (f.paso() - 1) << 3 | 1 << 1 | 1;
    o[4] = f.filas();
    o[5] = f.filas();
    if cual == 3 && version < vdenc::DG2 {
        // La segunda reducida, sin usar: solo su mosaico.
        o[7] = 1 << 1 | 1;
    }
}

fn preparar_mfx(l: &mut Lote, c: &Cuadro, filas: u64, flujo: u64, largo_flujo: u64) {
    let [intra, filtro, bsd, _, pak, _] = sitios(c.mbs.0, filas);
    l.palabra(mfx::MFX_WAIT);
    let o = l.orden(mfx(0, 0, 0), 5);
    // Formato largo, VDEnc, sale filtrado, con copia reducida y estadísticas,
    // codificando H.264. El bit 29 solo está en gen 9. Desde Meteor Lake la
    // copia reducida la escribe VDEnc.
    let reduce_mfx = u32::from(c.version < 1270) << 7;
    o[1] = u32::from(c.version < 1100) << 29 | 1 << 17 | 1 << 13 | 1 << 9 | reduce_mfx | 1 << 6 | 1 << 4 | mfx::AVC;
    l.palabra(mfx::MFX_WAIT);
    superficie_de(l, mfx(0, 0, 1), 0, &c.origen.1);
    superficie_de(l, mfx(0, 0, 1), 4, &c.origen.1);
    superficie_de(l, mfx(0, 0, 1), 5, &c.reducido.1);

    let o = l.orden(mfx(0, 0, 2), if c.version < 1100 { 65 } else { 68 });
    direccion(o, 4, c.reconstruido);
    direccion(o, 7, c.origen.0);
    direccion(o, 10, pak);
    direccion(o, 13, intra);
    direccion(o, 16, filtro);
    for i in 0..16 {
        direccion(o, 19 + 2 * i, c.referencia.0);
    }
    direccion(o, 52, pak);
    direccion(o, 62, c.reducido.0);

    let o = l.orden(mfx(0, 0, 3), 26);
    direccion(o, 21, flujo);
    direccion(o, 24, flujo + largo_flujo);

    let o = l.orden(mfx(0, 0, 4), 10);
    direccion(o, 1, bsd);
}

fn preparar_vdenc(l: &mut Lote, c: &Cuadro, filas: u64) {
    let [intra, _, _, fila, _, estadisticas] = sitios(c.mbs.0, filas);
    // `VDENC_PIPE_MODE_SELECT`: H.264 con estadísticas y la TLB adelantada.
    let modo = 1 << 7 | 1 << 5 | 2;
    if c.moderno() {
        moderno::modo(l, c.version);
    } else if c.version >= 1200 {
        let o = l.orden(vdenc(1, 0, 0), 6);
        o[1] = modo | 1 << 17 | 1 << 21 | 2 << 23;
        // Lo que se lee por adelantado de las referencias y del origen.
        o[2] = 1 << 1 | 1 << 3 | 3 << 8 | 11 << 16 | 2 << 20;
        o[3] = 1 | 1 << 1 | 3 << 8 | 7 << 24;
    } else {
        l.orden(vdenc(1, 0, 0), 2)[1] = modo | u32::from(c.version >= 1100) << 17;
    }
    superficie_vdenc(l, c.version, 1, &c.origen.1);
    superficie_vdenc(l, c.version, 2, &c.origen.1);
    superficie_vdenc(l, c.version, 3, &c.reducido.1);

    let o = l.orden(vdenc::PIPE_BUF_ADDR_STATE, vdenc::largo_de_direcciones(c.version));
    direccion(o, 1, c.referencia.1);
    direccion(o, 10, c.origen.0);
    direccion(o, 16, fila);
    direccion(o, 22, c.referencia.0);
    direccion(o, 34, estadisticas);
    if c.moderno() {
        // La copia a un cuarto que se escribe y la fila intra de MFX.
        direccion(o, 49, c.reducido.0);
        direccion(o, 77, intra);
        return;
    }

    // `VDENC_CONST_QPT_STATE`: las lambdas y los umbrales por tipo de cuadro.
    let o = l.orden(vdenc(1, 0, 6), 61);
    let lambdas = if c.tipo == I { &LAMBDA_I } else { &LAMBDA_P };
    poner_bytes(&mut o[1..12], lambdas);
    if c.tipo == P {
        poner_dobles(&mut o[12..26], &SALTO_P.map(|v| v.wrapping_mul(3)));
        poner_dobles(&mut o[26..40], &UMBRAL_0_P);
        poner_bytes(&mut o[40..47], &UMBRAL_1_P);
        poner_bytes(&mut o[47..54], &UMBRAL_2_P);
        poner_bytes(&mut o[54..61], &UMBRAL_3_P);
    }
}

fn poner_bytes(destino: &mut [u32], v: &[u8]) {
    for (p, b) in destino.iter_mut().zip(v.chunks_exact(4)) {
        *p = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    }
}

fn poner_dobles(destino: &mut [u32], v: &[u16]) {
    for (p, d) in destino.iter_mut().zip(v.chunks_exact(2)) {
        *p = u32::from(d[0]) | u32::from(d[1]) << 16;
    }
}

/// `MFX_AVC_IMG_STATE` y `VDENC_IMG_STATE`.
fn estados_de_imagen(l: &mut Lote, c: &Cuadro) {
    let (mbw, mbh) = c.mbs;
    let o = l.orden(mfx(1, 0, 0), 21);
    // vaapi pone uno menos hasta gen 12 e intel-media-driver, la cuenta entera.
    o[1] = if c.moderno() { (mbw * mbh).min(0xffff) } else { mbw * mbh - 1 };
    o[2] = (mbh - 1) << 16 | (mbw - 1);
    // Cuadros completos, 8×8 directo, CABAC, vectores sin empaquetar, 4:2:0.
    o[4] = 1 << 2 | 1 << 4 | 1 << 7 | 1 << 8 | 1 << 10 | 1 << 12;
    // Topes de macrobloque y de cuadro, I_PCM permitido, sin cuantización
    // adaptativa en la crominancia.
    o[5] = 1 << 0 | 1 << 1 | 1 << 2 | 1 << 3 | 1 << 7 | 1 << 27;
    o[6] = 2700 | 4095 << 16;
    o[10] = 1 << 14 | 1 << 15 | ((1 << 14) - 1) << 16 | 1 << 30 | 1 << 31;
    if c.moderno() {
        // DG2 pide además las cuentas del control de tasa.
        o[3] = u32::from(c.version < 1270) << 13;
        moderno::costes(l, c);
        moderno::imagen(l, c);
        return;
    }
    o[12] = 1 << 18;

    let q = c.qp as usize;
    let modo = |m: usize, maximo: u8| coste(MODOS[c.tipo][m][q], maximo);
    let inter = |m: usize, maximo: u8| if c.tipo == P { modo(m, maximo) } else { 0 };
    let o = l.orden(vdenc(1, 0, 5), 35);
    // Desde gen 11 el PAK recibe la orden extendida.
    o[1] = u32::from(c.version >= 1100) << 6;
    // Ajuste de la medida intra, particiones y comprobación de salto.
    o[4] = 1 << 17 | 2 << 22 | 0x70 << 24;
    // Precarga, sin partición 8×8 de la transformada.
    o[5] = (mbh - 1) | 1 << 16 | (c.tipo as u32) << 29;
    o[6] = mbh - 1;
    o[8] = 1 << 1;
    o[9] = cuatro([modo(0, 0x6f), modo(1, 0x8f), modo(2, 0x8f), modo(3, 0x8f)]);
    o[14] = c.qp;
    // Castigo a los modos intra que no son DC.
    o[20] = 36 | 12 << 8 | 4 << 16;
    o[22] = 0xff << 16 | 0xff << 24;
    let vertical = match c.nivel {
        ..=10 => 256,
        ..=20 => 512,
        ..=30 => 1024,
        _ => 2048,
    };
    o[27] = 0x2000 | vertical << 16;
    o[33] = 0x33 | 0x0a << 8 | 0x0f << 24;
    // En gen 9, que mande el QP de la imagen.
    o[34] = u32::from(c.version < 1100) << 14;
    o[3] = mbw << 16;
    if c.tipo == P {
        o[2] = 0x20 << 16;
        // Subpíxel a un cuarto y sin estimación gruesa en los mensajes.
        o[4] |= 3 << 12 | 1 << 18 | 2 << 20;
        // Una sola referencia.
        o[5] |= 1 << 17;
        o[8] |= 1 << 5 | 1 << 6 | 1 << 22;
        o[10] = cuatro([inter(4, 0x8f), inter(5, 0x6f), inter(6, 0x6f), inter(7, 0x6f)]);
        o[11] = cuatro([inter(8, 0x8f), inter(9, 0), inter(10, 0x6f), 0]);
        let fina = COSTE_VECTORES.map(|v| coste(v, 0x6f));
        o[12] = cuatro([fina[0], fina[1], fina[2], fina[3]]);
        o[13] = cuatro([fina[4], fina[5], fina[6], fina[7]]);
        let gruesa = |i: usize| coste(COSTE_HME[i][q], 0x6f);
        o[28] = cuatro([gruesa(0), gruesa(1), gruesa(2), gruesa(3)]);
        o[29] = cuatro([gruesa(4), gruesa(5), gruesa(6), gruesa(7)]);
        o[31] = 800 << 16;
        o[32] = 1600 | 2400 << 16;
        o[34] |= 0x640 << 16;
    }
}

/// Matrices planas: `MFX_QM_STATE` y `MFX_FQM_STATE` de las cuatro clases.
fn matrices(l: &mut Lote) {
    for (tipo, bytes) in [(0, 48), (1, 48), (2, 64), (3, 64)] {
        mfx::matriz(l, tipo, &[16; 64][..bytes]);
    }
    for (tipo, palabras) in [(0, 24), (1, 24), (2, 32), (3, 32)] {
        let o = l.orden(mfx(0, 0, 8), 34);
        o[1] = tipo;
        o[2..2 + palabras].fill(0x1000_1000);
    }
}

/// Las referencias y `MFX_AVC_SLICE_STATE` de la única porción.
fn porcion(l: &mut Lote, c: &Cuadro) {
    if c.tipo == P {
        // La lista 0: el cuadro 0, de cuadro completo; las demás, vacías.
        let o = l.orden(mfx(1, 0, 4), 10);
        o[2..].fill(0x8080_8080);
        o[2] = 0x8080_8000 | 1 << 5;
    }
    let (_, mbh) = c.mbs;
    let o = l.orden(mfx(1, 0, 3), 11);
    o[1] = if c.tipo == I { 2 } else { 0 };
    o[2] = u32::from(c.tipo == P) << 16;
    o[3] = c.qp << 16;
    o[5] = mbh << 16;
    if c.moderno() {
        // Última porción, con cabecera, datos y prevención; el redondeo de P.
        o[6] = 1 << 19 | 1 << 17 | 1 << 16 | 1 << 13;
        o[9] = moderno::REDONDEO_INTRA << 24 | 1 << 27 | if c.tipo == P { moderno::REDONDEO_P << 28 | 1 << 31 } else { 2 << 28 };
        moderno::porcion(l, c);
        return;
    }
    // Control de tasa suelto, última porción, con cabecera y datos.
    o[6] = 1 << 30 | 2 << 28 | 1 << 22 | 1 << 19 | 1 << 17 | 1 << 16 | 1 << 13 | 1 << 12;
    o[9] = 1 << 31 | 1 << 27 | 5 << 24;
}

/// Lo que se mete en el flujo con `MFX_INSERT_OBJECT`.
#[derive(Clone, Copy)]
enum Insercion {
    /// Una cabecera de secuencia o de imagen.
    Cabecera,
    /// El byte cero que antecede a la de la porción.
    Cero,
    /// La cabecera de la porción: la última, tras la que siguen los datos.
    Porcion,
}

/// Bytes que van tal cual al flujo; fuera del código de inicio y el tipo de la
/// NAL, el motor mete los bytes de prevención.
fn insertar(l: &mut Lote, que: &cabeceras::Escrito, como: Insercion) {
    let palabras = que.palabras();
    let sobran = match que.largo() % 32 {
        0 => 32,
        n => n as u32,
    };
    let modo = match como {
        // Sin prevención en los primeros 5 bytes.
        Insercion::Cabecera => 5 << 4 | 1 << 3,
        Insercion::Cero => 1 << 4,
        Insercion::Porcion => 1 << 14 | 5 << 4 | 1 << 3 | 1 << 2,
    };
    let o = l.orden(mfx(0, 2, 8), 2 + palabras.len());
    o[1] = modo | sobran << 8;
    o[2..].copy_from_slice(&palabras);
}

/// Los pesos, el recorrido de VDEnc y el vaciado de la tubería.
fn terminar_porcion(l: &mut Lote, c: &Cuadro) {
    if c.moderno() {
        vdenc::pesos_neutros(l);
        vdenc::recorrer(l, (0, 0), (0, c.mbs.1));
        vdenc::vaciar(l, vdenc::MFX_HECHO);
        return;
    }
    // Gen 11 lleva además los pesos de HEVC y VP9, a cero en H.264.
    let o = l.orden(vdenc(1, 0, 8), if (1100..1200).contains(&c.version) { 5 } else { 3 });
    o[1] = 1 << 16 | 1;
    o[2] = 1;
    // `VDENC_WALKER_STATE`: hasta la última fila de macrobloques.
    let largo = match c.version {
        ..1100 => 4,
        ..1200 => 10,
        _ => 27,
    };
    let o = l.orden(vdenc(1, 0, 7), largo);
    o[2] = c.mbs.1;
    if c.version >= 1100 {
        o[5] = c.ancho - 1;
    }
    if c.version >= 1200 {
        o[14] = 0x3f40_0000;
        o[16] = 0x003f_3f3f;
    }
    // `VD_PIPELINE_FLUSH`: MFX y VDEnc terminados.
    let o = l.orden(vdenc(15, 0, 0), 2);
    o[1] = 1 << 17 | 1 << 4 | 1 << 3 | 1 << 1;
}
