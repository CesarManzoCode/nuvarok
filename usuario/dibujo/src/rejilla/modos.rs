//! Modos, guardar el cursor, reinicios y la pantalla alterna.

use alloc::format;

use super::celdas::{FormaCursor, Guardada, Pluma, VACIA, renglon};
use super::{Guardado, Rejilla, modo, paradas};

/// Número de un modo privado (`ESC [ ? n h`) y su bit.
const PRIVADOS: &[(u32, u32)] = &[
    (1, modo::CURSOR_APLICACION),
    (5, modo::INVERSA),
    (6, modo::ORIGEN),
    (7, modo::AUTOMARGEN),
    (9, modo::RATON_X10),
    (66, modo::TECLADO_APLICACION),
    (1000, modo::RATON_PULSAR),
    (1002, modo::RATON_ARRASTRE),
    (1003, modo::RATON_TODO),
    (1004, modo::FOCO),
    (1006, modo::RATON_SGR),
    (1007, modo::RUEDA_ALTERNA),
    (2004, modo::PEGADO),
    (2026, modo::SINCRONIZADO),
];

impl Rejilla {
    pub(super) fn fijar(&mut self, m: u32, si: bool) {
        if si {
            self.modos |= m;
        } else {
            self.modos &= !m;
        }
    }

    pub(super) fn modo_privado(&mut self, n: u32, si: bool) {
        match n {
            25 => {
                self.fijar(modo::CURSOR_OCULTO, !si);
                self.eco(if si { "\x1b[?25h" } else { "\x1b[?25l" });
            }
            12 => self.parpadeo = Some(si),
            47 | 1047 => self.alterna(si),
            1048 => {
                if si {
                    self.salvar();
                } else {
                    self.restaurar();
                }
            }
            1049 => {
                if si && !self.hay(modo::ALTERNA) {
                    self.salvar();
                    self.alterna(true);
                } else if !si && self.hay(modo::ALTERNA) {
                    self.alterna(false);
                    self.restaurar();
                }
            }
            _ => {
                let Some(&(_, m)) = PRIVADOS.iter().find(|p| p.0 == n) else { return };
                if m & modo::RATON != 0 {
                    // Uno de informar a la vez.
                    self.modos &= !modo::RATON;
                    self.boton = None;
                }
                self.fijar(m, si);
                match m {
                    modo::ORIGEN => self.ir(0, 0),
                    modo::INVERSA => self.rehacer(),
                    _ => {}
                }
            }
        }
    }

    pub(super) fn modo_ansi(&mut self, n: u32, si: bool) {
        match n {
            4 => self.fijar(modo::INSERTAR, si),
            20 => self.fijar(modo::SALTO_COMPLETO, si),
            _ => {}
        }
    }

    pub(super) fn informar_modo(&mut self, n: u32, privado: bool) {
        let bit = match (privado, n) {
            (true, 25) => Some(modo::CURSOR_OCULTO),
            (true, 47 | 1047 | 1049) => Some(modo::ALTERNA),
            (true, _) => PRIVADOS.iter().find(|p| p.0 == n).map(|p| p.1),
            (false, 4) => Some(modo::INSERTAR),
            (false, 20) => Some(modo::SALTO_COMPLETO),
            _ => None,
        };
        let valor = match bit {
            // 25 dice «a la vista», que es lo contrario del bit.
            Some(m) if self.hay(m) != (privado && n == 25) => 1,
            Some(_) => 2,
            None => 0,
        };
        let s = format!("\x1b[{}{};{}$y", if privado { "?" } else { "" }, n, valor);
        self.responder(&s);
    }

    pub(super) fn fijar_forma(&mut self, n: u32) {
        self.forma = match n {
            1 | 2 => Some(FormaCursor::Bloque),
            3 | 4 => Some(FormaCursor::Subrayado),
            5 | 6 => Some(FormaCursor::Barra),
            _ => None,
        };
        self.parpadeo = (1..=6).contains(&n).then_some(n % 2 == 1);
    }

    pub(super) fn salvar(&mut self) {
        let i = usize::from(self.hay(modo::ALTERNA));
        self.guardado[i] = Guardado {
            fila: self.fila,
            columna: self.columna,
            pluma: self.pluma,
            origen: self.hay(modo::ORIGEN),
            graficos: self.graficos,
            juego: self.juego,
        };
    }

    pub(super) fn restaurar(&mut self) {
        let g = self.guardado[usize::from(self.hay(modo::ALTERNA))];
        self.pluma = g.pluma;
        self.fijar(modo::ORIGEN, g.origen);
        (self.graficos, self.juego) = (g.graficos, g.juego);
        self.mover(g.fila.min(self.filas - 1), g.columna.min(self.columnas - 1));
    }

    fn alterna(&mut self, si: bool) {
        if si == self.hay(modo::ALTERNA) {
            return;
        }
        if si {
            let hueco = Guardada { pluma: Pluma { fondo: self.pluma.fondo, ..Pluma::default() }, ..VACIA };
            let limpia = (0..self.filas).map(|_| renglon(self.columnas, hueco)).collect();
            self.principal = Some(core::mem::replace(&mut self.pantalla, limpia));
            self.atras = 0;
        } else if let Some(p) = self.principal.take() {
            self.pantalla = p;
            self.quitar_fotos(|c| c.alterna);
        }
        self.fijar(modo::ALTERNA, si);
        (self.arriba, self.abajo) = (0, self.filas - 1);
        self.rehacer();
    }

    /// `ESC [ ! p`.
    pub(super) fn reinicio_suave(&mut self) {
        let quedan = modo::ALTERNA | modo::SALTO_COMPLETO;
        let oculto = self.hay(modo::CURSOR_OCULTO);
        self.modos = self.modos & quedan | modo::AUTOMARGEN | modo::RUEDA_ALTERNA;
        if oculto {
            self.eco("\x1b[?25h");
        }
        self.pluma = Pluma::default();
        (self.arriba, self.abajo) = (0, self.filas - 1);
        (self.graficos, self.juego) = ([false; 2], 0);
        self.guardado = [Guardado::default(); 2];
        (self.forma, self.parpadeo) = (None, None);
        self.boton = None;
    }

    /// `ESC c`: como nueva, sin perder lo pasado.
    pub(super) fn reiniciar(&mut self) {
        self.alterna(false);
        self.reinicio_suave();
        self.modos = modo::DE_FABRICA;
        self.teclado = Default::default();
        self.titulos.clear();
        self.quitar_fotos(|_| true);
        self.paradas = paradas(self.columnas);
        self.borrar_pantalla(2);
        self.ir(0, 0);
    }
}
