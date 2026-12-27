//! Un documento entero a hojas: se le da el papel y entrega cada hoja dibujada.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::camino::{Camino, Matriz};
use crate::fuentes::{Estilo, del_sistema};
use crate::hoja::{MARGEN, Papel, de_jpeg, encajar, poner_imagen};
use crate::lienzo::{Lienzo, Regla, Tinta};
use crate::{jpeg, pdf, png, ps};

/// Lo que se sabe dibujar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tipo {
    Pdf,
    PostScript,
    Jpeg,
    Png,
    Texto,
}

impl Tipo {
    pub fn de_mime(m: &str) -> Option<Tipo> {
        let es = |x: &str| m.eq_ignore_ascii_case(x);
        Some(if es("application/pdf") {
            Tipo::Pdf
        } else if es("application/postscript") {
            Tipo::PostScript
        } else if es("image/jpeg") {
            Tipo::Jpeg
        } else if es("image/png") {
            Tipo::Png
        } else if es("text/plain") {
            Tipo::Texto
        } else {
            return None;
        })
    }
}

/// Recibe cada hoja; `false` para no seguir.
pub type Entregar<'a> = dyn FnMut(&Lienzo) -> Result<bool, String> + 'a;

/// En un rollo la hoja es tan larga como lo que lleva, hasta este tope en puntos
/// (unos 3 metros).
const ROLLO: f64 = 8500.0;

/// La hoja para una página de `ancho`×`alto` puntos: la del papel o, en un rollo
/// (`alto` 0), la que le toque.
fn papel_para(papel: Papel, ancho: f64, alto: f64) -> Papel {
    if papel.alto != 0 {
        return papel;
    }
    let pw = papel.ancho as f64 * 72.0 / papel.ppp_x;
    let ph = (alto * (pw / ancho.max(1.0))).clamp(8.0, ROLLO);
    Papel { alto: (ph * papel.ppp_y / 72.0) as usize + 1, ..papel }
}

struct Hojas<'a, 'b> {
    lienzo: Option<Lienzo>,
    gris: bool,
    entregar: &'a mut Entregar<'b>,
}

impl Hojas<'_, '_> {
    /// Una hoja en blanco de las medidas del papel.
    fn nueva(&mut self, papel: Papel) -> Result<&mut Lienzo, String> {
        let sirve = self.lienzo.as_ref().is_some_and(|l| l.ancho() == papel.ancho && l.alto() == papel.alto);
        if !sirve {
            self.lienzo = None;
            self.lienzo = Some(Lienzo::nuevo(papel.ancho, papel.alto, self.gris)?);
        }
        let l = self.lienzo.as_mut().ok_or_else(|| String::from("sin hoja"))?;
        l.blanquear();
        Ok(l)
    }

    fn entregar(&mut self) -> Result<bool, String> {
        match &self.lienzo {
            Some(l) => (self.entregar)(l),
            None => Ok(true),
        }
    }
}

/// Dibuja el documento. Devuelve lo que no salió como debía.
pub fn dibujar(
    datos: Vec<u8>,
    tipo: Tipo,
    papel: Papel,
    gris: bool,
    entregar: &mut Entregar,
) -> Result<Vec<String>, String> {
    if papel.ancho == 0 || !(papel.ppp_x > 0.0 && papel.ppp_y > 0.0) {
        return Err(String::from("papel sin medidas"));
    }
    let mut hojas = Hojas { lienzo: None, gris, entregar };
    let rollo = papel.alto == 0;
    let margen = if rollo { 0.0 } else { MARGEN };
    match tipo {
        Tipo::Pdf => {
            let mut doc = pdf::Pdf::abrir(datos)?;
            let mut avisos = Vec::new();
            for i in 0..doc.paginas() {
                let (w, h) = doc.medidas(i);
                let p = papel_para(papel, w, h);
                let m = encajar(w, h, p, 0.0, rollo);
                for a in doc.dibujar(i, hojas.nueva(p)?, m) {
                    if avisos.len() < 32 && !avisos.contains(&a) {
                        avisos.push(a);
                    }
                }
                if !hojas.entregar()? {
                    break;
                }
            }
            Ok(avisos)
        }
        Tipo::PostScript => {
            // La hoja se fija de antemano; en un rollo, con la proporción de A4.
            let p = papel_para(papel, 595.0, 842.0);
            let mut lienzo = Lienzo::nuevo(p.ancho, p.alto, gris)?;
            let mut matriz = |w: f64, h: f64| -> Matriz { encajar(w, h, p, 0.0, rollo) };
            let destino = ps::Destino { lienzo: &mut lienzo, matriz: &mut matriz, entregar: hojas.entregar };
            let pagina = if p.ancho as f64 * 72.0 / p.ppp_x < 600.0 && !rollo { (595.0, 842.0) } else { (612.0, 792.0) };
            let (paginas, avisos) = ps::interpretar(datos, pagina, destino)?;
            if paginas == 0 {
                return Err(String::from("el programa PostScript no produjo ninguna página"));
            }
            Ok(avisos)
        }
        Tipo::Jpeg | Tipo::Png => {
            let img = if tipo == Tipo::Jpeg { de_jpeg(jpeg::descodificar(&datos)?)? } else { png::descodificar(&datos)? };
            drop(datos);
            let p = papel_para(papel, f64::from(img.ancho), f64::from(img.alto));
            let lienzo = hojas.nueva(p)?;
            if rollo {
                let m = encajar(f64::from(img.ancho), f64::from(img.alto), p, margen, true);
                let m = Matriz::nueva(1.0, 0.0, 0.0, -1.0, 0.0, f64::from(img.alto)).luego(&m);
                let todo = lienzo.todo();
                lienzo.imagen(&img, m, 255, Default::default(), &todo);
            } else {
                poner_imagen(lienzo, &img, p);
            }
            hojas.entregar()?;
            Ok(Vec::new())
        }
        Tipo::Texto => texto(&String::from_utf8_lossy(&datos), papel, &mut hojas).map(|()| Vec::new()),
    }
}

