//! La consola de texto: el renglón que se le pide a la persona antes de entrar
//! y la terminal del programa que corre en primer plano.

use alloc::string::String;
use alloc::vec::Vec;

use entorno::Tecla;
use entorno::terminal::{Entrada, tecla};
use nv::Canal;
use nv::{print, println};

use biblioteca as nv;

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
        let r = Renglon { pregunta, texto: Vec::new(), oculto };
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
            return Hecho::Listo(core::mem::take(&mut self.texto).into_iter().collect());
        }
        if t.es_ctrl('c') {
            println!();
            self.texto.fill('\0');
            self.texto.clear();
            return Hecho::Cancelado;
        }
        if t.codigo == tecla::RETROCESO {
            if self.texto.pop().is_some() && !self.oculto {
                print!("\x08 \x08");
            }
        } else if let (Some(c), false, false) = (t.caracter, t.ctrl, t.alt)
            && !c.is_control()
            && self.texto.len() < 256
        {
            self.texto.push(c);
            if !self.oculto {
                print!("{}", c);
            }
        }
        Hecho::Sigue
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
}

impl Terminal {
    pub fn nueva(canal: Canal, clave: u64) -> Terminal {
        let t = Terminal { canal, clave, pendiente: Vec::new() };
        // Es siempre el primer mensaje.
        let _ = t.canal.escribir(&tamano().bytes());
        t
    }

    pub fn enviar(&mut self, e: Entrada) {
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

    /// Escribe lo que haya; `false` si el otro lado se cerró.
    pub fn mostrar(&self) -> bool {
        // Con tope por vuelta: un programa que no para de escribir no puede
        // dejar sin atender el teclado.
        for _ in 0..64 {
            match self.canal.leer() {
                Ok(m) => {
                    // Un error de la consola no se puede decir en la consola.
                    let _ = nv::consola::escribir(&String::from_utf8_lossy(&m.datos));
                }
                Err(nv::Error::DebeEsperar) => return true,
                Err(_) => return false,
            }
        }
        true
    }

    /// Las órdenes de `sistema.al_entrar`, como si se teclearan.
    pub fn teclear(&mut self, ordenes: &str) {
        for orden in ordenes.split(';').map(str::trim).filter(|o| !o.is_empty()) {
            for c in orden.chars() {
                self.enviar(Entrada::Tecla(Tecla { caracter: Some(c), presionada: true, ..Tecla::default() }));
            }
            self.enviar(Entrada::Tecla(Tecla { codigo: tecla::ENTRAR, presionada: true, ..Tecla::default() }));
        }
    }
}

pub fn tamano() -> Entrada {
    let (c, f) = nv::consola::tamano().unwrap_or((80, 25));
    Entrada::Tamano(c, f)
}
