//! Lo mínimo del informe de `inicio` (`usuario/inicio/src/informe.rs`) que usa
//! la sección de pruebas de NTFS, para correrla en la computadora con Arch.

use std::fmt;

use biblioteca::Error;

#[derive(Debug)]
pub struct Falla {
    texto: String,
    error: Option<Error>,
}

impl Falla {
    pub fn texto(texto: impl Into<String>) -> Falla {
        Falla { texto: texto.into(), error: None }
    }

    pub fn con_error(texto: impl Into<String>, error: Error) -> Falla {
        Falla { texto: texto.into(), error: Some(error) }
    }
}

impl fmt::Display for Falla {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.error {
            Some(e) if self.texto.is_empty() => write!(f, "{:?} ({})", e, e.nombre()),
            Some(e) => write!(f, "{}: {:?} ({})", self.texto, e, e.nombre()),
            None => f.write_str(&self.texto),
        }
    }
}

pub type R = Result<String, Falla>;

pub fn dice(que: impl fmt::Display, medido: impl fmt::Display) -> String {
    format!("{} → {}", que, medido)
}

pub fn exigir(condicion: bool, texto: impl FnOnce() -> String) -> Result<(), Falla> {
    if condicion { Ok(()) } else { Err(Falla::texto(texto())) }
}

#[derive(Default)]
pub struct Informe {
    pub bien: u32,
    pub mal: u32,
}

impl Informe {
    pub fn seccion(&mut self, titulo: &str) {
        println!("== {}", titulo);
    }

    pub fn probar(&mut self, nombre: &str, prueba: impl FnOnce() -> R) {
        self.probar_con(nombre, |_| prueba());
    }

    pub fn probar_con(&mut self, nombre: &str, prueba: impl FnOnce(&mut Vec<String>) -> R) {
        let mut detalle = Vec::new();
        match prueba(&mut detalle) {
            Ok(m) => {
                self.bien += 1;
                println!("   bien  {} — {}", nombre, m);
            }
            Err(f) => {
                self.mal += 1;
                println!("   MAL   {} — {}", nombre, f);
                for d in detalle {
                    println!("         {}", d);
                }
            }
        }
    }
}
