//! La rejilla: todas del mismo tamaño, en renglones.

use alloc::vec::Vec;

use dibujo::Rect;

use super::{Mesa, tramos};

#[derive(Clone, Debug, Default)]
pub struct Rejilla {
    pub lista: Vec<u32>,
    /// Las que pidió un mensaje; si no, las de la configuración.
    pub columnas: Option<i32>,
}

impl Rejilla {
    pub fn repartir(&self, mesa: &Mesa<'_>, en: &mut Vec<(u32, Rect)>) {
        let n = self.lista.len() as i32;
        if n == 0 {
            return;
        }
        let pedidas = self.columnas.unwrap_or(mesa.op.rejilla_columnas);
        let por_renglon = if pedidas > 0 { pedidas.min(n) } else { (1..=n).find(|c| c * c >= n).unwrap_or(1) };
        let renglones = (n + por_renglon - 1) / por_renglon;
        let a = mesa.area;
        let de_pie = mesa.op.rejilla_por_columnas;
        let iguales = |n: i32| core::iter::repeat_n(1, n as usize);
        // Con `por_columnas`, lo mismo con los ejes cambiados.
        let (largo, s_largo, fondo, s_fondo) =
            if de_pie { (a.alto, mesa.separacion.1, a.ancho, mesa.separacion.0) } else { (a.ancho, mesa.separacion.0, a.alto, mesa.separacion.1) };
        let filas = tramos(0, fondo, s_fondo, iguales(renglones));
        for (f, (y, h)) in filas.into_iter().enumerate() {
            let desde = f as i32 * por_renglon;
            let hay = (n - desde).min(por_renglon);
            let casillas = if mesa.op.rejilla_llenar { hay } else { por_renglon };
            for (i, (x, w)) in tramos(0, largo, s_largo, iguales(casillas)).into_iter().take(hay as usize).enumerate() {
                let Some(id) = self.lista.get(desde as usize + i) else { continue };
                let r = if de_pie { Rect::nuevo(a.x + y, a.y + x, h, w) } else { Rect::nuevo(a.x + x, a.y + y, w, h) };
                en.push((*id, r));
            }
        }
    }
}
