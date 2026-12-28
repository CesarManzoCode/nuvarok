//! Codificar HEVC Main y Main 10 con VDEnc y el PAK de HCP, de gen 12 a Xe3: una
//! porción por cuadro, un cuadro I a petición y los demás sobre el anterior,
//! como B de bajo retardo con la misma referencia en las dos listas (VDEnc no
//! hace porciones P). La secuencia de órdenes y los valores son los de
//! intel-media-driver (MIT); los costes por cuantizador están en `tablas.rs`.
//! Investigación: I-131.
//!
//! El origen lineal pasa a mosaico por la VEBOX; el motor deja el cuadro
//! reconstruido y sus copias a un cuarto y a un octavo, que son la referencia
//! del siguiente.

mod cabeceras;
mod tablas;

use controlador::fallo::Fallo;
use controlador::familias::video::codec::{Codificado, Tasa};

use self::cabeceras::Medidas;
use self::tablas::Fija;
use super::hcp::{self, hcp};
use super::hevc;
use super::lote::{Lote, direccion};
use super::superficie::{self, Forma, Lineal};
use super::tasa::Control;
use super::vdenc::{self, Dejado, Sitios, vdenc};
use super::{Escritor, Mesa};
use crate::chip::Chip;
use crate::memoria::Bufer;

const CMD1: u32 = vdenc(1, 0, 0x0a);
const CMD2: u32 = vdenc(1, 0, 9);
const TILE_SLICE_STATE: u32 = vdenc(1, 0, 0x0d);

/// El contador de bytes del flujo del cuadro, desde los registros del VDBOX.
pub(super) const BYTES_DEL_CUADRO: u32 = 0x28a0;

/// Los cuantizadores que cubren las tablas de costes.
const QP_MINIMO: u32 = 10;
const QP_MAXIMO: u32 = 51;

/// Lo más pequeño y lo más grande que codifica: un mosaico entero y la VEBOX.
pub(crate) const MINIMO: (u32, u32) = (128, 128);
pub(crate) const MAXIMO: (u32, u32) = (4096, 2304);

/// Mosaicos a lo ancho que el controlador de Intel prevé en sus búferes.
const COLUMNAS: u64 = 20;

/// La primera gráfica que codifica HEVC sin programas del HuC: los costes de
/// gen 11 solo los sabe el suyo.
pub(crate) const PRIMERA: u32 = 1200;

pub(crate) struct Codificador {
    /// Dónde empiezan los registros del VDBOX.
    registros: u32,
    medidas: Medidas,
    control: Control,
    /// El de la cabecera de imagen, que solo va con los cuadros clave.
    qp_de_imagen: u32,
    origen: Option<Bufer>,
    dejados: [Dejado; 2],
    trabajo: Option<Bufer>,
    flujo: Option<Bufer>,
    estado: Option<Bufer>,
    /// Cuál de los dos juegos toca escribir.
    turno: usize,
    /// El orden de salida del cuadro que viene desde el último clave.
    orden: u32,
    hay_referencia: bool,
}

/// Lo que las órdenes necesitan saber de un cuadro.
struct Cuadro {
    version: u32,
    clave: bool,
    qp: u32,
    tamano: (u32, u32),
    forma: Forma,
    fuente: u64,
    actual: Sitios,
    anterior: Sitios,
    trabajo: Trabajo,
    flujo: (u64, u64),
}

/// Los búferes que usan los motores mientras codifican.
struct Trabajo {
    /// Las nueve filas y columnas de los filtros, los metadatos y SAO.
    filas: [u64; 9],
    fila_sao: u64,
    por_bloque: u64,
    porciones: u64,
    ildb: u64,
    cuentas_pak: u64,
    fila_sse: u64,
    intra: u64,
    cuentas_vdenc: u64,
    fila_mosaico: u64,
    cuenta_bloques: u64,
    /// Lo que VDEnc le pasa al PAK.
    objetos: u64,
}

