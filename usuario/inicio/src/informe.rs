//! Resultado de cada prueba: lo medido si salió bien, o la falla con el error
//! exacto del núcleo y su nombre. Además el informe que cuenta y resume todo.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use biblioteca as nv;
use nv::Error;
use nv::canal::ErrorEnvio;
use nv::consola::color;
use nv::llamada::ErrorBufer;
use nv::tiempo::Instante;
use nv::{print, println};

/// Por qué falló una prueba: un texto propio, un error del núcleo, o los dos.
#[derive(Debug)]
pub struct Falla {
    texto: String,
    error: Option<Error>,
}

impl Falla {
    /// Una falla de lógica (el núcleo respondió bien pero no lo esperado).
    pub fn texto(texto: impl Into<String>) -> Falla {
        Falla {
            texto: texto.into(),
            error: None,
        }
    }

    /// Una llamada que devolvió un error.
    pub fn con_error(texto: impl Into<String>, error: Error) -> Falla {
        Falla {
            texto: texto.into(),
            error: Some(error),
        }
    }

    /// El texto propio de la falla, sin el error del núcleo.
    pub fn descripcion(&self) -> &str {
        &self.texto
    }

    /// El error del núcleo, si lo hubo.
    pub fn error(&self) -> Option<Error> {
        self.error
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

/// Resultado de una prueba: qué hizo y lo medido, o la falla.
pub type R = Result<String, Falla>;

/// Agrega a un error del núcleo el nombre de la llamada que lo devolvió.
pub trait Con<T> {
    fn en(self, que: &str) -> Result<T, Falla>;
}

impl<T> Con<T> for Result<T, Error> {
    fn en(self, que: &str) -> Result<T, Falla> {
        self.map_err(|e| Falla::con_error(que, e))
    }
}

impl<T> Con<T> for Result<T, ErrorBufer> {
    fn en(self, que: &str) -> Result<T, Falla> {
        self.map_err(|e| Falla::con_error(que, e.error))
    }
}

impl<T> Con<T> for Result<T, ErrorEnvio> {
    fn en(self, que: &str) -> Result<T, Falla> {
        self.map_err(|e| Falla::con_error(que, e.error))
    }
}

/// Une lo que hizo la prueba con lo que midió.
pub fn dice(que: impl fmt::Display, medido: impl fmt::Display) -> String {
    format!("{} → {}", que, medido)
}

/// Falla con el texto dado si la condición no se cumple.
pub fn exigir(condicion: bool, texto: impl FnOnce() -> String) -> Result<(), Falla> {
    if condicion {
        Ok(())
    } else {
        Err(Falla::texto(texto()))
    }
}

/// Cuenta de pruebas y su resumen final.
pub struct Informe {
    bien: u32,
    mal: u32,
    sin_soporte: u32,
    fallos: Vec<String>,
    no_soportadas: Vec<String>,
}

impl Informe {
    pub fn nuevo() -> Informe {
        Informe {
            bien: 0,
            mal: 0,
            sin_soporte: 0,
            fallos: Vec::new(),
            no_soportadas: Vec::new(),
        }
    }

    /// Título de un grupo de pruebas.
    pub fn seccion(&mut self, titulo: &str) {
        println!();
        println!("{}== {} =={}", color::CIAN_VIVO, titulo, color::REINICIAR);
    }

    /// Corre una prueba y escribe su línea: nombre, qué hizo, lo medido y
    /// `bien` o el error exacto. Nunca se detiene en un fallo.
    pub fn probar(&mut self, nombre: &str, prueba: impl FnOnce() -> R) {
        self.probar_con(nombre, |_| prueba());
    }

    /// Como `probar`, y la prueba puede dejar líneas de detalle que se
    /// escriben debajo de su resultado.
    pub fn probar_con(&mut self, nombre: &str, prueba: impl FnOnce(&mut Vec<String>) -> R) {
        // El nombre sale antes de correr la prueba: si el núcleo la deja
        // colgada, en pantalla queda dicho cuál fue.
        print!("{}{}{} · ", color::BLANCO_VIVO, nombre, color::REINICIAR);
        let inicio = Instante::ahora();
        let mut detalle: Vec<String> = Vec::new();
        let resultado = prueba(&mut detalle);
        let duracion = inicio.transcurrido();
        match resultado {
            Ok(texto) => {
                println!(
                    "{} · {}bien{} {}({}){}",
                    texto,
                    color::VERDE_VIVO,
                    color::REINICIAR,
                    color::GRIS,
                    duracion,
                    color::REINICIAR
                );
                self.bien += 1;
            }
            Err(falla) if falla.error() == Some(Error::NoSoportado) => {
                println!(
                    "{}no soportado: {}{}",
                    color::AMARILLO_VIVO,
                    falla,
                    color::REINICIAR
                );
                self.sin_soporte += 1;
                self.no_soportadas.push(format!("{}: {}", nombre, falla));
            }
            Err(falla) => {
                println!("{}FALLO: {}{}", color::ROJO_VIVO, falla, color::REINICIAR);
                self.mal += 1;
                self.fallos.push(format!("{}: {}", nombre, falla));
            }
        }
        for linea in detalle {
            println!("    {}{}{}", color::GRIS, linea, color::REINICIAR);
        }
    }

    pub fn bien(&self) -> u32 {
        self.bien
    }

    pub fn mal(&self) -> u32 {
        self.mal
    }

    pub fn sin_soporte(&self) -> u32 {
        self.sin_soporte
    }

    pub fn total(&self) -> u32 {
        self.bien + self.mal + self.sin_soporte
    }

    /// Cuántas salieron bien y cuáles fallaron.
    pub fn resumen(&self) {
        println!();
        println!("{}== resumen =={}", color::CIAN_VIVO, color::REINICIAR);
        println!(
            "{} pruebas: {}{} bien{}, {}{} con fallo{}, {}{} no soportadas{}",
            self.total(),
            color::VERDE_VIVO,
            self.bien,
            color::REINICIAR,
            if self.mal == 0 {
                color::VERDE_VIVO
            } else {
                color::ROJO_VIVO
            },
            self.mal,
            color::REINICIAR,
            color::AMARILLO_VIVO,
            self.sin_soporte,
            color::REINICIAR
        );
        for fallo in &self.fallos {
            println!("  {}FALLO{} {}", color::ROJO_VIVO, color::REINICIAR, fallo);
        }
        for fallo in &self.no_soportadas {
            println!(
                "  {}NO SOPORTADO{} {}",
                color::AMARILLO_VIVO,
                color::REINICIAR,
                fallo
            );
        }
    }
}
