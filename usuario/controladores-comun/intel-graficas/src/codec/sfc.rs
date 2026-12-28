//! Un cuadro 4:2:0 lineal a RGB, con o sin escala, para poder mostrar el video:
//! la VEBOX lo lee y se lo pasa al SFC, que lo escala (bilineal o al más
//! cercano) y le cambia el color (BT.709 por encima de 576 líneas y BT.601
//! hasta ahí, las dos de rango limitado: la interfaz no dice cuál trae). Gen 9,
//! 11 y 12. Órdenes y valores cotejados con intel-media-driver (`mhw_sfc_*`,
//! `mhw_vebox_*`, `vphal_render_sfc_*`, `vphal_render_vebox_*`).

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec;

use controlador::fallo::{Causa, Con, Fallo};
use controlador::familias::video::tipos::{Formato, Operacion2d, Que2d};

use super::Mesa;
use super::lote::{self, Lote, direccion};
use super::superficie::{Forma, estado_vebox};
use crate::controlador_video::Guardado;
use crate::memoria::Bufer;
use crate::trabajos::dentro;

/// Una orden del SFC gobernado por la VEBOX.
const fn sfc(cual: u32) -> u32 {
    lote::cabecera(2, 5, 0, cual)
}

const SFC_LOCK: u32 = sfc(0);
const SFC_STATE: u32 = sfc(1);
const SFC_AVS_STATE: u32 = sfc(2);
const SFC_IEF_STATE: u32 = sfc(3);
const SFC_FRAME_START: u32 = sfc(4);
const SFC_AVS_LUMA: u32 = sfc(5);
const SFC_AVS_CHROMA: u32 = sfc(6);
const VEBOX_STATE: u32 = lote::cabecera(2, 4, 0, 2);
const VEB_DI_IECP: u32 = lote::cabecera(2, 4, 0, 3);

/// Cada una de las cinco tablas de estado de la VEBOX (DN/DI, IECP, gama,
/// vértices y captura), en cero: con ellas no le hace nada al cuadro.
const TABLA: u64 = 16 << 10;
/// Los lados que el SFC admite, a la entrada y a la salida.
const LADO_MINIMO: u32 = 128;
const LADO_MAXIMO: u32 = 4096;
/// (Y, Cr a R, Cb a G, Cr a G, Cb a B) en S2.10, de rango limitado.
const BT601: [i32; 5] = [1192, 1634, -401, -833, 2066];
const BT709: [i32; 5] = [1192, 1836, -218, -546, 2163];

#[derive(Default)]
pub(crate) struct Sfc {
    tablas: Option<Bufer>,
    estadisticas: Option<Bufer>,
    lineas_avs: Option<Bufer>,
    lineas_ief: Option<Bufer>,
}

fn argumento(que: alloc::string::String) -> Fallo {
    Fallo::nuevo(Causa::Argumento, que)
}

/// Las dos muestras centrales de la fase `i` de 16: bilineal o la más cercana.
fn pesos(i: u32, bilineal: bool) -> (u32, u32) {
    match (bilineal, i) {
        (true, _) => (64 - 4 * i, 4 * i),
        (false, 0..=8) => (64, 0),
        (false, _) => (0, 64),
    }
}

impl Sfc {
    pub fn soltar(&mut self, mesa: &mut Mesa<'_>) {
        let sueltos = [self.tablas.take(), self.estadisticas.take(), self.lineas_avs.take(), self.lineas_ief.take()];
        for b in sueltos.into_iter().flatten() {
            mesa.soltar(b);
        }
    }

