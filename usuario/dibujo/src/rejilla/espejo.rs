//! La rejilla repetida en una consola que solo entiende las secuencias de la
//! del núcleo: lo que ella puede hacer igual se le manda tal cual, y lo demás
//! se le repinta.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use super::celdas::{Color, Guardada, PALETA, Pluma, VACIA, atributo};
use super::Rejilla;

#[derive(Debug, Default)]
pub(super) struct Espejo {
    salida: String,
    /// Con qué escribe la consola.
    pluma: (u8, u8, bool),
    /// Hubo algo que no puede hacer igual.
    inexacto: bool,
    /// Lo que la consola mostraba al terminar la última vez.
    sombra: Vec<Vec<Guardada>>,
    /// La sombra no vale: se repinta entera.
    entera: bool,
}

/// El color de siempre.
const PROPIO: u8 = 16;

/// El más parecido de los 16 de la consola.
fn cercano(c: Color) -> u8 {
    match c {
        Color::Propio => PROPIO,
        Color::Indice(i @ 0..16) => i,
        c => {
            let [_, r, g, b] = c.argb(0).to_be_bytes();
            let lejos = |p: &u32| {
                let [_, x, y, z] = p.to_be_bytes();
                let d = |a: u8, b: u8| u32::from(a.abs_diff(b)).pow(2);
                d(r, x) + d(g, y) + d(b, z)
            };
            PALETA.iter().enumerate().min_by_key(|(_, p)| lejos(p)).map_or(PROPIO, |(i, _)| i as u8)
        }
    }
}

fn de_consola(p: &Pluma) -> (u8, u8, bool) {
    let frente = match cercano(p.frente) {
        f @ 0..8 if p.atributos & atributo::NEGRITA != 0 => f + 8,
        f => f,
    };
    (frente, cercano(p.fondo), p.atributos & atributo::INVERTIDA != 0)
}

impl Espejo {
    fn poner_pluma(&mut self, p: &Pluma) {
        let nueva = de_consola(p);
        if nueva == self.pluma {
            return;
        }
        self.pluma = nueva;
        self.salida.push_str("\x1b[0");
        let (frente, fondo, invertida) = nueva;
        // Escribir en una `String` no falla.
        if frente < 8 {
            let _ = write!(self.salida, ";{}", 30 + frente);
        } else if frente < PROPIO {
            let _ = write!(self.salida, ";{}", 82 + frente);
        }
        if fondo < 8 {
            let _ = write!(self.salida, ";{}", 40 + fondo);
        } else if fondo < PROPIO {
            let _ = write!(self.salida, ";{}", 92 + fondo);
        }
        if invertida {
            self.salida.push_str(";7");
        }
        self.salida.push('m');
    }

    fn celda(&mut self, g: &Guardada) {
        self.poner_pluma(&g.pluma);
        // La consola no sabe de anchos: la segunda columna es un espacio.
        self.salida.push(if g.tiene(atributo::CONTINUACION) { ' ' } else { g.c });
    }
}

impl Rejilla {
    /// Desde ahora se junta en el espejo lo que la consola del núcleo tiene que
    /// escribir para verse igual.
    pub fn con_espejo(&mut self) {
        self.espejo = Some(Espejo { pluma: (PROPIO, PROPIO, false), ..Espejo::default() });
    }

    /// Lo juntado desde la última vez.
    pub fn tomar_espejo(&mut self) -> String {
        self.espejo.as_mut().map_or_else(String::new, |e| core::mem::take(&mut e.salida))
    }

    /// Todo lo que la consola del núcleo tiene que escribir para volver a verse
    /// como la rejilla, después de que otro la usara.
    pub fn repintar_espejo(&mut self) -> String {
        if let Some(e) = &mut self.espejo {
            e.salida = String::from("\x1b[0m");
            e.pluma = (PROPIO, PROPIO, false);
        }
        self.rehacer();
        self.terminar_espejo();
        self.tomar_espejo()
    }

    /// Para la consola del núcleo: pone `renglon` sobre el último (la ventana de
    /// candidatas) o, con `None`, lo repinta como estaba. El cursor queda donde
    /// estaba. Sin espejo no da nada.
    pub fn encimar(&mut self, renglon: Option<&str>) -> String {
        let (fila, columna) = (self.fila + 1, self.columna.min(self.columnas - 1) + 1);
        let (columnas, filas) = (self.columnas as usize, self.pantalla.len());
        let Some(e) = &mut self.espejo else { return String::new() };
        let antes = core::mem::take(&mut e.salida);
        e.pluma = (PROPIO, PROPIO, false);
        let _ = write!(e.salida, "\x1b[0m\x1b[{};1H\x1b[K", filas);
        match renglon {
            Some(t) => {
                // Sin llenar el renglón: en la última celda la consola subiría.
                e.salida.push_str("\x1b[7m");
                e.salida.extend(t.chars().filter(|c| !c.is_control()).take(columnas.saturating_sub(1) / 2));
                e.salida.push_str("\x1b[0m");
            }
            None => {
                if let Some(r) = self.pantalla.back() {
                    r.celdas.iter().take(columnas.saturating_sub(1)).for_each(|g| e.celda(g));
                }
                // Lo que sigue se escribe con la pluma por defecto.
                e.poner_pluma(&Pluma::default());
            }
        }
        let _ = write!(e.salida, "\x1b[{};{}H", fila, columna);
        core::mem::replace(&mut e.salida, antes)
    }

