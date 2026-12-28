//! Las órdenes de VDEnc que comparten H.264, HEVC, VP9 y AV1 desde DG2, con
//! los largos de cada generación, y lo que hace todo codificador: los cuadros
//! que deja al siguiente y recoger lo que escribió. De intel-media-driver (MIT).

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::{Con, Fallo};

use super::Mesa;
use super::lote::Lote;
use super::superficie::Forma;
use crate::memoria::Bufer;

const MI_STORE_REGISTER_MEM: u32 = 0x24 << 23 | 2;
pub(crate) const MI_FLUSH_DW: u32 = 0x26 << 23;
/// Vacía la caché de la tubería de video.
const INVALIDAR_VIDEO: u32 = 1 << 7;

/// La primera versión con las órdenes de aquí.
pub(crate) const DG2: u32 = 1250;

/// La cabecera de una orden de VDEnc: su código ocupa un bit más que en MFX.
pub(crate) const fn vdenc(codigo: u32, a: u32, b: u32) -> u32 {
    3 << 29 | 2 << 27 | codigo << 23 | a << 21 | b << 16
}

pub(crate) const PIPE_MODE_SELECT: u32 = vdenc(1, 0, 0);
pub(crate) const PIPE_BUF_ADDR_STATE: u32 = vdenc(1, 0, 4);
pub(crate) const WALKER_STATE: u32 = vdenc(1, 0, 7);
const WEIGHTSOFFSETS_STATE: u32 = vdenc(1, 0, 8);
pub(crate) const CONTROL_STATE: u32 = vdenc(1, 0, 0xb);
const VD_PIPELINE_FLUSH: u32 = vdenc(15, 0, 0);

/// `VD_PIPELINE_FLUSH` tras MFX: MFX y VDEnc hechos, VDEnc vaciado y el
/// intérprete de órdenes libre.
pub(crate) const MFX_HECHO: u32 = 1 << 17 | 1 << 4 | 1 << 3 | 1 << 1;

/// Lo mismo tras HCP: MFX y VDEnc hechos, VDEnc y HCP vaciados.
pub(crate) const HCP_VACIADO: u32 = 1 << 17 | 1 << 16 | 1 << 4 | 1 << 3 | 1 << 1;

/// Tras AVP: VDEnc hecho y vaciado, y el intérprete libre; luego, solo este.
pub(crate) const VDENC_VACIADO: u32 = 1 << 17 | 1 << 4 | 1 << 1;
pub(crate) const INTERPRETE_LIBRE: u32 = 1 << 4;

/// En `VDENC_PIPE_BUF_ADDR_STATE`, dónde va el histograma de los pesos dentro
/// de las estadísticas, y el sitio.
pub(crate) const HISTOGRAMA: usize = 61;
pub(crate) const SITIO_DEL_HISTOGRAMA: u32 = 3 * 64;

/// Los cuadros que toman las superficies de VDEnc.
pub(crate) const ORIGEN: u32 = 1;
pub(crate) const REFERENCIA: u32 = 2;
const REDUCIDAS: u32 = 3;

/// Las palabras de `VDENC_PIPE_BUF_ADDR_STATE`: crece por el final.
pub(crate) const fn largo_de_direcciones(version: u32) -> usize {
    match version {
        ..1100 => 37,
        ..1200 => 62,
        ..DG2 => 71,
        ..3000 => 89,
        _ => 99,
    }
}

/// `VDENC_PIPE_MODE_SELECT` tiene una palabra más desde Battlemage; Lunar Lake,
/// que es 20.04, no.
pub(crate) const fn largo_de_modo(version: u32) -> usize {
    if version < 2000 || version == 2004 { 6 } else { 7 }
}

/// Sin pesos: cada referencia vale uno.
pub(crate) fn pesos_neutros(l: &mut Lote, version: u32) {
    let o = l.orden(WEIGHTSOFFSETS_STATE, if version < DG2 { 3 } else { 7 });
    o[1..3].fill(1 << 16 | 1);
}

/// Lo mismo en AV1, que tiene además los de la crominancia.
pub(crate) fn pesos_neutros_av1(l: &mut Lote) {
    l.orden(WEIGHTSOFFSETS_STATE, 7)[1..].fill(1 << 16 | 1);
}

/// `VDENC_WALKER_STATE` (DG2 y posteriores), en bloques: dónde empieza la
/// porción o el mosaico y dónde el siguiente. `entera` marca la primera porción
/// de un mosaico o de un cuadro H.264.
pub(crate) fn recorrer(l: &mut Lote, desde: (u32, u32), hasta: (u32, u32), entera: bool) {
    let o = l.orden(WALKER_STATE, 3);
    o[1] = desde.1 | desde.0 << 16 | u32::from(entera) << 28;
    o[2] = hasta.1 | hasta.0 << 16;
}

pub(crate) fn vaciar(l: &mut Lote, que: u32) {
    l.orden(VD_PIPELINE_FLUSH, 2)[1] = que;
}

/// `VDENC_SRC_SURFACE_STATE` (`ORIGEN`) o `VDENC_REF_SURFACE_STATE`
/// (`REFERENCIA`): un cuadro 4:2:0 en mosaico, con el tamaño que se codifica.
pub(crate) fn superficie(l: &mut Lote, cual: u32, visible: (u32, u32), f: &Forma) {
    let o = l.orden(vdenc(1, 0, cual), 6);
    // El origen de 10 bits es P010; lo reconstruido, su variante del motor.
    let formato: u32 = match (f.bytes, cual) {
        (1, _) => 4,
        (_, ORIGEN) => 8,
        _ => 12,
    };
    // El filtro de crominancia por omisión.
    let filtro = if cual == ORIGEN { 7 << 20 } else { 0 };
    describir(&mut o[2..6], visible, f, formato, filtro);
}