    /// `Que2d::Convertir` o `Escalar` con un origen NV12 o P010 y un destino RGB
    /// de 8 bits.
    pub fn presentar(
        &mut self,
        mesa: &mut Mesa<'_>,
        vebox: usize,
        op: &Operacion2d,
        bufers: &BTreeMap<u32, Guardado>,
    ) -> Result<(), Fallo> {
        let version = mesa.chip.graficos;
        if version >= 1255 {
            return Err(Fallo::no_soportado("convertir video a RGB desde DG2"));
        }
        let buscar = |id: u32| {
            let g = bufers.get(&id).ok_or_else(|| argumento(format!("no hay un búfer {id}")))?;
            let forma = g.forma.ok_or_else(|| argumento(format!("el búfer {id} no es una superficie")))?;
            Ok::<_, Fallo>((g, forma))
        };
        let (origen, de) = buscar(op.origen)?;
        let (destino, a) = buscar(op.destino)?;
        let bytes = match de.formato {
            Formato::Nv12 => 1,
            Formato::P010 => 2,
            _ => return Err(Fallo::no_soportado("convertir desde ese formato")),
        };
        // El SFC escribe RGBA; el canje de rojo y azul da BGRA.
        let canje = match a.formato {
            Formato::Xrgb8888 | Formato::Argb8888 => 1,
            Formato::Xbgr8888 | Formato::Abgr8888 => 0,
            _ => return Err(Fallo::no_soportado("convertir video a ese formato")),
        };
        let bilineal = match op.que {
            Que2d::Escalar { bilineal } => bilineal,
            _ => true,
        };

        // Lo que lee la VEBOX: múltiplos de 16 y de 4, sin salirse del búfer.
        let ancho = de.ancho.next_multiple_of(16);
        let ancho = if ancho.saturating_mul(bytes) <= origen.paso { ancho } else { de.ancho & !15 };
        let alto = de.alto & !3;
        let lados = [ancho, alto, a.ancho, a.alto];
        if lados.iter().any(|&l| !(LADO_MINIMO..=LADO_MAXIMO).contains(&l)) {
            return Err(Fallo::no_soportado(&format!(
                "convertir {}×{} a {}×{}: cada lado ha de estar entre {LADO_MINIMO} y {LADO_MAXIMO}",
                de.ancho, de.alto, a.ancho, a.alto
            )));
        }
        let (x, y, w, h) = dentro(&op.desde, &de)?;
        // El 4:2:0 se parte de dos en dos.
        let (x, y) = (x & !1, y & !1);
        let (w, h) = (w.min(ancho.saturating_sub(x)) & !1, h.min(alto.saturating_sub(y)) & !1);
        let hasta = match op.que {
            Que2d::Escalar { .. } => op.hasta,
            _ => controlador::familias::video::tipos::Zona2d { ancho: w, alto: h, ..op.hasta },
        };
        let (hx, hy, hw, hh) = dentro(&hasta, &a)?;
        if w < 2 || h < 2 || hw > w.saturating_mul(8) || hh > h.saturating_mul(8) || w > hw.saturating_mul(8) || h > hh.saturating_mul(8) {
            return Err(Fallo::no_soportado(&format!("escalar de {w}×{h} a {hw}×{hh}: el SFC va de un octavo a ocho veces")));
        }

        let nuevas = self.tablas.is_none();
        let tablas = mesa.asegurar(&mut self.tablas, 5 * TABLA)?;
        if nuevas && let Some(b) = &self.tablas {
            b.memoria.escribir(0, &vec![0; (5 * TABLA) as usize]).con("poner en cero las tablas de la VEBOX")?;
        }
        let en_estadisticas = u64::from(ancho.next_multiple_of(64)) * u64::from(alto / 4 + 64) + (64 << 10);
        let estadisticas = mesa.asegurar(&mut self.estadisticas, en_estadisticas.next_multiple_of(4096))?;
        let avs = mesa.asegurar(&mut self.lineas_avs, (u64::from(alto) * 40).next_multiple_of(4096))?;
        let ief = mesa.asegurar(&mut self.lineas_ief, (u64::from(hh) * 16).next_multiple_of(4096))?;

        let mut l = Lote::default();
        let o = l.orden(VEBOX_STATE, if version < 1100 { 16 } else { 19 });
        // Con IECP global (lo pide la salida al SFC) y sin estadísticas de
        // codificación; en gen 9, además, en una sola rodaja.
        o[1] = 1 << 2 | 1 << 17 | if version < 1100 { 1 << 14 } else { 0 };
        for i in 0..5 {
            direccion(o, 2 + 2 * i, tablas + i as u64 * TABLA);
        }
        if version >= 1100 {
            // Sin subir ni bajar la crominancia en la VEBOX.
            o[18] = 1 << 10 | 1 << 11;
        }
        estado_vebox(&mut l, mesa.chip, 0, &Forma { ancho, alto, bytes }, origen.paso, de.alto, false);
        l.orden(SFC_LOCK, 2)[1] = 1;

        let factor = |de: u32, a: u32| {
            let a = u64::from(a);
            if version >= 1200 {
                ((((u64::from(de) << 19) + a / 2) / a) as u32) << 5
            } else {
                (((u64::from(de) << 17) + a / 2) / a) as u32
            }
        };
        let o = l.orden(SFC_STATE, if version >= 1200 { 50 } else { 34 });
        // Desde la VEBOX, 4:2:0, en columnas de 4×8.
        o[1] = 1 | 1 << 4;
        o[2] = (ancho - 1) | (alto - 1) << 16;
        o[3] = 1 | canje << 5;
        let (escala, agranda) = (hw != w || hh != h, hw > w || hh > h);
        let filtro = if bilineal { 2 } else { 1 };
        o[4] = filtro << 4
            | u32::from(escala) << 7
            | u32::from(!agranda) << 8
            | u32::from(!agranda) << 9
            | 1 << 12
            | 1 << 19;
        o[5] = (w - 1) | (h - 1) << 16;
        o[6] = x | y << 16;
        o[7] = (a.ancho - 1) | (a.alto - 1) << 16;
        o[8] = (hw - 1) | (hh - 1) << 16;
        o[9] = hx | hy << 16;
        o[13] = 1023;
        o[14] = factor(h, hh);
        o[15] = factor(w, hw);
        direccion(o, 17, destino.b.ggtt);
        direccion(o, 20, avs);
        direccion(o, 23, ief);
        o[29] = destino.paso.saturating_sub(1) << 3 | 1 << 28;

        let o = l.orden(SFC_AVS_STATE, 4);
        let nitidez: u32 = if bilineal { 0 } else { 255 };
        o[1] = 5 | 4 << 4 | nitidez << 24;
        o[2] = 20 | 7 << 16;

        // Diecisiete fases; las dos muestras de en medio van en los coeficientes
        // 3 y 4, los mismos para lo ancho y lo alto.
        let o = l.orden(SFC_AVS_LUMA, 129);
        for i in 0..17 {
            let (tres, cuatro) = pesos(i, bilineal);
            let en = 1 + 4 * i as usize;
            o[en + 1] = (tres * 0x101) << 16;
            o[en + 2] = cuatro * 0x101;
        }
        let o = l.orden(SFC_AVS_CHROMA, 65);
        for i in 0..17 {
            let (tres, cuatro) = pesos(i, bilineal);
            let en = 1 + 2 * i as usize;
            o[en] = (tres * 0x101) << 16;
            o[en + 1] = cuatro * 0x101;
        }

        let [luma, rojo, verde_azul, verde_rojo, azul] = if de.alto > 576 { BT709 } else { BT601 };
        let matriz = [luma, 0, rojo, luma, verde_azul, verde_rojo, luma, azul, 0].map(|c| c as u32 & 0x1fff);
        let o = l.orden(SFC_IEF_STATE, 24);
        o[16] = 1 | matriz[0] << 3 | matriz[1] << 16;
        for i in 0..3 {
            o[17 + i] = matriz[2 + 2 * i] | matriz[3 + 2 * i] << 13;
        }
        o[20] = matriz[8];
        // Los desplazamientos de entrada (-16, -128, -128) en S8.2.
        for (i, resta) in [-64i32, -512, -512].into_iter().enumerate() {
            o[21 + i] = resta as u32 & 0x7ff;
        }
        l.orden(SFC_FRAME_START, 2);

        let o = l.orden(VEB_DI_IECP, 24);
        o[1] = ancho - 1;
        direccion(o, 2, origen.b.ggtt);
        direccion(o, 16, estadisticas);
        mesa.ejecutar(vebox, &l.palabras, "convertir el video a RGB")
    }
}