impl Trabajo {
    fn repartir(mesa: &mut Mesa<'_>, sitio: &mut Option<Bufer>, f: &Forma) -> Result<Trabajo, Fallo> {
        let (a, b) = (u64::from(f.ancho), u64::from(f.alto));
        let bloques = (a / 64) * (b / 64);
        let [f0, f1, f2, f3, f4, f5, f6, f7, f8, fila_sao, por_bloque, porciones, ildb, cuentas_pak, fila_sse, intra, cuentas_vdenc, fila_mosaico, cuenta_bloques, objetos] =
            vdenc::repartir(
                mesa,
                sitio,
                [
                    a * 64,
                    a * 128,
                    b * 144,
                    a * 8,
                    a * 16,
                    b * 16,
                    a * 24,
                    a * 48,
                    b * 72,
                    (a / 16 + 3 * COLUMNAS).next_multiple_of(4) * 16,
                    a / 8 * (b / 8) * 16,
                    bloques * 64,
                    64,
                    9 * 64,
                    2 * 64 * 8 * 2 * (a + 3 * COLUMNAS),
                    a / 64 * 64 * 4,
                    1216,
                    a / 32 * 64 * 2,
                    bloques * 4,
                    8 * bloques * (5 + 64 * 8),
                ],
            )?;
        Ok(Trabajo {
            filas: [f0, f1, f2, f3, f4, f5, f6, f7, f8],
            fila_sao,
            por_bloque,
            porciones,
            ildb,
            cuentas_pak,
            fila_sse,
            intra,
            cuentas_vdenc,
            fila_mosaico,
            cuenta_bloques,
            objetos,
        })
    }
}

impl Codificador {
    pub fn nuevo(registros: u32, visible: (u32, u32), diez_bits: bool, tasa: Option<Tasa>) -> Codificador {
        let tamano = (visible.0.next_multiple_of(8), visible.1.next_multiple_of(8));
        let muestras = u64::from(tamano.0) * u64::from(tamano.1);
        Codificador {
            registros,
            medidas: Medidas { visible, tamano, diez_bits },
            control: Control::nuevo(tasa, muestras, (QP_MINIMO as u8, QP_MAXIMO as u8)),
            qp_de_imagen: 26,
            origen: None,
            dejados: Default::default(),
            trabajo: None,
            flujo: None,
            estado: None,
            turno: 0,
            orden: 0,
            hay_referencia: false,
        }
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
        let sueltos = [self.origen.take(), self.trabajo.take(), self.flujo.take(), self.estado.take()];
        for b in sueltos.into_iter().flatten() {
            mesa.soltar(b);
        }
        self.hay_referencia = false;
    }

    fn cuadro(&mut self, mesa: &mut Mesa<'_>, vdbox: usize, vebox: usize, origen: &Lineal, clave: bool) -> Result<Codificado, Fallo> {
        let clave = clave || !self.hay_referencia;
        let tamano = self.medidas.tamano;
        let bytes = if self.medidas.diez_bits { 2 } else { 1 };
        // Los motores escriben bloques de 64 enteros.
        let forma = Forma { ancho: tamano.0.next_multiple_of(64), alto: tamano.1.next_multiple_of(64), bytes };
        let turno = self.turno;

        let fuente = mesa.asegurar(&mut self.origen, forma.largo())?;
        let vectores = hevc::vectores(forma.ancho, forma.alto);
        let anterior = self.dejados[1 - turno].asegurar(mesa, tamano, &forma, vectores)?;
        let actual = self.dejados[turno].asegurar(mesa, tamano, &forma, vectores)?;
        let trabajo = Trabajo::repartir(mesa, &mut self.trabajo, &forma)?;
        // Lo peor que puede ocupar un cuadro, y sus cabeceras.
        let muestras = u64::from(forma.ancho) * u64::from(forma.alto) * u64::from(bytes);
        let largo_flujo = (muestras * 25 / 16 + 4096).next_multiple_of(4096);
        let flujo = mesa.asegurar(&mut self.flujo, largo_flujo)?;
        let estado = mesa.asegurar(&mut self.estado, 4096)?;

        superficie::convertir(mesa, vebox, (fuente, forma), origen, false)?;

        let qp = self.control.qp(clave).clamp(QP_MINIMO, QP_MAXIMO);
        let qp_de_imagen = if clave { qp } else { self.qp_de_imagen };
        let orden = if clave { 0 } else { self.orden };
        let chip = mesa.chip;
        let c = Cuadro { version: chip.graficos, clave, qp, tamano, forma, fuente, actual, anterior, trabajo, flujo: (flujo, largo_flujo) };

        let mut l = Lote::default();
        hcp::abrir_para_codificar(&mut l, chip, hcp::HEVC, true);
        preparar_hcp(&mut l, chip, &c);
        preparar_vdenc(&mut l, &c);
        costes_1(&mut l, &c);
        imagen(&mut l, &c);
        costes_2(&mut l, &c);
        redondeo(&mut l, &c);
        porcion(&mut l, &c);
        if clave {
            for e in [cabeceras::vps(&self.medidas), cabeceras::sps(&self.medidas), cabeceras::pps(qp)] {
                hcp::insertar(&mut l, &e, false, Some(4));
            }
        }
        let cabecera = cabeceras::porcion(clave, orden, qp as i32 - qp_de_imagen as i32);
        hcp::insertar(&mut l, &cabecera, true, Some(4));
        vdenc::pesos_neutros(&mut l, c.version);
        recorrer(&mut l, &c);
        vdenc::vaciar(&mut l, vdenc::HCP_VACIADO);
        hcp::cerrar(&mut l, chip);
        vdenc::contar(&mut l, self.registros + BYTES_DEL_CUADRO, estado);
        // Si el trabajo falla, la referencia queda como estaba.
        let datos = vdenc::recoger(mesa, vdbox, &l, &self.estado, &self.flujo, largo_flujo)?;

        self.control.anotar(clave, datos.len());
        self.qp_de_imagen = qp_de_imagen;
        self.turno = 1 - turno;
        self.orden = orden.wrapping_add(1);
        self.hay_referencia = true;
        Ok(Codificado { datos, clave })
    }
}

