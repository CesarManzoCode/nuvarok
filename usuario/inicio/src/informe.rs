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

use crate::guardar::Avance;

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
    /// El informe completo de la corrida en texto plano (sin colores): cada
    /// sección, cada prueba con su resultado y su detalle. Es lo que se guarda
    /// en la USB (`guardar.rs`).
    texto: String,
    /// Mientras está, cada prueba deja dicho en la USB que empieza; con él, desde
    /// dónde del texto se guarda.
    avance: Option<(Avance, usize)>,
}

impl Informe {
    pub fn nuevo() -> Informe {
        Informe {
            bien: 0,
            mal: 0,
            sin_soporte: 0,
            fallos: Vec::new(),
            no_soportadas: Vec::new(),
            texto: String::new(),
            avance: None,
        }
    }

    /// Desde aquí cada prueba guarda en la USB, antes de empezar, su nombre y
    /// lo hecho hasta ella.
    pub fn seguir_avance(&mut self, avance: Avance) {
        self.avance = Some((avance, self.texto.len()));
    }

    /// Deja de guardar el avance, diciendo en la USB que se llegó hasta aquí.
    pub fn terminar_avance(&mut self) {
        self.guardar_avance("terminó: el informe completo va en INFORME.TXT");
        self.avance = None;
    }

    fn guardar_avance(&mut self, estado: &str) {
        let Some((avance, desde)) = &self.avance else { return };
        if let Err(motivo) = avance.guardar(self.texto.get(*desde..).unwrap_or(""), estado) {
            // No se insiste: cada intento espera los plazos de la USB.
            self.avance = None;
            println!("{}el avance ya no se guarda en la USB: {}{}", color::ROJO_VIVO, motivo, color::REINICIAR);
            self.linea(&format!("el avance ya no se guarda en la USB: {}", motivo));
        }
    }

    /// Agrega una línea al texto plano del informe.
    pub fn linea(&mut self, linea: &str) {
        self.texto.push_str(linea);
        self.texto.push('\n');
    }

    /// Título de un grupo de pruebas.
    pub fn seccion(&mut self, titulo: &str) {
        println!();
        println!("{}== {} =={}", color::CIAN_VIVO, titulo, color::REINICIAR);
        self.linea("");
        self.linea(&format!("== {} ==", titulo));
    }

    /// Corre una prueba y escribe su línea: nombre, qué hizo, lo medido y
    /// `bien` o el error exacto. Nunca se detiene en un fallo.
    pub fn probar(&mut self, nombre: &str, prueba: impl FnOnce() -> R) {
        self.probar_con(nombre, |_| prueba());
    }

    /// Como `probar`, y la prueba puede dejar líneas de detalle que se
    /// escriben debajo de su resultado.
    pub fn probar_con(&mut self, nombre: &str, prueba: impl FnOnce(&mut Vec<String>) -> R) {
        self.guardar_avance(&format!("empezó y no se sabe que terminara: {}", nombre));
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
                self.texto.push_str(&format!("{} · {} · bien ({})\n", nombre, texto, duracion));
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
                self.texto.push_str(&format!("{} · no soportado: {}\n", nombre, falla));
            }
            Err(falla) => {
                println!("{}FALLO: {}{}", color::ROJO_VIVO, falla, color::REINICIAR);
                self.mal += 1;
                self.fallos.push(format!("{}: {}", nombre, falla));
                self.texto.push_str(&format!("{} · FALLO: {}\n", nombre, falla));
            }
        }
        for linea in detalle {
            println!("    {}{}{}", color::GRIS, linea, color::REINICIAR);
            self.texto.push_str(&format!("    {}\n", linea));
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

    /// El resumen en texto plano: cada falla, cada prueba no soportada y, al
    /// final, la línea de la cuenta total.
    pub fn texto_resumen(&self) -> String {
        let mut t = String::new();
        t.push_str("\n== resumen ==\n");
        for fallo in &self.fallos {
            t.push_str(&format!("  FALLO {}\n", fallo));
        }
        for fallo in &self.no_soportadas {
            t.push_str(&format!("  NO SOPORTADO {}\n", fallo));
        }
        t.push_str(&format!(
            "{} pruebas: {} bien, {} con fallo, {} no soportadas\n",
            self.total(),
            self.bien,
            self.mal,
            self.sin_soporte
        ));
        t
    }

    /// Todo lo que se guarda en la USB: el texto de la corrida, `adicional`
    /// (secciones que `inicio` agrega al final, como el registro del servicio
    /// USB) y el resumen, que termina con la cuenta total.
    pub fn contenido_guardable(&self, adicional: &str) -> String {
        let mut t = String::with_capacity(self.texto.len() + adicional.len() + 4096);
        t.push_str(&self.texto);
        t.push_str(adicional);
        t.push_str(&self.texto_resumen());
        t
    }

    /// Cuántas salieron bien y cuáles fallaron. `guardado` dice qué pasó al
    /// guardar el informe en la USB (completo si falló). La línea de la cuenta
    /// total va al final para que sea siempre lo último visible.
    pub fn resumen(&self, guardado: &Result<String, String>) {
        println!();
        println!("{}== resumen =={}", color::CIAN_VIVO, color::REINICIAR);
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
        match guardado {
            Ok(texto) => println!("  {}INFORME GUARDADO{} {}", color::VERDE_VIVO, color::REINICIAR, texto),
            Err(motivo) => println!("  {}INFORME NO GUARDADO{} {}", color::ROJO_VIVO, color::REINICIAR, motivo),
        }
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
    }
}
