//! La consola de texto: el renglón que se le pide a la persona antes de entrar
//! y la terminal del programa que corre en primer plano.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use dibujo::rejilla::Rejilla;

use entorno::Tecla;
use entorno::terminal::{Entrada, tecla};
use nv::Canal;
use nv::{print, println};

use biblioteca as nv;

const LARGO: usize = 256;
pub const LIMPIAR: &str = "\x1b[0m\x1b[2J\x1b[?25h";

pub enum Hecho {
    Sigue,
    Listo(String),
    Cancelado,
}

/// Un renglón a medio escribir.
#[derive(Default)]
pub struct Renglon {
    pregunta: String,
    texto: Vec<char>,
    oculto: bool,
}

impl Renglon {
    pub fn pedir(pregunta: String, oculto: bool) -> Renglon {
        // Con sitio de sobra, una clave no se copia al crecer el renglón.
        let r = Renglon { pregunta, texto: Vec::with_capacity(LARGO), oculto };
        r.pintar();
        r
    }

    /// Vuelve a escribirlo, tras algo que se mostró en medio.
    pub fn pintar(&self) {
        print!("{}", self.pregunta);
        if !self.oculto {
            for c in &self.texto {
                print!("{}", c);
            }
        }
    }

    pub fn tecla(&mut self, t: &Tecla) -> Hecho {
        if t.es_entrar() {
            println!();
            let mut texto = String::with_capacity(self.texto.iter().map(|c| c.len_utf8()).sum());
            texto.extend(self.texto.iter());
            self.olvidar();
            return Hecho::Listo(texto);
        }
        if t.es_ctrl('c') {
            println!();
            self.olvidar();
            return Hecho::Cancelado;
        }
        if t.codigo == tecla::RETROCESO {
            if self.texto.pop().is_some() && !self.oculto {
                print!("\x08 \x08");
            }
        } else if let (Some(c), false, false) = (t.caracter, t.ctrl, t.alt)
            && !c.is_control()
            && self.texto.len() < LARGO
        {
            self.texto.push(c);
            if !self.oculto {
                print!("{}", c);
            }
        }
        Hecho::Sigue
    }

    fn olvidar(&mut self) {
        for c in &mut self.texto {
            // SEGURIDAD: referencia válida y exclusiva; volátil para que no se
            // omita por no leerse después.
            unsafe { core::ptr::write_volatile(c, '\0') };
        }
        self.texto.clear();
    }
}

/// La terminal que `sistema` muestra en la consola: el extremo propio del canal
/// del programa en primer plano.
pub struct Terminal {
    pub canal: Canal,
    /// Clave con la que se observa en el puerto.
    pub clave: u64,
    /// Lo que todavía no cupo en el canal (`sistema.al_entrar`).
    pendiente: Vec<Entrada>,
    /// El emulador de la terminal: la consola del núcleo solo entiende unas
    /// pocas secuencias y recibe lo que él le repite.
    rejilla: RefCell<Rejilla>,
}

impl Terminal {
    pub fn nueva(canal: Canal, clave: u64) -> Terminal {
        let medida = tamano();
        let (columnas, filas) = match medida {
            Entrada::Tamano(c, f) => (c, f),
            _ => (80, 25),
        };
        let mut rejilla = Rejilla::nueva(columnas, filas);
        rejilla.con_espejo();
        let mut t = Terminal { canal, clave, pendiente: Vec::new(), rejilla: RefCell::new(rejilla) };
        // Es siempre el primer mensaje.
        t.enviar(medida);
        t
    }

    pub fn enviar(&mut self, e: Entrada) {
        if let Entrada::Tamano(c, f) = e {
            self.rejilla.borrow_mut().cambiar_tamano(c, f);
        }
        self.pendiente.push(e);
        self.vaciar();
    }

    pub fn hay_pendiente(&self) -> bool {
        !self.pendiente.is_empty()
    }

    pub fn vaciar(&mut self) {
        while let Some(e) = self.pendiente.first() {
            match self.canal.escribir(&e.bytes()) {
                Err(nv::Error::DebeEsperar) => return,
                _ => self.pendiente.remove(0),
            };
        }
    }

    /// El renglón de candidatas del método de entrada, sobre el último de la
    /// pantalla; `None` devuelve lo que había.
    pub fn candidatas(&self, renglon: Option<&str>) {
        let rejilla = self.rejilla.borrow();
        let (columnas, filas) = rejilla.tamano();
        let ultima = filas.saturating_sub(1);
        let texto = match renglon {
            Some(t) => {
                // Sin llenar el renglón: en la última celda la consola subiría.
                let corto: String = t.chars().take(columnas.saturating_sub(1) as usize / 2).collect();
                format!("\x1b7\x1b[{};1H\x1b[2K\x1b[7m{}\x1b[0m\x1b8", filas, corto)
            }
            None => format!("\x1b7\x1b[{};1H\x1b[2K{}\x1b8", filas, rejilla.texto(ultima, 0, columnas).trim_end()),
        };
        // Un error de la consola no se puede decir en la consola.
        let _ = nv::consola::escribir(&texto);
    }

    /// Escribe lo que haya; `false` si el otro lado se cerró.
    pub fn mostrar(&mut self) -> bool {
        // Con tope por vuelta: un programa que no para de escribir no puede
        // dejar sin atender el teclado.
        for _ in 0..64 {
            match self.canal.leer() {
                Ok(m) => {
                    let mut rejilla = self.rejilla.borrow_mut();
                    rejilla.escribir(&String::from_utf8_lossy(&m.datos));
                    // Un error de la consola no se puede decir en la consola.
                    let _ = nv::consola::escribir(&rejilla.tomar_espejo());
                    // Uno que pregunta sin leer no hace crecer la cola sin fin.
                    if self.pendiente.len() < 4096 {
                        self.pendiente.extend(rejilla.respuestas());
                    }
                    drop(rejilla);
                    self.vaciar();
                }
                Err(nv::Error::DebeEsperar) => return true,
                Err(_) => return false,
            }
        }
        true
    }
}

/// Dice qué distribución o método quedó puesto.
pub fn aviso_de_teclado(nombre: &str) {
    let _ = nv::consola::escribir(&format!("\x1b7\x1b[1;1H\x1b[7m teclado: {} \x1b[0m\x1b8", nombre));
}

pub fn tamano() -> Entrada {
    let (c, f) = nv::consola::tamano().unwrap_or((80, 25));
    Entrada::Tamano(c, f)
}
