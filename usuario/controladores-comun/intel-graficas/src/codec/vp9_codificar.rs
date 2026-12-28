//! Codificar VP9 de 8 y 10 bits (perfiles 0 y 2) con VDEnc y el PAK de HCP, en
//! gen 12, DG1, DG2, Meteor, Arrow y Panther Lake: un mosaico por cuadro, un
//! cuadro clave a petición y los demás sobre el anterior. La secuencia de
//! órdenes y los valores son los de intel-media-driver (MIT); los costes están
//! en `tablas.rs`. Investigación: I-131.
//!
//! El origen lineal pasa a mosaico por la VEBOX; el motor deja el cuadro
//! reconstruido y sus copias a un cuarto y a un octavo, que son la referencia
//! del siguiente. Las probabilidades son siempre las de partida: ajustarlas a
//! lo codificado lo hace el programa del HuC.

mod cabeceras;
mod tablas;

use alloc::vec;

use controlador::fallo::{Con, Fallo};
use controlador::familias::video::codec::{Codificado, Tasa};

use self::cabeceras::{Bits, Cambios, Medidas};
use self::tablas::Fija;
use super::hcp::{self, hcp};
use super::lote::{Lote, direccion};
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
const TILE_CODING: u32 = hcp(0x15);

/// El contador de bytes del cuadro VP9, desde los registros del VDBOX.
const BYTES_DEL_CUADRO: u32 = 0x28e0;

/// Los cuantizadores de H.264 que admite el control de tasa.
const QP_MINIMO: u8 = 10;
const QP_MAXIMO: u8 = 51;

/// Lo más pequeño y lo más grande que codifica: un mosaico entero y la VEBOX.
pub(crate) const MINIMO: (u32, u32) = (128, 128);
pub(crate) const MAXIMO: (u32, u32) = (4096, 2304);

/// Las gráficas que codifican VP9 por hardware fijo sin el HuC: en gen 11 los
/// costes solo los sabe su programa, y Xe2 no lo ofrece.
pub(crate) fn puede(version: u32) -> bool {
    (1200..2000).contains(&version) || version >= 3000
}

pub(crate) struct Codificador {
    /// Dónde empiezan los registros del VDBOX.
    registros: u32,
    medidas: Medidas,
    control: Control,
    origen: Option<Bufer>,
    dejados: [Dejado; 2],
    trabajo: Option<Bufer>,
    /// Las probabilidades de partida y la cabecera comprimida.
    entrada: Option<Bufer>,
    /// Los mapas de segmentos y los ajustes de probabilidad, sin nada.
    ceros: Option<Bufer>,
    flujo: Option<Bufer>,
    estado: Option<Bufer>,
    /// Cuál de los dos juegos toca escribir.
    turno: usize,
    hay_referencia: bool,
    /// El último cuadro fue clave.
    tras_clave: bool,
}

/// Lo que las órdenes necesitan saber de un cuadro.
struct Cuadro {
    version: u32,
    clave: bool,
    tras_clave: bool,
    /// El índice de cuantizador.
    q: u32,
    filtro: u32,
    visible: (u32, u32),
    /// Lo que se codifica: bloques de 8 enteros.
    tamano: (u32, u32),
    forma: Forma,
    fuente: u64,
    actual: Sitios,
    anterior: Sitios,
    trabajo: Trabajo,
    probabilidades: u64,
    comprimida: u64,
    ceros: Ceros,
    flujo: (u64, u64),
}

/// Los búferes que nadie llena.
#[derive(Clone, Copy)]
struct Ceros {
    segmentos: u64,
    mapa: u64,
    ajustes: u64,
}

/// `ajustes` de probabilidad que lee el PAK.
const AJUSTES: u64 = 29 * 64;

/// Los búferes que usan los motores mientras codifican.
struct Trabajo {
    /// Las filas y columnas del filtro de bloques y de los metadatos.
    filas: [u64; 6],
    hvd: [u64; 2],
    por_bloque: u64,
    cuentas_pak: u64,
    fila_sse: u64,
    contador: u64,
    tamanos: u64,
    bloques: u64,
    intra: u64,
    cuentas_vdenc: u64,
    fila_mosaico: u64,
    cuenta_bloques: u64,
    /// Lo que VDEnc le pasa al PAK.
    objetos: u64,
}

