//! El emulador de terminal que comparten quienes muestran una en una ventana:
//! entiende las secuencias que describe `entorno::terminal` y guarda los
//! renglones pasados.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// Un carácter a la vista, con sus colores ARGB ya resueltos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Celda {
    pub c: char,
    pub frente: u32,
    pub fondo: u32,
}

/// Renglones pasados que se conservan.
pub const RENGLONES_PASADOS: usize = 2000;
/// Lado máximo de la rejilla.
const LADO_MAXIMO: u32 = 1000;
/// Índice de «el color de siempre».
const PROPIO: u8 = 16;
const TABULADOR: u32 = 8;

/// Los 16 colores ANSI (los de la consola del núcleo).
const PALETA: [u32; 16] = [
    0xff00_0000, 0xffaa_0000, 0xff00_aa00, 0xffaa_5500, 0xff00_00aa, 0xffaa_00aa, 0xff00_aaaa, 0xffaa_aaaa,
    0xff55_5555, 0xffff_5555, 0xff55_ff55, 0xffff_ff55, 0xff55_55ff, 0xffff_55ff, 0xff55_ffff, 0xffff_ffff,
];

#[derive(Clone, Copy, Debug)]
struct Guardada {
    c: char,
    frente: u8,
    fondo: u8,
    invertida: bool,
}

const VACIA: Guardada = Guardada { c: ' ', frente: PROPIO, fondo: PROPIO, invertida: false };

#[derive(Clone, Debug)]
struct Renglon {
    celdas: Vec<Guardada>,
    /// Sigue al de arriba porque el texto no cupo en él.
    seguido: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Lectura {
    Normal,
    Escape,
    Secuencia,
}

#[derive(Debug)]
pub struct Rejilla {
    columnas: u32,
    filas: u32,
    pantalla: VecDeque<Renglon>,
    pasados: VecDeque<Renglon>,
    fila: u32,
    /// Vale `columnas` cuando el siguiente carácter baja de renglón.
    columna: u32,
    frente: u8,
    fondo: u8,
    negrita: bool,
    invertida: bool,
    sin_cursor: bool,
    lectura: Lectura,
    parametros: [u32; 16],
    cuantos: usize,
    privada: bool,
    /// Cuántos renglones hacia atrás se está mirando.
    atras: usize,
    propio_frente: u32,
    propio_fondo: u32,
}

impl Rejilla {
    pub fn nueva(columnas: u32, filas: u32) -> Rejilla {
        let (columnas, filas) = (columnas.clamp(1, LADO_MAXIMO), filas.clamp(1, LADO_MAXIMO));
        Rejilla {
            columnas,
            filas,
            pantalla: (0..filas).map(|_| renglon(columnas, VACIA)).collect(),
            pasados: VecDeque::new(),
            fila: 0,
            columna: 0,
            frente: PROPIO,
            fondo: PROPIO,
            negrita: false,
            invertida: false,
            sin_cursor: false,
            lectura: Lectura::Normal,
            parametros: [0; 16],
            cuantos: 0,
            privada: false,
            atras: 0,
            propio_frente: 0xffc0_caf5,
            propio_fondo: 0xff1a_1b26,
        }
    }

    /// Los colores de lo que no pide ninguno (los del tema).
    pub fn colores(&mut self, frente: u32, fondo: u32) {
        self.propio_frente = frente;
        self.propio_fondo = fondo;
    }

    pub fn tamano(&self) -> (u32, u32) {
        (self.columnas, self.filas)
    }

    /// Cuántos renglones hacia atrás se está mirando.
    pub fn atras(&self) -> usize {
        self.atras
    }

    pub fn escribir(&mut self, texto: &str) {
        for c in texto.chars() {
            self.caracter(c);
        }
    }

