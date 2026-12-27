//! Chino: pinyin (simplificado) y zhuyin (tradicional, disposición estándar).
//! Las candidatas son primero la frase entera y después las palabras del
//! principio; al elegir una de estas queda pendiente el resto.

use alloc::string::String;
use alloc::vec::Vec;

use super::diccionario::Diccionario;

const PINYIN: Diccionario = Diccionario(include_bytes!("../../datos/pinyin.nvd"));
const ZHUYIN: Diccionario = Diccionario(include_bytes!("../../datos/zhuyin.nvd"));
/// Bytes de entrada como mucho.
const MAXIMO: usize = 120;
/// Candidatas como mucho.
const TOPE: usize = 90;

/// Disposición estándar (Daqian): qué símbolo da cada tecla del teclado de EE. UU.
const TECLAS_ZHUYIN: &str = "1qaz2wsxedcrfv5tgbyhnujm8ik,9ol.0p;/-3467";
const SIMBOLOS_ZHUYIN: &str = "ㄅㄆㄇㄈㄉㄊㄋㄌㄍㄎㄏㄐㄑㄒㄓㄔㄕㄖㄗㄘㄙㄧㄨㄩㄚㄛㄜㄝㄞㄟㄠㄡㄢㄣㄤㄥㄦˇˋˊ˙";

fn es_tono(c: char) -> bool {
    matches!(c, 'ˇ' | 'ˋ' | 'ˊ' | '˙')
}

#[derive(Debug)]
pub struct Chino {
    zhuyin: bool,
    entrada: String,
    /// (bytes de `entrada` que consume, texto).
    pub candidatas: Vec<(usize, String)>,
    pub elegida: usize,
    /// En zhuyin, la última sílaba ya acabó (el espacio es el primer tono).
    cerrada: bool,
}

impl Chino {
    pub fn nuevo(zhuyin: bool) -> Chino {
        Chino { zhuyin, entrada: String::new(), candidatas: Vec::new(), elegida: 0, cerrada: false }
    }

    fn diccionario(&self) -> Diccionario {
        if self.zhuyin { ZHUYIN } else { PINYIN }
    }

    pub fn es_zhuyin(&self) -> bool {
        self.zhuyin
    }

    pub fn cerrada(&self) -> bool {
        self.cerrada
    }

    pub fn vacio(&self) -> bool {
        self.entrada.is_empty()
    }

    pub fn preedicion(&self) -> String {
        self.entrada.clone()
    }

    /// `false` si el método no usa esa tecla.
    pub fn tecla(&mut self, c: char) -> bool {
        let c = if self.zhuyin {
            let i = TECLAS_ZHUYIN.chars().position(|x| x == c);
            match i.and_then(|i| SIMBOLOS_ZHUYIN.chars().nth(i)) {
                Some(s) => s,
                None => return false,
            }
        } else if c.is_ascii_alphabetic() || (c == '\'' && !self.entrada.is_empty()) {
            c.to_ascii_lowercase()
        } else {
            return false;
        };
        if self.entrada.len() < MAXIMO {
            self.entrada.push(c);
            self.cerrada = es_tono(c);
            self.buscar();
        }
        true
    }

    fn buscar(&mut self) {
        self.candidatas.clear();
        self.elegida = 0;
        let d = self.diccionario();
        let partes = d.dividir(&self.entrada);
        if partes.len() > 1 {
            let frase: String = partes.iter().map(|p| p.1.as_str()).filter(|t| *t != "'").collect();
            self.candidatas.push((self.entrada.len(), frase));
        }
        let fines: Vec<usize> = self.entrada.char_indices().map(|c| c.0 + c.1.len_utf8()).collect();
        for &fin in fines.iter().rev() {
            let Some(clave) = self.entrada.get(..fin) else { continue };
            for (_, t) in d.buscar(clave) {
                if self.candidatas.len() >= TOPE {
                    return;
                }
                self.candidatas.push((fin, String::from(t)));
            }
        }
    }

    /// El espacio: en zhuyin primero acaba la sílaba; `true` si hay que elegir.
    pub fn espacio(&mut self) -> bool {
        if self.zhuyin && !self.cerrada {
            self.cerrada = true;
            return false;
        }
        true
    }

    pub fn otra(&mut self, pasos: isize) {
        let n = self.candidatas.len().max(1) as isize;
        self.elegida = (self.elegida as isize + pasos).rem_euclid(n) as usize;
    }

    /// Escribe la candidata `i` y deja lo que no consumió.
    pub fn elegir(&mut self, i: usize) -> String {
        let Some((largo, texto)) = self.candidatas.get(i).cloned() else { return String::new() };
        self.entrada.replace_range(..largo.min(self.entrada.len()), "");
        if self.entrada.starts_with('\'') {
            self.entrada.remove(0);
        }
        self.buscar();
        texto
    }

    pub fn borrar(&mut self) {
        self.entrada.pop();
        self.cerrada = false;
        self.buscar();
    }

    /// Lo escrito tal cual.
    pub fn cerrar(&mut self) -> String {
        self.candidatas.clear();
        self.elegida = 0;
        core::mem::take(&mut self.entrada)
    }
}