/// Las superficies, los búferes y las matrices de HCP.
fn preparar_hcp(l: &mut Lote, chip: &Chip, c: &Cuadro) {
    for cual in [hcp::ORIGEN, hcp::RECONSTRUIDO, hcp::REFERENCIA_HEVC] {
        hcp::superficie_de_codificar(l, cual, &c.forma);
    }
    let t = &c.trabajo;
    let o = hcp::buferes(l, chip);
    direccion(o, 1, c.actual.cuadro);
    for (i, &f) in t.filas.iter().enumerate() {
        direccion(o, 4 + 3 * i, f);
    }
    direccion(o, 31, c.actual.vectores);
    if !c.clave {
        // Todos los sitios apuntan a la única referencia.
        for i in 0..8 {
            direccion(o, 37 + 2 * i, c.anterior.cuadro);
            direccion(o, 66 + 2 * i, c.anterior.vectores);
        }
    }
    direccion(o, 54, c.fuente);
    direccion(o, 57, t.por_bloque);
    direccion(o, 60, t.porciones);
    direccion(o, 63, t.ildb);
    direccion(o, 95, t.fila_sao);
    direccion(o, 98, t.cuentas_pak);
    direccion(o, 101, t.fila_sse);
    hcp::salida(l, t.objetos, c.flujo.0, c.flujo.1);

    // `HCP_FQM_STATE`: el inverso de 16 en 16 bits, por tamaño de transformada.
    for tamano in 0..4u32 {
        for inter in 0..2 {
            let o = l.orden(hcp(0x05), 34);
            let llenas = if tamano == 0 { 8 } else { 32 };
            o[1] = inter | tamano << 1 | if tamano >= 2 { 0x1000 << 16 } else { 0 };
            o[2..2 + llenas].fill(0x1000_1000);
        }
    }
    hevc::matrices_planas(l);
}

