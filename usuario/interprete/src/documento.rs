//! El texto que edita `editar`: renglones, cursor y búsqueda.

use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug, Default)]
pub struct Documento {
    pub renglones: Vec<Vec<char>>,
    pub fila: usize,
    pub columna: usize,
    pub cambiado: bool,
}

impl Documento {
    pub fn de_texto(t: &str) -> Documento {
        let mut renglones: Vec<Vec<char>> = t.split('\n').map(|r| r.chars().collect()).collect();
        // El salto final no es un renglón más.
        if renglones.len() > 1 && renglones.last().is_some_and(Vec::is_empty) {
            renglones.pop();
        }
        Documento { renglones, fila: 0, columna: 0, cambiado: false }
    }

    pub fn texto(&self) -> String {
        let mut s = String::new();
        for (i, r) in self.renglones.iter().enumerate() {
            if i > 0 {
                s.push('\n');
            }
            s.extend(r.iter());
        }
        if !s.is_empty() {
            s.push('\n');
        }
        s
    }

    fn largo(&self) -> usize {
        self.renglones[self.fila].len()
    }

    pub fn insertar(&mut self, c: char) {
        self.renglones[self.fila].insert(self.columna, c);
        self.columna += 1;
        self.cambiado = true;
    }

    /// Parte el renglón y conserva la sangría.
    pub fn entrar(&mut self) {
        let resto = self.renglones[self.fila].split_off(self.columna);
        let sangria: Vec<char> = self.renglones[self.fila].iter().copied().take_while(|c| matches!(c, ' ' | '\t')).collect();
        self.columna = sangria.len();
        let mut nuevo = sangria;
        nuevo.extend(resto);
        self.fila += 1;
        self.renglones.insert(self.fila, nuevo);
        self.cambiado = true;
    }

    pub fn borrar_atras(&mut self) {
        if self.columna > 0 {
            self.columna -= 1;
            self.renglones[self.fila].remove(self.columna);
            self.cambiado = true;
        } else if self.fila > 0 {
            let r = self.renglones.remove(self.fila);
            self.fila -= 1;
            self.columna = self.largo();
            self.renglones[self.fila].extend(r);
            self.cambiado = true;
        }
    }

    pub fn borrar_adelante(&mut self) {
        if self.columna < self.largo() {
            self.renglones[self.fila].remove(self.columna);
            self.cambiado = true;
        } else if self.fila + 1 < self.renglones.len() {
            let r = self.renglones.remove(self.fila + 1);
            self.renglones[self.fila].extend(r);
            self.cambiado = true;
        }
    }

    /// Quita el renglón del cursor y lo devuelve.
    pub fn cortar(&mut self) -> Vec<char> {
        self.cambiado = true;
        self.columna = 0;
        if self.renglones.len() == 1 {
            return core::mem::take(&mut self.renglones[0]);
        }
        let r = self.renglones.remove(self.fila);
        self.fila = self.fila.min(self.renglones.len() - 1);
        r
    }

    /// Mete un renglón encima del cursor.
    pub fn pegar(&mut self, r: &[char]) {
        self.renglones.insert(self.fila, r.to_vec());
        self.fila += 1;
        self.columna = 0;
        self.cambiado = true;
    }

    pub fn ir(&mut self, fila: usize, columna: usize) {
        self.fila = fila.min(self.renglones.len() - 1);
        self.columna = columna.min(self.largo());
    }

    pub fn izquierda(&mut self) {
        if self.columna > 0 {
            self.columna -= 1;
        } else if self.fila > 0 {
            self.fila -= 1;
            self.columna = self.largo();
        }
    }

    pub fn derecha(&mut self) {
        if self.columna < self.largo() {
            self.columna += 1;
        } else if self.fila + 1 < self.renglones.len() {
            self.fila += 1;
            self.columna = 0;
        }
    }

    /// Lleva el cursor a la siguiente aparición, dando la vuelta.
    pub fn buscar(&mut self, que: &str) -> bool {
        let q: Vec<char> = que.chars().collect();
        if q.is_empty() {
            return false;
        }
        let n = self.renglones.len();
        for paso in 0..=n {
            let f = (self.fila + paso) % n;
            let desde = if paso == 0 { self.columna + 1 } else { 0 };
            let hallado = self.renglones[f].windows(q.len()).enumerate().skip(desde).find(|(_, v)| *v == q.as_slice());
            if let Some((c, _)) = hallado {
                (self.fila, self.columna) = (f, c);
                return true;
            }
        }
        false
    }
}