impl Trabajo {
    fn repartir(mesa: &mut Mesa<'_>, sitio: &mut Option<Bufer>, f: &Forma) -> Result<Trabajo, Fallo> {
        let (a, b) = (u64::from(f.ancho / 64), u64::from(f.alto / 64));
        let (sb, doble) = (a * b, u64::from(f.bytes));
        let [f0, f1, f2, f3, f4, f5, h0, h1, por_bloque, cuentas_pak, fila_sse, contador, tamanos, bloques, intra, cuentas_vdenc, fila_mosaico, cuenta_bloques, objetos] =
            vdenc::repartir(
                mesa,
                sitio,
                [
                    a * 18 * doble * 64,
                    a * 18 * doble * 64,
                    b * 17 * doble * 64,
                    a * 5 * 64,
                    a * 5 * 64,
                    b * 5 * 64,
                    a * 64,
                    a * 64,
                    sb * 64 * 64,
                    64 * 4,
                    // Tantas veces como mosaicos caben, que hacen de margen.
                    (a + 2) * 32 * 64 * a.div_ceil(4),
                    193 * 64,
                    sb * 64,
                    sb * 64 * 8,
                    a * 4 * 64,
                    1216,
                    a * 2 * 64 * 2,
                    sb * 4,
                    8 * sb * (5 + 64 * 8),
                ],
            )?;
        Ok(Trabajo {
            filas: [f0, f1, f2, f3, f4, f5],
            hvd: [h0, h1],
            por_bloque,
            cuentas_pak,
            fila_sse,
            contador,
            tamanos,
            bloques,
            intra,
            cuentas_vdenc,
            fila_mosaico,
            cuenta_bloques,
            objetos,
        })
    }
}