/// Texto llano en letra de paso fijo de 10 puntos (12 por línea).
fn texto(t: &str, papel: Papel, hojas: &mut Hojas) -> Result<(), String> {
    let (letra, linea) = (10.0, 12.0);
    let paso = 0.6 * letra;
    let rollo = papel.alto == 0;
    let margen = if rollo { 4.0 } else { 36.0 };
    let pw = papel.ancho as f64 * 72.0 / papel.ppp_x;
    let columnas = (((pw - 2.0 * margen) / paso) as usize).max(1);
    let lineas_de_hoja = if rollo {
        (ROLLO / linea) as usize
    } else {
        let ph = papel.alto as f64 * 72.0 / papel.ppp_y;
        (((ph - 2.0 * margen) / linea) as usize).max(1)
    };
    // Las páginas como listas de líneas ya cortadas.
    let mut paginas: Vec<Vec<String>> = alloc::vec![Vec::new()];
    let mut total = 0usize;
    let mut poner = |paginas: &mut Vec<Vec<String>>, l: String| -> Result<(), String> {
        total += 1;
        if total > 100_000 {
            return Err(format!("un texto de más de {} líneas", 100_000));
        }
        if paginas.last().is_some_and(|p| p.len() >= lineas_de_hoja) {
            paginas.push(Vec::new());
        }
        if let Some(p) = paginas.last_mut() {
            p.push(l);
        }
        Ok(())
    };
    for bloque in t.split('\x0c') {
        if paginas.last().is_some_and(|p| !p.is_empty()) && !rollo {
            paginas.push(Vec::new());
        }
        for l in bloque.lines() {
            let mut actual = String::new();
            let mut ancho = 0;
            for c in l.chars() {
                let repetir = if c == '\t' { 8 - ancho % 8 } else { 1 };
                for _ in 0..repetir {
                    if ancho >= columnas {
                        poner(&mut paginas, core::mem::take(&mut actual))?;
                        ancho = 0;
                    }
                    actual.push(if c == '\t' || c.is_control() { ' ' } else { c });
                    ancho += 1;
                }
            }
            poner(&mut paginas, actual)?;
        }
    }
    let estilo = Estilo { fija: true, ..Estilo::default() };
    for pagina in &paginas {
        let p = if rollo {
            Papel { alto: ((pagina.len() as f64 * linea + 2.0 * margen) * papel.ppp_y / 72.0) as usize + 1, ..papel }
        } else {
            papel
        };
        let alto_pt = p.alto as f64 * 72.0 / p.ppp_y;
        let a_pixeles = Matriz::nueva(p.ppp_x / 72.0, 0.0, 0.0, -p.ppp_y / 72.0, 0.0, p.alto as f64);
        let lienzo = hojas.nueva(p)?;
        let todo = lienzo.todo();
        for (i, l) in pagina.iter().enumerate() {
            let base = alto_pt - margen - (i as f64 + 0.8) * linea;
            let mut camino = Camino::default();
            for (k, c) in l.chars().enumerate() {
                let m = Matriz::nueva(letra, 0.0, 0.0, letra, margen + k as f64 * paso, base).luego(&a_pixeles);
                del_sistema(c, 0.6, estilo, &m, &mut camino);
            }
            lienzo.rellenar(&camino.poligonos(&Matriz::IDENTIDAD), Regla::Enrollado, Tinta::default(), &todo);
        }
        if !hojas.entregar()? {
            break;
        }
    }
    Ok(())
}