/// Las superficies y los búferes de VDEnc.
fn preparar_vdenc(l: &mut Lote, c: &Cuadro) {
    let o = l.orden(vdenc::PIPE_MODE_SELECT, vdenc::largo_de_modo(c.version));
    // HEVC en 4:2:0, y desde gen 12 la TLB adelantada solo aquí.
    o[1] = 0x0122_8000 | u32::from(c.forma.bytes == 2) << 13 | u32::from(c.version < vdenc::DG2) << 7;
    // Cuánto se lee por adelantado del origen y de las referencias.
    o[2] = match c.version {
        ..vdenc::DG2 => 0x002b_030a,
        ..1270 if c.clave => 0x0026_0328,
        ..3000 => 0x0026_0329,
        _ => 0x002b_0309,
    };
    if c.version < vdenc::DG2 {
        o[3] = 0x0401_0303;
    } else {
        o[5] = 1 << 17;
    }
    vdenc::superficie(l, vdenc::ORIGEN, c.tamano, &c.forma);
    vdenc::superficie(l, vdenc::REFERENCIA, c.tamano, &c.forma);
    vdenc::superficies_reducidas(l, c.tamano);

    let t = &c.trabajo;
    let o = l.orden(vdenc::PIPE_BUF_ADDR_STATE, vdenc::largo_de_direcciones(c.version));
    if !c.clave {
        direccion(o, 1, c.anterior.octavo);
        direccion(o, 19, c.anterior.vectores);
        direccion(o, 22, c.anterior.cuadro);
        direccion(o, 37, c.anterior.cuarto);
    } else if (vdenc::DG2..1270).contains(&c.version) {
        // El remedio 22011549751: un cuadro I se trata como P sobre sí mismo.
        direccion(o, 1, c.actual.octavo);
        direccion(o, 37, c.actual.cuarto);
    }
    direccion(o, 10, c.fuente);
    direccion(o, 16, t.intra);
    direccion(o, 34, t.cuentas_vdenc);
    direccion(o, 46, t.objetos);
    direccion(o, 49, c.actual.octavo);
    direccion(o, 52, c.actual.cuarto);
    o[vdenc::HISTOGRAMA] = vdenc::SITIO_DEL_HISTOGRAMA;
    direccion(o, 62, t.fila_mosaico);
    direccion(o, 65, t.cuenta_bloques);
}

fn poner(o: &mut [u32], fijas: &[Fija]) {
    for &(i, v) in fijas {
        o[usize::from(i)] = v;
    }
}

impl Cuadro {
    /// Cuál de los dos juegos de cada tabla.
    fn tipo(&self) -> usize {
        usize::from(!self.clave)
    }

    /// Las tablas empiezan en el menor cuantizador.
    fn paso(&self) -> usize {
        (self.qp.clamp(QP_MINIMO, QP_MAXIMO) - QP_MINIMO) as usize
    }
}

/// `VDENC_CMD1`: los costes de los modos y las lambdas.
fn costes_1(l: &mut Lote, c: &Cuadro) {
    let tipo = c.tipo();
    if c.version < vdenc::DG2 {
        let o = l.orden(CMD1, 31);
        poner(o, tablas::CMD1_G12[tipo]);
        o[14] = u32::from(tablas::REALCE_G12[c.paso()]) << 16;
        return;
    }
    let (largo, propias) = match c.version {
        ..2000 => (33, &tablas::CMD1_DG2),
        ..3000 => (39, &tablas::CMD1_XE2),
        _ => (49, &tablas::CMD1_XE2),
    };
    let o = l.orden(CMD1, largo);
    poner(o, &tablas::CMD1);
    poner(o, propias[tipo]);
    o[22] = tablas::LAMBDAS[tipo][c.paso()];
}

/// `VDENC_CMD2`: el cuadro, sus referencias y cómo se busca.
fn costes_2(l: &mut Lote, c: &Cuadro) {
    let tipo = c.tipo();
    let (largo, propias) = match c.version {
        ..vdenc::DG2 => (51, &tablas::CMD2_G12),
        ..1270 => (62, &tablas::CMD2_DG2),
        ..2000 => (62, &tablas::CMD2_MTL),
        ..3000 => (62, &tablas::CMD2_XE2),
        _ => (65, &tablas::CMD2_PTL),
    };
    let o = l.orden(CMD2, largo);
    if c.version >= vdenc::DG2 {
        poner(o, &tablas::CMD2);
    } else {
        o[6] = if c.qp >= 22 { 0x1fb0_0000 } else { 0 };
        o[26] = tablas::LAMBDAS_G12[tipo][c.paso()];
    }
    poner(o, propias[tipo]);
    o[1] = (c.tamano.1 - 1) << 16 | (c.tamano.0 - 1);
    o[27] = c.qp << 8;
}