/// El nivel del filtro de bloques: la recta que libvpx ajustó al que mejor
/// queda para cada paso del cuantizador, algo menor en los cuadros clave.
fn filtro(q: u32, clave: bool) -> u32 {
    let nivel = (vp9::paso_de_alterna(q) * 20723 + 1_015_158 + (1 << 17)) >> 18;
    nivel.saturating_sub(if clave { 4 } else { 0 }).min(63)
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
            trabajo: None,
            entrada: None,
            ceros: None,
            flujo: None,
            estado: None,
            turno: 0,
            hay_referencia: false,
            tras_clave: false,
        }
    }

    /// Las probabilidades de partida y la cabecera comprimida del cuadro.
    fn entrada(&mut self, mesa: &mut Mesa<'_>, clave: bool) -> Result<(u64, u64), Fallo> {
        let va = mesa.asegurar(&mut self.entrada, 2 * 4096)?;
        if let Some(b) = &self.entrada {
            b.memoria.escribir(0, &vp9::probabilidades_de_partida(clave)).con("escribir las probabilidades de VP9")?;
            b.memoria.escribir(4096, &cabeceras::comprimida(clave)).con("escribir la cabecera comprimida de VP9")?;
        }
        Ok((va, va + 4096))
    }

    /// Los búferes en cero, puestos otra vez con cada cuadro clave.
    fn ceros(&mut self, mesa: &mut Mesa<'_>, forma: &Forma, clave: bool) -> Result<Ceros, Fallo> {
        let mapa = (u64::from(forma.ancho / 64) * u64::from(forma.alto / 64) * 64).next_multiple_of(4096);
        let largo = 2 * mapa + AJUSTES.next_multiple_of(4096);
        let va = mesa.asegurar(&mut self.ceros, largo)?;
        if clave && let Some(b) = &self.ceros {
            b.memoria.escribir(0, &vec![0u8; largo as usize]).con("borrar los mapas de segmentos de VP9")?;
        }
        Ok(Ceros { segmentos: va, mapa: va + mapa, ajustes: va + 2 * mapa })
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
        let sueltos = [
            self.origen.take(),
            self.trabajo.take(),
            self.entrada.take(),
            self.ceros.take(),
            self.flujo.take(),
            self.estado.take(),
        ];
        for b in sueltos.into_iter().flatten() {
            mesa.soltar(b);
        }
        self.hay_referencia = false;
    }

    fn cuadro(&mut self, mesa: &mut Mesa<'_>, vdbox: usize, vebox: usize, origen: &Lineal, clave: bool) -> Result<Codificado, Fallo> {
        let clave = clave || !self.hay_referencia;
        let visible = self.medidas.visible;
        let tamano = (visible.0.next_multiple_of(8), visible.1.next_multiple_of(8));
        let bytes = if self.medidas.diez_bits { 2 } else { 1 };
        // Los motores escriben bloques de 64 enteros.
        let forma = Forma { ancho: visible.0.next_multiple_of(64), alto: visible.1.next_multiple_of(64), bytes };
        let turno = self.turno;

        let fuente = mesa.asegurar(&mut self.origen, forma.largo())?;
        let vectores = u64::from(forma.ancho / 64) * u64::from(forma.alto / 64) * 9 * 64;
        let anterior = self.dejados[1 - turno].asegurar(mesa, tamano, &forma, vectores)?;
        let actual = self.dejados[turno].asegurar(mesa, tamano, &forma, vectores)?;
        let trabajo = Trabajo::repartir(mesa, &mut self.trabajo, &forma)?;
        let (probabilidades, comprimida) = self.entrada(mesa, clave)?;
        let ceros = self.ceros(mesa, &forma, clave)?;
        // Lo peor que puede ocupar un cuadro, y sus cabeceras.
        let muestras = u64::from(forma.ancho) * u64::from(forma.alto) * u64::from(bytes);
        let largo_flujo = (muestras * 25 / 16 + 4096).next_multiple_of(4096);
        let flujo = mesa.asegurar(&mut self.flujo, largo_flujo)?;
        let estado = mesa.asegurar(&mut self.estado, 4096)?;

        superficie::convertir(mesa, vebox, (fuente, forma), origen, false)?;

        let q = vp9::indice_de(self.control.qp(clave));
        let chip = mesa.chip;
        let c = Cuadro {
            version: chip.graficos,
            clave,
            tras_clave: self.tras_clave,
            q,
            filtro: filtro(q, clave),
            visible,
            tamano,
            forma,
            fuente,
            actual,
            anterior,
            trabajo,
            probabilidades,
            comprimida,
            ceros,
            flujo: (flujo, largo_flujo),
        };
        let (cabecera, bits) = cabeceras::sin_comprimir(&self.medidas, &Cambios { clave, q, filtro: c.filtro });

        let mut l = Lote::default();
        hcp::abrir_para_codificar(&mut l, chip, hcp::VP9, false);
        preparar_hcp(&mut l, chip, &c);
        preparar_vdenc(&mut l, &c);
        costes_1(&mut l, &c);
        imagen(&mut l, &c, &bits);
        l.orden(vp9::SEGMENT_STATE, 8);
        costes_2(&mut l, &c);
        hcp::insertar(&mut l, &cabecera, true, None);
        mosaico(&mut l, &c);
        vdenc::vaciar(&mut l, vdenc::HCP_VACIADO);
        hcp::cerrar(&mut l, chip);
        vdenc::contar(&mut l, self.registros + BYTES_DEL_CUADRO, estado);
        // Si el trabajo falla, la referencia queda como estaba.
        let datos = vdenc::recoger(mesa, vdbox, &l, &self.estado, &self.flujo, largo_flujo)?;

        self.control.anotar(clave, datos.len());
        self.turno = 1 - turno;
        self.tras_clave = clave;
        self.hay_referencia = true;
        Ok(Codificado { datos, clave })
    }
}

