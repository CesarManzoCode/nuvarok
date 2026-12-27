//! Lo que el video guarda en su espacio de direcciones: los búferes propios, los
//! ajenos (de quien pide) y los cuadros en mosaico Y, que es como escriben y
//! leen los motores de video. Quien pide ve cuadros lineales: la VEBOX pasa de
//! un mosaico al otro.

use alloc::collections::BTreeMap;
use alloc::format;

use controlador::fallo::{Causa, Fallo};

use super::anillo::Anillo;
use super::lote::{self, Lote};
use crate::chip::Chip;
use crate::memoria::{Bufer, Gestor};
use crate::mmio::Mmio;
use crate::ppgtt::Espacio;

/// El ancho de una baldosa Y en bytes y su alto en filas.
const BALDOSA_ANCHO: u32 = 128;
const BALDOSA_ALTO: u32 = 32;
/// Lo menos que procesa la VEBOX a lo ancho.
const VEBOX_ANCHO_MINIMO: u32 = 64;

/// El espacio de los motores de video: cada búfer se ve en su dirección de la
/// GGTT, así que dos nunca se pisan.
pub(crate) struct Taller {
    pub espacio: Espacio,
    /// Los búferes de quien pide que están mapeados: número → bytes y dirección.
    ajenos: BTreeMap<u32, (u64, u64)>,
}

impl Taller {
    pub fn nuevo(gestor: &mut Gestor) -> Result<Taller, Fallo> {
        Ok(Taller { espacio: Espacio::nuevo(gestor)?, ajenos: BTreeMap::new() })
    }

    pub fn crear(&mut self, mmio: &Mmio, gestor: &mut Gestor, bytes: u64) -> Result<Bufer, Fallo> {
        let b = gestor.crear(mmio, bytes, true)?;
        if let Err(f) = self.espacio.mapear(gestor, b.ggtt, &b.paginas, b.en_lmem, true) {
            gestor.soltar(mmio, b);
            return Err(f);
        }
        Ok(b)
    }

    pub fn soltar(&mut self, mmio: &Mmio, gestor: &mut Gestor, b: Bufer) {
        self.espacio.desmapear(gestor, b.ggtt, b.bytes);
        gestor.soltar(mmio, b);
    }

    /// Que `sitio` tenga un búfer de al menos `bytes`; devuelve su dirección.
    pub fn asegurar(&mut self, mmio: &Mmio, gestor: &mut Gestor, sitio: &mut Option<Bufer>, bytes: u64) -> Result<u64, Fallo> {
        if let Some(b) = sitio {
            if b.bytes >= bytes {
                return Ok(b.ggtt);
            }
        }
        if let Some(b) = sitio.take() {
            self.soltar(mmio, gestor, b);
        }
        let b = self.crear(mmio, gestor, bytes)?;
        let va = b.ggtt;
        *sitio = Some(b);
        Ok(va)
    }

    /// Deja a la vista de los motores de video un búfer de quien pide.
    pub fn ajeno(&mut self, gestor: &mut Gestor, id: u32, b: &Bufer) -> Result<u64, Fallo> {
        if !self.ajenos.contains_key(&id) {
            self.espacio.mapear(gestor, b.ggtt, &b.paginas, b.en_lmem, true)?;
            self.ajenos.insert(id, (b.bytes, b.ggtt));
        }
        Ok(b.ggtt)
    }

    /// Antes de soltar un búfer de quien pide.
    pub fn olvidar(&mut self, gestor: &mut Gestor, id: u32) {
        if let Some((bytes, va)) = self.ajenos.remove(&id) {
            self.espacio.desmapear(gestor, va, bytes);
        }
    }
}

/// Un cuadro 4:2:0 en mosaico Y: la luma y detrás la crominancia entrelazada.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Forma {
    pub ancho: u32,
    pub alto: u32,
    /// Bytes por muestra: 1 (8 bits) o 2 (10 y 12 bits).
    pub bytes: u32,
}

impl Forma {
    pub fn paso(&self) -> u32 {
        self.ancho.saturating_mul(self.bytes).next_multiple_of(BALDOSA_ANCHO)
    }

    /// Las filas de luma: aquí empieza la crominancia.
    pub fn filas(&self) -> u32 {
        self.alto.next_multiple_of(BALDOSA_ALTO)
    }

    pub fn largo(&self) -> u64 {
        let croma = self.alto.div_ceil(2).next_multiple_of(BALDOSA_ALTO);
        u64::from(self.paso()) * u64::from(self.filas().saturating_add(croma))
    }
}

/// El cuadro de quien pide, lineal, como lo creó `crear_bufer`.
pub(crate) struct Lineal {
    pub va: u64,
    pub paso: u32,
    /// La parte que se ve.
    pub ancho: u32,
    pub alto: u32,
    /// El alto del búfer: ahí empieza su crominancia.
    pub filas: u32,
}

/// `VEBOX_SURFACE_STATE`: `salida` 0 es la de entrada y 1 la de salida.
fn estado_vebox(l: &mut Lote, chip: &Chip, salida: u32, f: &Forma, paso: u32, filas: u32, en_mosaico: bool) {
    let o = l.orden(lote::cabecera(2, 4, 0, 0), 9);
    o[1] = salida;
    o[2] = (f.ancho - 1) << 4 | (f.alto - 1) << 18;
    // Planar 4:2:0 de 8 o de 16 bits con la crominancia entrelazada.
    let formato: u32 = if f.bytes == 1 { 4 } else { 12 };
    let formato_y_entrelazado = if chip.graficos >= 1100 { formato << 27 | 1 << 20 } else { formato << 28 | 1 << 27 };
    let mosaico = if en_mosaico { 1 << 1 | 1 << 0 } else { 0 };
    o[3] = formato_y_entrelazado | (paso - 1) << 3 | mosaico;
    o[4] = filas;
    o[5] = filas;
}

/// Pasa la parte visible de un cuadro entre el mosaico Y y el lineal, en el
/// sentido que diga `a_lineal`.
pub(crate) fn convertir(
    mmio: &Mmio,
    chip: &Chip,
    taller: &Taller,
    vebox: &mut Anillo,
    mosaico: (u64, Forma),
    lineal: &Lineal,
    a_lineal: bool,
) -> Result<(), Fallo> {
    let (va, interno) = mosaico;
    let ancho = lineal.ancho.max(VEBOX_ANCHO_MINIMO);
    let alto = lineal.alto.next_multiple_of(2);
    if ancho > interno.ancho.max(VEBOX_ANCHO_MINIMO) || alto > interno.filas() || alto > lineal.filas || ancho * interno.bytes > lineal.paso {
        return Err(Fallo::nuevo(Causa::Argumento, format!("un cuadro de {ancho}×{alto} no cabe en el búfer (paso {})", lineal.paso)));
    }
    let visible = Forma { ancho, alto, bytes: interno.bytes };
    let mut l = Lote::default();
    let lados = [(va, interno.paso(), interno.filas(), true), (lineal.va, lineal.paso, lineal.filas, false)];
    let [entrada, salida] = if a_lineal { lados } else { [lados[1], lados[0]] };
    estado_vebox(&mut l, chip, 0, &visible, entrada.1, entrada.2, entrada.3);
    estado_vebox(&mut l, chip, 1, &visible, salida.1, salida.2, salida.3);
    let o = l.orden(lote::cabecera(2, 4, 0, 1), 5);
    lote::direccion(o, 1, entrada.0);
    lote::direccion(o, 3, salida.0);
    vebox.ejecutar(mmio, chip, &taller.espacio, &l.palabras, "la conversión de mosaico")
}
