//! SUSTITUTO mínimo de la rejilla de terminal, con la forma del contrato, para
//! que compile quien la muestra mientras otra parte escribe la definitiva. No
//! entiende colores ni posicionamiento: descarta las secuencias `ESC [`.

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;

const HISTORIA: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Celda {
    pub c: char,
    pub frente: u32,
    pub fondo: u32,
}

const VACIA: Celda = Celda { c: ' ', frente: 0xffc0_caf5, fondo: 0xff1a_1b26 };

pub struct Rejilla {
    columnas: u32,
    filas: u32,
    /// Los últimos `filas` renglones son la pantalla; los de antes, lo pasado.
    renglones: VecDeque<Vec<Celda>>,
    x: u32,
    y: u32,
    atras: usize,
    /// 0 nada, 1 tras `ESC`, 2 dentro de `ESC [`.
    secuencia: u8,
}

impl Rejilla {
    pub fn nueva(columnas: u32, filas: u32) -> Rejilla {
        let (columnas, filas) = (columnas.max(1), filas.max(1));
        let renglones = (0..filas).map(|_| vec![VACIA; columnas as usize]).collect();
        Rejilla { columnas, filas, renglones, x: 0, y: 0, atras: 0, secuencia: 0 }
    }

    pub fn escribir(&mut self, texto: &str) {
        for c in texto.chars() {
            match (self.secuencia, c) {
                (1, '[') => self.secuencia = 2,
                (1, _) => self.secuencia = 0,
                (2, '\x40'..='\x7e') => self.secuencia = 0,
                (2, _) => {}
                (_, '\x1b') => self.secuencia = 1,
                (_, '\r') => self.x = 0,
                (_, '\n') => self.bajar(),
                (_, '\t') => self.x = ((self.x / 8 + 1) * 8).min(self.columnas - 1),
                (_, '\x08') => self.x = self.x.saturating_sub(1),
                (_, c) if !c.is_control() => {
                    if self.x >= self.columnas {
                        self.bajar();
                    }
                    let i = self.renglones.len() - self.filas as usize + self.y as usize;
                    self.renglones[i][self.x as usize].c = c;
                    self.x += 1;
                }
                _ => {}
            }
        }
    }

    fn bajar(&mut self) {
        self.x = 0;
        if self.y + 1 < self.filas {
            self.y += 1;
            return;
        }
        self.renglones.push_back(vec![VACIA; self.columnas as usize]);
        if self.atras > 0 {
            self.atras += 1;
        }
        while self.renglones.len() > HISTORIA + self.filas as usize {
            self.renglones.pop_front();
        }
        self.atras = self.atras.min(self.renglones.len() - self.filas as usize);
    }

    pub fn cambiar_tamano(&mut self, columnas: u32, filas: u32) {
        let (columnas, filas) = (columnas.max(1), filas.max(1));
        for r in &mut self.renglones {
            r.resize(columnas as usize, VACIA);
        }
        let cursor = self.renglones.len() - self.filas as usize + self.y as usize;
        self.renglones.truncate(cursor + 1);
        while self.renglones.len() < filas as usize {
            self.renglones.push_back(vec![VACIA; columnas as usize]);
        }
        (self.columnas, self.filas) = (columnas, filas);
        self.y = cursor.saturating_sub(self.renglones.len() - filas as usize) as u32;
        self.x = self.x.min(columnas - 1);
        self.atras = 0;
    }

    pub fn celda(&self, columna: u32, fila: u32) -> Celda {
        let i = self.renglones.len() - self.filas as usize - self.atras + fila as usize;
        self.renglones.get(i).and_then(|r| r.get(columna as usize)).copied().unwrap_or(VACIA)
    }

    pub fn cursor(&self) -> Option<(u32, u32)> {
        (self.atras == 0).then(|| (self.x.min(self.columnas - 1), self.y))
    }

    /// Positivo: hacia lo pasado.
    pub fn desplazar(&mut self, renglones: i32) {
        let tope = (self.renglones.len() - self.filas as usize) as i64;
        self.atras = (self.atras as i64 + i64::from(renglones)).clamp(0, tope) as usize;
    }
}