/// Las superficies y los búferes de HCP.
fn preparar_hcp(l: &mut Lote, chip: &Chip, c: &Cuadro) {
    for cual in [hcp::RECONSTRUIDO, hcp::ORIGEN] {
        hcp::superficie_de_codificar(l, cual, &c.forma);
    }
    if !c.clave {
        for cual in hcp::REFERENCIAS_VP9 {
            hcp::superficie_de_codificar(l, cual, &c.forma);
        }
    }
    let t = &c.trabajo;
    let o = hcp::buferes(l, chip);
    direccion(o, 1, c.actual.cuadro);
    for (i, &f) in t.filas.iter().enumerate() {
        direccion(o, 4 + 3 * i, f);
    }
    direccion(o, 31, c.actual.vectores);
    if !c.clave {
        // Las tres referencias son la misma.
        for i in 0..3 {
            direccion(o, 37 + 2 * i, c.anterior.cuadro);
        }
        direccion(o, 66, c.anterior.vectores);
    }
    direccion(o, 54, c.fuente);
    direccion(o, 57, t.por_bloque);
    direccion(o, 83, c.probabilidades);
    direccion(o, 86, c.ceros.segmentos);
    direccion(o, 89, t.hvd[0]);
    direccion(o, 92, t.hvd[1]);
    direccion(o, 98, t.cuentas_pak);
    direccion(o, 101, t.fila_sse);

    let o = hcp::salida(l, t.objetos, c.flujo.0, c.flujo.1);
    direccion(o, 14, c.comprimida);
    direccion(o, 17, t.contador);
    direccion(o, 20, c.ceros.ajustes);
    direccion(o, 23, t.tamanos);
    direccion(o, 26, t.bloques);
}

/// Las superficies y los búferes de VDEnc.
fn preparar_vdenc(l: &mut Lote, c: &Cuadro) {
    let o = l.orden(vdenc::PIPE_MODE_SELECT, vdenc::largo_de_modo(c.version));
    // VP9 en 4:2:0 con sus estadísticas, y desde gen 12 la TLB adelantada solo
    // aquí.
    o[1] = 0x0122_8021 | u32::from(c.forma.bytes == 2) << 13 | u32::from(c.version < vdenc::DG2) << 7;
    // Cuánto se lee por adelantado del origen y de las referencias.
    o[2] = match c.version {
        ..vdenc::DG2 => 0x002b_030a,
        ..1270 if c.clave => 0x0026_0328,
        ..3000 => 0x0026_0329,
        _ => 0x002b_0309,
    };
    if c.version < vdenc::DG2 {
        o[3] = 0x0400_0301;
    }
    // Las filas de más las quieren gen 12 y Meteor Lake; las demás, el alto real.
    let alto = if c.version < vdenc::DG2 || (1270..2000).contains(&c.version) { c.tamano.1 } else { c.visible.1 };
    vdenc::superficie(l, vdenc::ORIGEN, (c.tamano.0, alto), &c.forma);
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
        // El remedio 22011549751: un cuadro clave se trata como P sobre sí mismo.
        direccion(o, 1, c.actual.octavo);
        direccion(o, 37, c.actual.cuarto);
    }
    direccion(o, 10, c.fuente);
    direccion(o, 16, t.intra);
    direccion(o, 34, t.cuentas_vdenc);
    direccion(o, 46, t.objetos);
    direccion(o, 49, c.actual.octavo);
    direccion(o, 52, c.actual.cuarto);
    // El mapa de segmentos entra y sale por el mismo sitio.
    direccion(o, 55, c.ceros.mapa);
    direccion(o, 58, c.ceros.mapa);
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

    /// La tasa y la distorsión de su índice.
    fn lambdas(&self) -> u32 {
        tablas::LAMBDAS[self.tipo()].get(self.q as usize).copied().unwrap_or(tablas::LAMBDAS[self.tipo()][253])
    }

    fn lados(&self) -> u32 {
        (self.tamano.1 - 1) << 16 | (self.tamano.0 - 1)
    }

    /// Hay vectores del cuadro anterior que sirven a este.
    fn vectores_de_antes(&self) -> bool {
        !self.clave && !self.tras_clave
    }
}

