//! La terminal: quien la muestra (la consola de `sistema` o una ventana del
//! escritorio) y el programa que corre en ella hablan por un canal.
//!
//! Del programa a la terminal van mensajes con texto UTF-8. Se entienden
//! `\r`, `\n` (baja y vuelve al inicio), `\t`, `\x08` (una columna atrás, sin
//! borrar) y las secuencias `ESC [` … `m` (colores 0, 1, 7, 27, 30–37, 39,
//! 40–47, 49, 90–97, 100–107), `f;cH` (desde 1), `nA` `nB` `nC` `nD`, `J` y
//! `2J` (`2J` también lleva al inicio), `K` (hasta el fin del renglón),
//! `?25l` y `?25h` (cursor). De la terminal al programa van `Entrada`.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use biblioteca::interfaz::{Instante, PLAZO_INFINITO};
use biblioteca::{Canal, Error};

use crate::codec::{Escritor, Lector};

/// Códigos de uso HID (página de teclado) de las teclas sin carácter.
pub mod tecla {
    pub const ENTRAR: u16 = 0x28;
    pub const ESCAPE: u16 = 0x29;
    pub const RETROCESO: u16 = 0x2a;
    pub const TABULADOR: u16 = 0x2b;
    pub const F1: u16 = 0x3a;
    pub const INSERTAR: u16 = 0x49;
    pub const INICIO: u16 = 0x4a;
    pub const RE_PAG: u16 = 0x4b;
    pub const SUPRIMIR: u16 = 0x4c;
    pub const FIN: u16 = 0x4d;
    pub const AV_PAG: u16 = 0x4e;
    pub const DERECHA: u16 = 0x4f;
    pub const IZQUIERDA: u16 = 0x50;
    pub const ABAJO: u16 = 0x51;
    pub const ARRIBA: u16 = 0x52;
    pub const ENTRAR_NUM: u16 = 0x58;
}

/// Una tecla presionada o repetida, ya traducida con la distribución elegida.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tecla {
    /// Código de uso HID (`usb::pagina::TECLADO`).
    pub codigo: u16,
    /// El carácter que escribe, si escribe alguno (sin `ctrl` ni `alt`).
    pub caracter: Option<char>,
    pub ctrl: bool,
    pub alt: bool,
    pub mayus: bool,
    /// La tecla con el logotipo.
    pub superior: bool,
    /// `false` al soltarla (las terminales no reciben estas).
    pub presionada: bool,
}

impl Tecla {
    pub fn escribir(&self, e: &mut Escritor) {
        let b = [self.ctrl, self.alt, self.mayus, self.superior, self.presionada];
        let banderas = b.iter().enumerate().fold(0u32, |a, (i, v)| a | u32::from(*v) << i);
        e.u32(u32::from(self.codigo)).u32(self.caracter.map_or(0, u32::from)).u32(banderas);
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Tecla, Error> {
        let (codigo, c, b) = (l.u32()?, l.u32()?, l.u32()?);
        Ok(Tecla {
            codigo: codigo as u16,
            caracter: if c == 0 { None } else { char::from_u32(c) },
            ctrl: b & 1 != 0,
            alt: b & 2 != 0,
            mayus: b & 4 != 0,
            superior: b & 8 != 0,
            presionada: b & 16 != 0,
        })
    }

    pub fn es_entrar(&self) -> bool {
        matches!(self.codigo, tecla::ENTRAR | tecla::ENTRAR_NUM)
    }

    /// `ctrl` y esa letra.
    pub fn es_ctrl(&self, letra: char) -> bool {
        self.ctrl && !self.alt && self.caracter.is_some_and(|c| c.eq_ignore_ascii_case(&letra))
    }
}

/// Lo que la terminal le manda al programa.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entrada {
    Tecla(Tecla),
    /// Columnas y filas. Es siempre el primer mensaje, y otra vez si cambia.
    Tamano(u32, u32),
}

impl Entrada {
    pub fn bytes(&self) -> Vec<u8> {
        let mut e = Escritor::default();
        match self {
            Entrada::Tecla(t) => {
                e.u32(1);
                t.escribir(&mut e);
            }
            Entrada::Tamano(c, f) => {
                e.u32(2).u32(*c).u32(*f);
            }
        }
        e.0
    }

    pub fn leer(datos: &[u8]) -> Result<Entrada, Error> {
        let mut l = Lector(datos);
        match l.u32()? {
            1 => Ok(Entrada::Tecla(Tecla::leer(&mut l)?)),
            2 => Ok(Entrada::Tamano(l.u32()?, l.u32()?)),
            _ => Err(Error::FormatoInvalido),
        }
    }
}

/// El lado del programa. Al cerrarse la terminal, leer da `ParCerrado`.
#[derive(Debug)]
pub struct Terminal {
    canal: Canal,
    tamano: Cell<(u32, u32)>,
    historia: RefCell<Vec<String>>,
}

impl Terminal {
    pub fn nueva(canal: Canal) -> Terminal {
        Terminal { canal, tamano: Cell::new((80, 25)), historia: RefCell::new(Vec::new()) }
    }