/// `VDENC_DS_REF_SURFACE_STATE`: las copias a un octavo y a un cuarto
/// de un cuadro de `tamano`.
pub(crate) fn superficies_reducidas(l: &mut Lote, tamano: (u32, u32)) {
    let (cuarto, octavo) = reducidas(tamano.0, tamano.1);
    let o = l.orden(vdenc(1, 0, REDUCIDAS), 10);
    describir(&mut o[2..6], (octavo.ancho, octavo.alto), &octavo, 4, 0);
    describir(&mut o[6..10], (cuarto.ancho, cuarto.alto), &cuarto, 4, 0);
}

fn describir(o: &mut [u32], visible: (u32, u32), f: &Forma, formato: u32, mas: u32) {
    o[0] = (visible.1 - 1) << 18 | (visible.0 - 1) << 4;
    o[1] = formato << 27 | mas | (f.paso() - 1) << 3 | 1 << 1 | 1;
    o[2] = f.filas();
    o[3] = f.filas();
}

/// Las formas de las copias a un cuarto y a un octavo de un cuadro.
pub(crate) fn reducidas(ancho: u32, alto: u32) -> (Forma, Forma) {
    let ancho = (ancho / 4).next_multiple_of(16);
    let alto = ((((alto / 4).div_ceil(16) + 1) >> 1) * 16).next_multiple_of(32) << 1;
    (Forma { ancho, alto, bytes: 1 }, Forma { ancho: ancho / 2, alto: (alto / 2).next_multiple_of(32), bytes: 1 })
}

/// Lo que un cuadro deja al siguiente: el reconstruido, sus copias a un cuarto
/// y a un octavo y sus vectores.
#[derive(Default)]
pub(crate) struct Dejado([Option<Bufer>; 4]);

/// Dónde está cada parte de un `Dejado`.
#[derive(Clone, Copy, Default)]
pub(crate) struct Sitios {
    pub cuadro: u64,
    pub cuarto: u64,
    pub octavo: u64,
    pub vectores: u64,
}

impl Dejado {
    /// `tamano`, el que se codifica; `forma`, la del reconstruido.
    pub fn asegurar(&mut self, mesa: &mut Mesa<'_>, tamano: (u32, u32), forma: &Forma, vectores: u64) -> Result<Sitios, Fallo> {
        let (cuarto, octavo) = reducidas(tamano.0, tamano.1);
        let [a, b, c, d] = &mut self.0;
        Ok(Sitios {
            cuadro: mesa.asegurar(a, forma.largo())?,
            cuarto: mesa.asegurar(b, cuarto.largo())?,
            octavo: mesa.asegurar(c, octavo.largo())?,
            vectores: mesa.asegurar(d, vectores.max(4096))?,
        })
    }

    pub fn soltar(&mut self, mesa: &mut Mesa<'_>) {
        for b in self.0.iter_mut().filter_map(Option::take) {
            mesa.soltar(b);
        }
    }
}

/// Varios búferes seguidos en uno, cada uno desde su página.
pub(crate) fn repartir<const N: usize>(mesa: &mut Mesa<'_>, sitio: &mut Option<Bufer>, largos: [u64; N]) -> Result<[u64; N], Fallo> {
    let largos = largos.map(|n| n.max(1).next_multiple_of(4096));
    let mut va = mesa.asegurar(sitio, largos.iter().sum())?;
    Ok(largos.map(|n| {
        let este = va;
        va += n;
        este
    }))
}

/// Cierra el trabajo: vacía el motor y deja en `estado` el registro que cuenta
/// los bytes del cuadro.
pub(crate) fn contar(l: &mut Lote, registro: u32, estado: u64) {
    l.orden(MI_FLUSH_DW, 4)[0] |= INVALIDAR_VIDEO;
    l.palabra(MI_STORE_REGISTER_MEM);
    l.palabra(registro);
    l.palabra(estado as u32);
    l.palabra((estado >> 32) as u32);
}

/// Manda el trabajo y devuelve lo que dejó en `flujo`, donde caben `maximo`.
pub(crate) fn recoger(
    mesa: &mut Mesa<'_>,
    vdbox: usize,
    l: &Lote,
    estado: &Option<Bufer>,
    flujo: &Option<Bufer>,
    maximo: u64,
) -> Result<Vec<u8>, Fallo> {
    let (Some(estado), Some(flujo)) = (estado, flujo) else {
        return Err(Fallo::protocolo("un codificador sin sus búferes"));
    };
    estado.memoria.escribir(0, &[0; 4]).con("limpiar el contador del cuadro")?;
    mesa.ejecutar(vdbox, &l.palabras, "codificar un cuadro")?;
    let mut cuantos = [0u8; 4];
    estado.memoria.leer(0, &mut cuantos).con("leer cuánto ocupa el cuadro")?;
    let cuantos = u32::from_le_bytes(cuantos);
    if cuantos == 0 || u64::from(cuantos) > maximo {
        return Err(Fallo::protocolo(format!("VDEnc dio un cuadro de {cuantos} bytes")));
    }
    let mut datos = Vec::new();
    datos.resize(cuantos as usize, 0);
    flujo.memoria.leer(0, &mut datos).con("leer el cuadro codificado")?;
    Ok(datos)
}