/// `VDENC_CMD1`: los costes de los modos y las lambdas.
fn costes_1(l: &mut Lote, c: &Cuadro) {
    let (largo, tabla) = match c.version {
        ..vdenc::DG2 => (31, &tablas::CMD1_G12),
        ..1270 => (33, &tablas::CMD1_DG2),
        ..3000 => (33, &tablas::CMD1_MTL),
        _ => (49, &tablas::CMD1_DG2),
    };
    let o = l.orden(CMD1, largo);
    poner(o, tabla[c.tipo()]);
    if c.version >= vdenc::DG2 {
        o[22] = c.lambdas();
    }
}

/// `VDENC_CMD2`: el cuadro, su referencia y cómo se busca.
fn costes_2(l: &mut Lote, c: &Cuadro) {
    let (largo, tabla) = match c.version {
        ..vdenc::DG2 => (51, &tablas::CMD2_G12),
        ..1270 => (62, &tablas::CMD2_DG2),
        ..3000 => (62, &tablas::CMD2_MTL),
        _ => (65, &tablas::CMD2_PTL),
    };
    let o = l.orden(CMD2, largo);
    poner(o, tabla[c.tipo()]);
    o[1] = c.lados();
    if (1270..3000).contains(&c.version) && c.vectores_de_antes() {
        // Busca también donde apuntan los vectores del cuadro anterior.
        o[2] |= 1 << 22;
        o[17] |= 1 << 20;
    }
    // El índice, el mismo en los ocho segmentos.
    o[24] = c.q * 0x0101_0101;
    o[25] = c.q * 0x0101_0101;
    if c.version < vdenc::DG2 {
        o[26] = c.lambdas();
    }
    o[27] = c.q << 8 | c.q;
}

/// `HCP_VP9_PIC_STATE`: lo mismo que dice la cabecera sin comprimir, y dónde.
fn imagen(l: &mut Lote, c: &Cuadro, b: &Bits) {
    let o = l.orden(vp9::PIC_STATE, 42);
    o[1] = c.lados();
    // Decodificación en paralelo y transformadas a elegir.
    o[2] = c.filtro << 17
        | 1 << 16
        | u32::from(c.vectores_de_antes()) << 13
        | 1 << 12
        | u32::from(c.vectores_de_antes()) << 10
        | u32::from(!c.clave);
    o[3] = if c.forma.bytes == 2 { 2 << 24 } else { 0 };
    if !c.clave {
        // La última, del mismo tamaño: la escala, uno en 14 bits.
        o[4] = 1 << 30 | 1 << 14;
        o[7] = (c.visible.1 - 1) << 16 | (c.visible.0 - 1);
    }
    // El único valor que admite la palabra 11.
    o[11] = 1 << 1;
    // El índice, y que el PAK ponga las cabeceras.
    o[13] = c.q << 16 | 1 << 25;
    o[17] = b.por_modo << 16 | b.por_referencia;
    o[18] = b.nivel << 16 | b.cuantizador;
    o[32] = b.largo_comprimida;
}

/// El único mosaico: todo el cuadro.
fn mosaico(l: &mut Lote, c: &Cuadro) {
    let (ancho, alto) = (c.tamano.0.div_ceil(64), c.tamano.1.div_ceil(64));
    let o = l.orden(TILE_CODING, 20);
    // Un motor y una columna; el último de su fila y de su columna.
    o[1] = 1 << 16 | 1;
    o[2] = 3 << 30;
    o[3] = (c.tamano.0 / 8 - 1) << 16 | (c.tamano.1 / 8 - 1);

    vdenc::pesos_neutros(l, c.version);

    // En gen 12 lo que dice `TILE_SLICE_STATE` va en `VDENC_WALKER_STATE`.
    let viejo = c.version < vdenc::DG2;
    let o = if viejo { l.orden(vdenc::WALKER_STATE, 27) } else { l.orden(TILE_SLICE_STATE, 28) };
    if viejo {
        o[1] = 1 << 28;
        o[2] = ancho << 16 | alto;
    }
    o[5] = c.lados();
    // Dónde sigue cada búfer, desde su principio.
    o[6..10].fill(1);
    o[14] = 0x3f40_0000;
    o[16] = 0x003f_3f3f;
    if !viejo {
        vdenc::recorrer(l, (0, 0), (ancho, alto), true);
    }
}