/// `HCP_PIC_STATE`: lo mismo que dicen el SPS y el PPS.
fn imagen(l: &mut Lote, c: &Cuadro) {
    let diez = c.forma.bytes == 2;
    let o = l.orden(hcp(0x10), 41);
    o[1] = (c.tamano.1 / 8 - 1) << 16 | (c.tamano.0 / 8 - 1);
    // Bloques de 8 a 64, transformadas de 4 a 32 y 4:2:0.
    o[2] = 1 << 29 | 3 << 6 | 3 << 2;
    // Particiones asimétricas, cuantizador por bloque y SAO.
    o[4] = 1 << 23 | 1 << 5 | 1 << 3;
    // Dos niveles de transformadas, y los bits de más de luma y croma.
    o[5] = 2 << 13 | 2 << 10 | if diez { 2 << 27 | 2 << 24 } else { 0 };
    // Tasa y distorsión, el cuantizador para las cuentas, sin vectores del
    // cuadro anterior y primera porción.
    o[19] = 0x8301_00c0 | c.qp << 8;
    if c.version < vdenc::DG2 {
        o[20] = 1 << 6;
    } else {
        o[37] = 0xffff;
    }
    if diez {
        o[35] = 2 << 24 | 2 << 20;
    }
}

/// `HEVC_VP9_RDOQ_STATE`: las lambdas de intra e inter, luma y croma.
fn redondeo(l: &mut Lote, c: &Cuadro) {
    let cuales = if c.clave { [0, 0, 1, 2] } else { [1, 2, 1, 2] };
    let desde = if c.forma.bytes == 2 { 0 } else { 12 };
    let o = l.orden(hcp(0x08), 154);
    if c.version < vdenc::DG2 {
        o[1] = 3 << 30;
    }
    for (grupo, cual) in o[2..130].chunks_exact_mut(32).zip(cuales) {
        let tabla: &[u16; 64] = &tablas::RDOQ[cual];
        let valor = |i: usize| tabla.get(desde + i).map_or(0, |&v| u32::from(v));
        for (i, p) in grupo.iter_mut().enumerate() {
            *p = valor(2 * i) | valor(2 * i + 1) << 16;
        }
    }
}

/// Las referencias y `HCP_SLICE_STATE` de la única porción.
fn porcion(l: &mut Lote, c: &Cuadro) {
    if !c.clave {
        for lista in 0..2 {
            // `HCP_REF_IDX_STATE`: el sitio 0, un cuadro atrás.
            let o = l.orden(hcp(0x12), 18);
            o[1] = lista;
            o[2] = 1 << 15 | 1;
        }
    }
    let o = l.orden(hcp(0x14), 13);
    // La última porción, B o I, y su cuantizador.
    o[3] = c.qp << 6 | 1 << 2 | if c.clave { 2 } else { 0 };
    // Bajo retardo, SAO y cinco candidatos de fusión.
    o[4] = 0x0200_5800;
    // El redondeo de inter y de intra.
    o[6] = 4 << 26 | 10 << 20;
    // Cabeceras y datos, con prevención.
    o[7] = 0x604;
}

/// Lo que recorre VDEnc: el cuadro entero.
fn recorrer(l: &mut Lote, c: &Cuadro) {
    let (ancho, alto) = (c.tamano.0.div_ceil(64), c.tamano.1.div_ceil(64));
    let lados = (c.tamano.1 - 1) << 16 | (c.tamano.0 - 1);
    let costes = tablas::MOSAICO.iter().find(|(hasta, _)| c.qp <= *hasta).or(tablas::MOSAICO.last());
    let costes = costes.map_or([0; 4], |&(_, v)| v);
    if c.version < vdenc::DG2 {
        // En gen 12 todo va en `VDENC_WALKER_STATE`.
        let o = l.orden(vdenc::WALKER_STATE, 27);
        o[2] = ancho << 16 | alto;
        o[5] = lados;
        o[12..16].copy_from_slice(&costes);
        o[15] |= 1 << 2;
        o[16] = 0xa63f_3f3f;
        return;
    }
    let o = l.orden(TILE_SLICE_STATE, 28);
    o[5] = lados;
    o[12..16].copy_from_slice(&costes);
    if c.version >= 2000 {
        o[12] |= 6 << 8;
    }
    o[16] = 0xa63f_3f3f;
    vdenc::recorrer(l, (0, 0), (ancho, alto), false);
}