    pub fn cambiar_tamano(&mut self, columnas: u32, filas: u32) {
        let (columnas, filas) = (columnas.clamp(1, LADO_MAXIMO), filas.clamp(1, LADO_MAXIMO));
        for r in &mut self.pantalla {
            r.celdas.resize(columnas as usize, VACIA);
        }
        // Lo que ya no cabe arriba pasa a los renglones pasados; si sobra
        // lugar, vuelven de ellos.
        while self.pantalla.len() > filas as usize {
            if self.fila + 1 < self.pantalla.len() as u32 {
                self.pantalla.pop_back();
            } else if let Some(r) = self.pantalla.pop_front() {
                self.guardar(r);
                self.fila = self.fila.saturating_sub(1);
            }
        }
        while self.pantalla.len() < filas as usize {
            match self.pasados.pop_back() {
                Some(mut r) => {
                    r.celdas.resize(columnas as usize, VACIA);
                    self.pantalla.push_front(r);
                    self.fila += 1;
                }
                None => self.pantalla.push_back(renglon(columnas, VACIA)),
            }
        }
        self.columnas = columnas;
        self.filas = filas;
        self.fila = self.fila.min(filas - 1);
        self.columna = self.columna.min(columnas);
        self.atras = self.atras.min(self.pasados.len());
    }

    /// Mira `renglones` más atrás en lo ya pasado (negativo, hacia lo nuevo).
    pub fn desplazar(&mut self, renglones: i32) {
        let atras = self.atras as i64 + i64::from(renglones);
        self.atras = atras.clamp(0, self.pasados.len() as i64) as usize;
    }

    pub fn celda(&self, columna: u32, fila: u32) -> Celda {
        let n = fila as usize;
        let antes = self.atras;
        let r = if n < antes { self.pasados.get(self.pasados.len() - antes + n) } else { self.pantalla.get(n - antes) };
        let g = r.and_then(|r| r.celdas.get(columna as usize)).copied().unwrap_or(VACIA);
        let color = |indice: u8, propio: u32| PALETA.get(indice as usize).copied().unwrap_or(propio);
        let (mut frente, mut fondo) = (color(g.frente, self.propio_frente), color(g.fondo, self.propio_fondo));
        if g.invertida {
            core::mem::swap(&mut frente, &mut fondo);
        }
        Celda { c: g.c, frente, fondo }
    }

    /// Columna y fila del cursor a la vista.
    pub fn cursor(&self) -> Option<(u32, u32)> {
        let fila = self.fila as usize + self.atras;
        if self.sin_cursor || fila >= self.filas as usize {
            return None;
        }
        Some((self.columna.min(self.columnas - 1), fila as u32))
    }

    fn guardar(&mut self, r: Renglon) {
        self.pasados.push_back(r);
        if self.pasados.len() > RENGLONES_PASADOS {
            self.pasados.pop_front();
        }
    }

    fn hueco(&self) -> Guardada {
        Guardada { c: ' ', frente: self.frente, fondo: self.fondo, invertida: self.invertida }
    }

    fn bajar(&mut self, seguido: bool) {
        self.columna = 0;
        if self.fila + 1 < self.filas {
            self.fila += 1;
        } else if let Some(r) = self.pantalla.pop_front() {
            self.guardar(r);
            self.pantalla.push_back(renglon(self.columnas, self.hueco()));
            // Quien mira lo pasado sigue viendo lo mismo.
            if self.atras > 0 {
                self.atras = (self.atras + 1).min(self.pasados.len());
            }
        }
        self.pantalla[self.fila as usize].seguido = seguido;
    }

    fn poner(&mut self, c: char) {
        if self.columna >= self.columnas {
            self.bajar(true);
        }
        let frente = match self.frente {
            f @ 0..8 if self.negrita => f + 8,
            f => f,
        };
        let celda = Guardada { c, frente, fondo: self.fondo, invertida: self.invertida };
        self.pantalla[self.fila as usize].celdas[self.columna as usize] = celda;
        self.columna += 1;
    }