    pub(super) fn eco(&mut self, s: &str) {
        let pluma = self.pluma;
        if let Some(e) = &mut self.espejo
            && !e.inexacto
        {
            e.poner_pluma(&pluma);
            e.salida.push_str(s);
        }
    }

    pub(super) fn eco_celda(&mut self, c: char, ancho: u32) {
        let pluma = self.pluma;
        if let Some(e) = &mut self.espejo
            && !e.inexacto
        {
            e.poner_pluma(&pluma);
            e.salida.push(c);
            if ancho == 2 {
                e.salida.push(' ');
            }
        }
    }

    /// El cursor pasó de la fila `antes` a donde está ahora.
    pub(super) fn eco_mover(&mut self, antes: u32) {
        let (fila, columna) = (self.fila, self.columna.min(self.columnas - 1));
        if let Some(e) = &mut self.espejo
            && !e.inexacto
        {
            if fila < antes {
                let _ = write!(e.salida, "\x1b[{}A", antes - fila);
            } else if fila > antes {
                let _ = write!(e.salida, "\x1b[{}B", fila - antes);
            }
            e.salida.push('\r');
            if columna > 0 {
                let _ = write!(e.salida, "\x1b[{}C", columna);
            }
        }
    }

    pub(super) fn eco_ir(&mut self) {
        let (fila, columna) = (self.fila + 1, self.columna.min(self.columnas - 1) + 1);
        if let Some(e) = &mut self.espejo
            && !e.inexacto
        {
            let _ = write!(e.salida, "\x1b[{};{}H", fila, columna);
        }
    }

    /// Cambió el renglón del cursor de un modo que la consola no sabe.
    pub(super) fn eco_renglon(&mut self) {
        let (fila, columna) = (self.fila as usize, self.columna.min(self.columnas - 1));
        if let Some(e) = &mut self.espejo
            && !e.inexacto
            && let Some(r) = self.pantalla.get(fila)
        {
            e.salida.push('\r');
            r.celdas.iter().for_each(|g| e.celda(g));
            e.salida.push('\r');
            if columna > 0 {
                let _ = write!(e.salida, "\x1b[{}C", columna);
            }
        }
    }

    /// Cambiaron renglones enteros: se repintan los que se ven distinto.
    pub(super) fn inexacto(&mut self) {
        if let Some(e) = &mut self.espejo {
            e.inexacto = true;
        }
    }

    /// Cambió la pantalla entera.
    pub(super) fn rehacer(&mut self) {
        if let Some(e) = &mut self.espejo {
            (e.inexacto, e.entera) = (true, true);
        }
    }

    pub(super) fn olvidar_sombra(&mut self) {
        if let Some(e) = &mut self.espejo {
            e.sombra.clear();
        }
    }

    pub(super) fn terminar_espejo(&mut self) {
        let pluma = self.pluma;
        let Some(e) = &mut self.espejo else { return };
        if e.inexacto {
            if e.entera {
                e.poner_pluma(&Pluma::default());
                e.salida.push_str("\x1b[2J");
                e.sombra.clear();
            }
            for (f, r) in self.pantalla.iter().enumerate() {
                let igual = match e.sombra.get(f) {
                    Some(s) => *s == r.celdas,
                    None => e.entera && r.celdas.iter().all(|g| *g == VACIA),
                };
                if !igual {
                    let _ = write!(e.salida, "\x1b[{};1H", f + 1);
                    r.celdas.iter().for_each(|g| e.celda(g));
                }
            }
            (e.inexacto, e.entera) = (false, false);
            let (fila, columna) = (self.fila + 1, self.columna.min(self.columnas - 1) + 1);
            let _ = write!(e.salida, "\x1b[{};{}H", fila, columna);
        }
        // Lo que otro escriba en la consola sale con lo que se usa aquí.
        e.poner_pluma(&pluma);
        e.sombra.resize_with(self.pantalla.len(), Vec::new);
        for (s, r) in e.sombra.iter_mut().zip(&self.pantalla) {
            s.clone_from(&r.celdas);
        }
    }
}
