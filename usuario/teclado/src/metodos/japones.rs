//! Japonés: romaji a kana con la tabla de mozc y conversión a kanji por
//! segmentos. Las teclas van escribiendo kana; `convertir` las parte en
//! palabras, cada una con sus candidatas.

use alloc::string::String;
use alloc::vec::Vec;

use super::diccionario::Diccionario;

pub const DICCIONARIO: Diccionario = Diccionario("japones.nvd");
/// Kana como mucho antes de convertir.
const MAXIMO: usize = 80;

fn romaji() -> &'static str {
    core::str::from_utf8(crate::datos::parte("romaji.tsv")).unwrap_or("")
}

fn exacta(entrada: &str) -> Option<(&'static str, &'static str)> {
    romaji().lines().find_map(|l| {
        let mut c = l.split('\t');
        (c.next()? == entrada).then(|| (c.next().unwrap_or(""), c.next().unwrap_or("")))
    })
}

fn alarga(entrada: &str) -> bool {
    romaji().lines().any(|l| l.split('\t').next().is_some_and(|k| k.len() > entrada.len() && k.starts_with(entrada)))
}

fn katakana(s: &str) -> String {
    s.chars().map(|c| if ('ぁ'..='ゖ').contains(&c) { char::from_u32(c as u32 + 0x60).unwrap_or(c) } else { c }).collect()
}

#[derive(Debug)]
pub struct Segmento {
    pub candidatas: Vec<String>,
    pub elegida: usize,
}

#[derive(Default, Debug)]
pub struct Japones {
    kana: String,
    /// Romaji que todavía no es kana.
    latin: String,
    pub segmentos: Vec<Segmento>,
    pub actual: usize,
}

impl Japones {
    pub fn vacio(&self) -> bool {
        self.kana.is_empty() && self.latin.is_empty()
    }

    pub fn convirtiendo(&self) -> bool {
        !self.segmentos.is_empty()
    }

    pub fn preedicion(&self) -> String {
        if !self.convirtiendo() {
            return [self.kana.as_str(), self.latin.as_str()].concat();
        }
        let mut t = String::new();
        for (i, s) in self.segmentos.iter().enumerate() {
            let c = s.candidatas.get(s.elegida).map_or("", String::as_str);
            if i == self.actual {
                t.push('［');
                t.push_str(c);
                t.push('］');
            } else {
                t.push_str(c);
            }
        }
        t
    }

    pub fn tecla(&mut self, c: char) {
        if self.kana.chars().count() >= MAXIMO {
            return;
        }
        self.latin.push(c.to_ascii_lowercase());
        self.avanzar(false);
    }

    /// Pasa a kana lo que ya se puede; con `todo`, sin esperar más letras.
    fn avanzar(&mut self, todo: bool) {
        while !self.latin.is_empty() {
            if !todo && alarga(&self.latin) {
                return;
            }
            if let Some((sale, queda)) = exacta(&self.latin) {
                self.kana.push_str(sale);
                self.latin = String::from(queda);
                if todo && !queda.is_empty() && exacta(queda).is_none() {
                    break;
                }
                continue;
            }
            // Lo más largo del principio que sí es algo; si nada, la letra tal cual.
            let largo = (1..self.latin.len()).rev().find(|&n| self.latin.get(..n).is_some_and(|p| exacta(p).is_some()));
            match largo.and_then(|n| Some((n, exacta(self.latin.get(..n)?)?))) {
                Some((n, (sale, queda))) => {
                    self.kana.push_str(sale);
                    self.latin.replace_range(..n, queda);
                }
                None => {
                    let primera = self.latin.remove(0);
                    self.kana.push(primera);
                }
            }
        }
    }

    pub fn convertir(&mut self) {
        if self.convirtiendo() {
            return self.otra(1);
        }
        self.avanzar(true);
        let mut desde = 0;
        for (hasta, _) in DICCIONARIO.dividir(&self.kana) {
            let Some(lectura) = self.kana.get(desde..hasta) else { break };
            desde = hasta;
            let mut candidatas: Vec<String> = DICCIONARIO.buscar(lectura).iter().map(|c| String::from(c.1)).collect();
            for extra in [String::from(lectura), katakana(lectura)] {
                if !candidatas.contains(&extra) {
                    candidatas.push(extra);
                }
            }
            self.segmentos.push(Segmento { candidatas, elegida: 0 });
        }
        self.actual = 0;
    }

    pub fn otra(&mut self, pasos: isize) {
        if let Some(s) = self.segmentos.get_mut(self.actual) {
            let n = s.candidatas.len().max(1) as isize;
            s.elegida = (s.elegida as isize + pasos).rem_euclid(n) as usize;
        }
    }

    pub fn mover(&mut self, pasos: isize) {
        let n = self.segmentos.len().max(1) as isize;
        self.actual = (self.actual as isize + pasos).rem_euclid(n) as usize;
    }

    pub fn borrar(&mut self) {
        if self.convirtiendo() {
            self.segmentos.clear();
        } else if self.latin.pop().is_none() {
            self.kana.pop();
        }
    }

    pub fn cerrar(&mut self) -> String {
        let t: String = if self.convirtiendo() {
            self.segmentos.iter().filter_map(|s| s.candidatas.get(s.elegida).map(String::as_str)).collect()
        } else {
            self.avanzar(true);
            core::mem::take(&mut self.kana)
        };
        *self = Japones::default();
        t
    }

    /// Escape: de la conversión se vuelve al kana; del kana, a nada.
    pub fn deshacer(&mut self) {
        if self.convirtiendo() {
            self.segmentos.clear();
        } else {
            *self = Japones::default();
        }
    }
}