    fn caracter(&mut self, c: char) {
        match self.lectura {
            Lectura::Normal => match c {
                '\x1b' => self.lectura = Lectura::Escape,
                '\n' => self.bajar(false),
                '\r' => self.columna = 0,
                '\t' => {
                    let hasta = ((self.columna / TABULADOR + 1) * TABULADOR).min(self.columnas);
                    while self.columna < hasta {
                        self.poner(' ');
                    }
                }
                '\x08' => {
                    if self.columna > 0 {
                        self.columna -= 1;
                    } else if self.fila > 0 && self.pantalla[self.fila as usize].seguido {
                        // Quien edita un renglón largo vuelve al de arriba.
                        self.fila -= 1;
                        self.columna = self.columnas - 1;
                    }
                }
                c if c.is_control() => {}
                c => self.poner(c),
            },
            Lectura::Escape => {
                if c == '[' {
                    self.lectura = Lectura::Secuencia;
                    self.parametros = [0; 16];
                    self.cuantos = 0;
                    self.privada = false;
                } else {
                    self.lectura = Lectura::Normal;
                    self.caracter(c);
                }
            }
            Lectura::Secuencia => match c {
                '0'..='9' => {
                    self.cuantos = self.cuantos.max(1);
                    if let Some(p) = self.parametros.get_mut(self.cuantos - 1) {
                        *p = p.saturating_mul(10).saturating_add(c as u32 - '0' as u32).min(65535);
                    }
                }
                ';' => self.cuantos = self.cuantos.max(1).saturating_add(1),
                '?' => self.privada = true,
                _ => {
                    self.lectura = Lectura::Normal;
                    self.secuencia(c);
                }
            },
        }
    }

    fn secuencia(&mut self, orden: char) {
        let cuantos = self.cuantos.min(self.parametros.len());
        let primero = self.parametros[0];
        let veces = primero.max(1);
        if self.privada {
            if primero == 25 && (orden == 'h' || orden == 'l') {
                self.sin_cursor = orden == 'l';
            }
            return;
        }
        match orden {
            'm' => {
                for i in 0..cuantos.max(1) {
                    self.color(self.parametros[i]);
                }
            }
            'H' => {
                self.fila = (primero.max(1) - 1).min(self.filas - 1);
                self.columna = (self.parametros[1].max(1) - 1).min(self.columnas - 1);
            }
            'A' => self.fila = self.fila.saturating_sub(veces),
            'B' => self.fila = (self.fila + veces).min(self.filas - 1),
            'C' => self.columna = (self.columna + veces).min(self.columnas - 1),
            'D' => self.columna = self.columna.min(self.columnas - 1).saturating_sub(veces),
            'J' => {
                let desde = if primero == 2 {
                    self.fila = 0;
                    self.columna = 0;
                    (0, 0)
                } else {
                    (self.fila, self.columna)
                };
                let hueco = self.hueco();
                for f in desde.0..self.filas {
                    let c = if f == desde.0 { desde.1.min(self.columnas) } else { 0 };
                    self.pantalla[f as usize].celdas[c as usize..].fill(hueco);
                }
            }
            'K' => {
                let hueco = self.hueco();
                let c = self.columna.min(self.columnas) as usize;
                self.pantalla[self.fila as usize].celdas[c..].fill(hueco);
            }
            _ => {}
        }
    }

    fn color(&mut self, p: u32) {
        match p {
            0 => {
                (self.frente, self.fondo) = (PROPIO, PROPIO);
                (self.negrita, self.invertida) = (false, false);
            }
            1 => self.negrita = true,
            7 => self.invertida = true,
            27 => self.invertida = false,
            30..=37 => self.frente = (p - 30) as u8,
            39 => self.frente = PROPIO,
            40..=47 => self.fondo = (p - 40) as u8,
            49 => self.fondo = PROPIO,
            90..=97 => self.frente = (p - 90) as u8 + 8,
            100..=107 => self.fondo = (p - 100) as u8 + 8,
            _ => {}
        }
    }
}

fn renglon(columnas: u32, hueco: Guardada) -> Renglon {
    Renglon { celdas: alloc::vec![hueco; columnas as usize], seguido: false }
}
