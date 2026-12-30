//! Lo que una terminal le manda al programa según lo que este pidió:
//! respuestas, ratón, foco, pegado y rueda.

use alloc::string::String;
use alloc::vec::Vec;

use entorno::terminal::{Entrada, Pulso, Raton, Tecla, boton, tecla};

use super::{Rejilla, modo};

/// Bytes de texto pegado por mensaje.
const TROZO: usize = 32 * 1024;

fn pulsar(codigo: u16, caracter: Option<char>) -> Entrada {
    Entrada::Tecla(Tecla { codigo, caracter, presionada: true, ..Tecla::default() })
}

impl Rejilla {
    /// Lo que hay que mandarle al programa tras escribir en la terminal.
    pub fn respuestas(&mut self) -> Vec<Entrada> {
        let mut v = Vec::new();
        if !self.respuestas.is_empty() {
            v.push(Entrada::Respuesta(core::mem::take(&mut self.respuestas)));
        }
        if core::mem::take(&mut self.pide_tamano) {
            v.push(Entrada::Tamano(self.columnas, self.filas));
        }
        v
    }

    /// El programa pidió que le informen del ratón.
    pub fn quiere_raton(&self) -> bool {
        self.hay(modo::RATON)
    }

    /// Si la rueda va al programa en vez de mover lo pasado.
    pub fn rueda_es_del_programa(&self) -> bool {
        self.hay(modo::RATON) || (self.hay(modo::ALTERNA) && self.hay(modo::RUEDA_ALTERNA))
    }

    /// El ratón en una celda: `apretado` es el botón (`boton::*`) que se acaba
    /// de apretar o soltar (`None`, si solo se movió). Lo que el programa no
    /// pidió no se manda.
    pub fn raton(&mut self, apretado: Option<(u8, bool)>, columna: u32, fila: u32) -> Option<Entrada> {
        let movido = self.senalada != (columna, fila);
        self.senalada = (columna, fila);
        let (cual, pulso) = match apretado {
            Some((b, true)) => {
                self.boton = Some(b);
                (b, Pulso::Apretado)
            }
            Some((b, false)) => {
                self.boton = None;
                if self.hay(modo::RATON_X10) {
                    return None;
                }
                (b, Pulso::Soltado)
            }
            None => {
                let arrastra = self.boton.is_some() && self.hay(modo::RATON_ARRASTRE);
                if !movido || !(arrastra || self.hay(modo::RATON_TODO)) {
                    return None;
                }
                (self.boton.unwrap_or(boton::NINGUNO), Pulso::Movido)
            }
        };
        self.hay(modo::RATON).then_some(Entrada::Raton(Raton { boton: cual, pulso, columna, fila, ..Raton::default() }))
    }

    /// El ratón como lo cuenta el escritorio: `botones` apretados y los que
    /// `cambiados` acaban de cambiar (bits de `usb::boton`: izquierdo,
    /// derecho y medio).
    pub fn raton_de_bits(&mut self, botones: u32, cambiados: u32, columna: u32, fila: u32) -> Vec<Entrada> {
        let mut v = Vec::new();
        for (bit, cual) in [(1, boton::IZQUIERDO), (2, boton::DERECHO), (4, boton::MEDIO)] {
            if cambiados & bit != 0 {
                v.extend(self.raton(Some((cual, botones & bit != 0)), columna, fila));
            }
        }
        if cambiados == 0 {
            v.extend(self.raton(None, columna, fila));
        }
        v
    }

    /// La rueda sobre una celda (`pasos` positivos, hacia arriba): va al
    /// programa si la pidió, son flechas en la pantalla alterna y si no mueve
    /// lo pasado.
    pub fn rueda(&mut self, pasos: i32, columna: u32, fila: u32) -> Vec<Entrada> {
        let veces = pasos.unsigned_abs().min(20) as usize;
        if self.hay(modo::RATON) {
            let cual = if pasos > 0 { boton::RUEDA_ARRIBA } else { boton::RUEDA_ABAJO };
            let r = Raton { boton: cual, pulso: Pulso::Apretado, columna, fila, ..Raton::default() };
            return alloc::vec![Entrada::Raton(r); veces];
        }
        if self.hay(modo::ALTERNA) && self.hay(modo::RUEDA_ALTERNA) {
            let codigo = if pasos > 0 { tecla::ARRIBA } else { tecla::ABAJO };
            return alloc::vec![pulsar(codigo, None); veces];
        }
        self.desplazar(pasos);
        Vec::new()
    }

    pub fn foco(&self, tiene: bool) -> Option<Entrada> {
        self.hay(modo::FOCO).then_some(Entrada::Foco(tiene))
    }

    /// Un texto pegado: entero y marcado si el programa lo pidió; si no, tecla
    /// por tecla.
    pub fn pegado(&self, texto: &str) -> Vec<Entrada> {
        let texto = texto.replace("\r\n", "\n");
        let sirve = |c: &char| matches!(c, '\n' | '\t') || !c.is_control();
        if !self.hay(modo::PEGADO) {
            return texto
                .chars()
                .filter(sirve)
                .map(|c| match c {
                    '\n' => pulsar(tecla::ENTRAR, None),
                    '\t' => pulsar(tecla::TABULADOR, Some('\t')),
                    c => pulsar(0, Some(c)),
                })
                .collect();
        }
        // Sin escapes: un texto pegado no puede cerrar su propia marca.
        let limpio: String = texto.chars().filter(sirve).map(|c| if c == '\n' { '\r' } else { c }).collect();
        let mut v = Vec::new();
        let mut resto = limpio.as_str();
        let mut empieza = true;
        while empieza || !resto.is_empty() {
            let mut n = resto.len().min(TROZO);
            while !resto.is_char_boundary(n) {
                n -= 1;
            }
            let (parte, otra) = resto.split_at(n);
            resto = otra;
            v.push(Entrada::Pegado { texto: String::from(parte), empieza, acaba: resto.is_empty() });
            empieza = false;
        }
        v
    }
}
