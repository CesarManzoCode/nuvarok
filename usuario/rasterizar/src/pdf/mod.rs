//! PDF (ISO 32000-1): abrir un documento y dibujar sus páginas en un lienzo.

mod cifrado;
mod colores;
mod contenido;
mod documento;
mod funciones;
mod imagenes;
mod letras;
pub mod objetos;
mod sombreados;

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::camino::Matriz;
use crate::lienzo::Lienzo;
use documento::{Documento, Pagina};

pub struct Pdf {
    documento: Documento,
    paginas: Vec<Pagina>,
    letras: BTreeMap<u32, Rc<letras::Letra>>,
}

impl Pdf {
    pub fn abrir(datos: Vec<u8>) -> Result<Pdf, String> {
        let documento = Documento::abrir(datos)?;
        let paginas = documento.paginas();
        if paginas.is_empty() {
            return Err(String::from("el PDF no tiene páginas"));
        }
        Ok(Pdf { documento, paginas, letras: BTreeMap::new() })
    }

    pub fn paginas(&self) -> usize {
        self.paginas.len()
    }

    /// El ancho y alto en puntos de la página `i`, ya girada.
    pub fn medidas(&self, i: usize) -> (f64, f64) {
        let Some(p) = self.paginas.get(i) else { return (612.0, 792.0) };
        let [x0, y0, x1, y1] = p.caja;
        let (w, h) = (x1 - x0, y1 - y0);
        if p.giro % 180 == 90 { (h, w) } else { (w, h) }
    }

    /// Dibuja la página `i`. `m` lleva la página girada, en puntos con el origen
    /// abajo a la izquierda, a la hoja. Devuelve lo que no salió como debía.
    pub fn dibujar(&mut self, i: usize, lienzo: &mut Lienzo, m: Matriz) -> Vec<String> {
        let Some(p) = self.paginas.get(i).cloned() else { return Vec::new() };
        let [x0, y0, x1, y1] = p.caja;
        // El giro de la página va en sentido horario.
        let giro = match p.giro {
            90 => Matriz::nueva(0.0, -1.0, 1.0, 0.0, -y0, x1),
            180 => Matriz::nueva(-1.0, 0.0, 0.0, -1.0, x1, y1),
            270 => Matriz::nueva(0.0, 1.0, -1.0, 0.0, y1, -x0),
            _ => Matriz::traslacion(-x0, -y0),
        };
        let mut d = contenido::Dibujante::nuevo(&self.documento, lienzo, &mut self.letras);
        d.pagina(&p, giro.luego(&m));
        d.avisos.into_iter().collect()
    }
}