    pub fn canal(&self) -> &Canal {
        &self.canal
    }

    /// Columnas y filas (lo último que se leyó de la terminal).
    pub fn tamano(&self) -> (u32, u32) {
        self.tamano.get()
    }

    pub fn escribir(&self, texto: &str) {
        let mut resto = texto;
        while !resto.is_empty() {
            let mut n = resto.len().min(32 * 1024);
            while !resto.is_char_boundary(n) {
                n -= 1;
            }
            let (parte, otra) = resto.split_at(n);
            // Una terminal cerrada se nota al leer.
            if self.canal.escribir(parte.as_bytes()).is_err() {
                return;
            }
            resto = otra;
        }
    }

    pub fn leer(&self, plazo: Instante) -> Result<Entrada, Error> {
        let e = Entrada::leer(&self.canal.esperar_mensaje(plazo)?.datos)?;
        if let Entrada::Tamano(c, f) = e {
            self.tamano.set((c.max(1), f.max(1)));
        }
        Ok(e)
    }

    pub fn leer_tecla(&self) -> Result<Tecla, Error> {
        loop {
            if let Entrada::Tecla(t) = self.leer(PLAZO_INFINITO)?
                && t.presionada
            {
                return Ok(t);
            }
        }
    }

    /// Lee un renglón tras escribir `pregunta`, con edición, historia
    /// (arriba y abajo) y sin mostrarlo si es `oculto`. `None` con ctrl+C, o
    /// con ctrl+D en un renglón vacío.
    pub fn leer_linea(&self, pregunta: &str, oculto: bool) -> Result<Option<String>, Error> {
        self.escribir(pregunta);
        // Lo oculto son claves: con sitio de sobra, el renglón no se copia al
        // crecer, y al entregarlo se borra.
        let mut linea: Vec<char> = Vec::with_capacity(if oculto { 1024 } else { 0 });
        let mut pos = 0usize;
        let historia = self.historia.borrow().clone();
        let mut en = historia.len();
        // Se reescribe desde donde estaba el cursor hasta el final. `antes` es
        // la columna, contada en caracteres del renglón, del cursor a la vista.
        let pintar = |linea: &[char], antes: usize, pos: usize, borrar: usize| {
            if oculto {
                return;
            }
            let mut s = String::new();
            (0..antes).for_each(|_| s.push('\x08'));
            s.extend(linea.iter());
            (0..borrar).for_each(|_| s.push(' '));
            (0..linea.len() + borrar - pos).for_each(|_| s.push('\x08'));
            self.escribir(&s);
        };
        loop {
            let t = self.leer_tecla()?;
            let (antes, largo) = (pos, linea.len());
            if t.es_entrar() {
                self.escribir("\n");
                let mut texto = String::with_capacity(linea.iter().map(|c| c.len_utf8()).sum());
                texto.extend(linea.iter());
                if oculto {
                    borrar_clave(&mut linea);
                }
                if !oculto && !texto.trim().is_empty() && historia.last() != Some(&texto) {
                    self.historia.borrow_mut().push(texto.clone());
                }
                return Ok(Some(texto));
            } else if t.es_ctrl('c') || (t.es_ctrl('d') && linea.is_empty()) {
                self.escribir("\n");
                if oculto {
                    borrar_clave(&mut linea);
                }
                return Ok(None);
            } else if t.es_ctrl('u') {
                linea.clear();
                pos = 0;
            } else if t.codigo == tecla::RETROCESO && pos > 0 {
                pos -= 1;
                linea.remove(pos);
            } else if t.codigo == tecla::SUPRIMIR && pos < linea.len() {
                linea.remove(pos);
            } else if t.codigo == tecla::IZQUIERDA {
                pos = pos.saturating_sub(1);
            } else if t.codigo == tecla::DERECHA {
                pos = (pos + 1).min(linea.len());
            } else if t.codigo == tecla::INICIO || t.es_ctrl('a') {
                pos = 0;
            } else if t.codigo == tecla::FIN || t.es_ctrl('e') {
                pos = linea.len();
            } else if (t.codigo == tecla::ARRIBA || t.codigo == tecla::ABAJO) && !oculto {
                en = if t.codigo == tecla::ARRIBA { en.saturating_sub(1) } else { (en + 1).min(historia.len()) };
                linea = historia.get(en).map(|h| h.chars().collect()).unwrap_or_default();
                pos = linea.len();
            } else if let (Some(c), false, false) = (t.caracter, t.ctrl, t.alt)
                && !c.is_control()
                && (!oculto || linea.len() < linea.capacity())
            {
                linea.insert(pos, c);
                pos += 1;
            } else {
                continue;
            }
            pintar(&linea, antes, pos, largo.saturating_sub(linea.len()));
        }
    }
}

/// Pone en cero lo que guardó una clave antes de soltar su memoria.
fn borrar_clave(linea: &mut Vec<char>) {
    for c in linea.iter_mut() {
        // SEGURIDAD: `c` es una referencia válida y exclusiva; la escritura
        // volátil impide que se omita por no leerse después.
        unsafe { core::ptr::write_volatile(c, '\0') };
    }
    linea.clear();
}
