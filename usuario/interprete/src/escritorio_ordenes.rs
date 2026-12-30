//! `escritorio …`: consultar el escritorio, correr sus acciones, cambiar una opción al
//! vuelo y oír lo que pasa. Sin nada detrás, la orden entra y sale (en `equipo`).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::ventanas::{Escritorio, SucesoDelEscritorio};
use nv::Error;
use nv::tiempo::{Duracion, plazo_en};

use crate::shell::{Es, Hecho, Shell};

const CONSULTAS: [&str; 16] = [
    "ventanas", "ventana", "espacios", "espacio", "pantallas", "monitores", "grupos", "atajos", "capas", "animaciones", "acomodos", "aparatos", "puntero",
    "modo", "opciones", "version",
];
/// Cada cuánto se mira si se pulsó ctrl+C.
const PASO: Duracion = Duracion::desde_ms(200);

impl Shell {
    fn el_escritorio(&self) -> Result<&Escritorio, String> {
        self.escritorio.as_ref().ok_or_else(|| String::from("esta terminal no está en el escritorio; «escritorio» a secas entra a él"))
    }

    pub fn orden_escritorio(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let json = args.iter().any(|a| a == "--json");
        let args: Vec<&str> = args.iter().map(String::as_str).filter(|a| *a != "--json").collect();
        match args.as_slice() {
            [] => Err(String::from("¿qué se consulta? «ayuda escritorio» lo dice")),
            ["sucesos", "lista"] => self.consulta_de_escritorio("sucesos", json, es),
            ["sucesos", cuales @ ..] => self.oir_escritorio(cuales, json, es),
            ["lote", resto @ ..] => {
                let mut bien = true;
                for una in resto.join(" ").split(';').map(str::trim).filter(|u| !u.is_empty()) {
                    self.consola.seguir()?;
                    let palabras: Vec<&str> = una.split_whitespace().collect();
                    if matches!(palabras.first(), Some(&"lote" | &"sucesos")) {
                        return Err(format!("«{}» no va en un lote", palabras[0]));
                    }
                    // Lo que falle no detiene a las demás.
                    if let Err(e) = self.una_de_escritorio(&palabras, json, es) {
                        self.error(es, &format!("{}: {}", una, e));
                        bien = false;
                    }
                }
                if bien { Ok(()) } else { Err(String::from("no todo el lote se hizo")) }
            }
            _ => self.una_de_escritorio(&args, json, es),
        }
    }

    fn una_de_escritorio(&self, args: &[&str], json: bool, es: &mut Es) -> Hecho {
        match args {
            ["accion"] => Err(String::from("falta la acción: «escritorio accion espacio 3»")),
            ["accion", resto @ ..] => {
                // El intérprete ya quitó las comillas: un nombre con espacios las lleva otra vez.
                let con_comillas = |p: &&str| if p.contains(' ') && resto.len() > 1 { format!("\"{}\"", p) } else { p.to_string() };
                let texto = resto.iter().map(con_comillas).collect::<Vec<String>>().join(" ");
                self.el_escritorio()?.accion(&texto).map_err(|f| f.to_string())
            }
            ["opcion", clave] => self.consulta_de_escritorio(&format!("opcion {}", clave), json, es),
            ["opcion", clave, valor @ ..] if !valor.is_empty() => {
                self.el_escritorio()?.opcion(clave, &valor.join(" ")).map_err(|f| f.to_string())
            }
            [que, resto @ ..] if CONSULTAS.contains(que) && (resto.is_empty() || *que == "ventana") => {
                self.consulta_de_escritorio(&args.join(" "), json, es)
            }
            _ => Err(format!("«{}» no se entiende; «ayuda escritorio» dice lo que hay", args.join(" "))),
        }
    }

    fn consulta_de_escritorio(&self, que: &str, json: bool, es: &mut Es) -> Hecho {
        let texto = self.el_escritorio()?.consultar(que, json).map_err(|f| f.to_string())?;
        let texto = texto.trim_end_matches('\n');
        if !texto.is_empty() {
            self.linea(es, texto);
        }
        Ok(())
    }

    /// Un renglón por suceso, hasta ctrl+C o que el escritorio termine.
    fn oir_escritorio(&self, cuales: &[&str], json: bool, es: &mut Es) -> Hecho {
        let canal = self.el_escritorio()?.suscribir(cuales).map_err(|f| f.to_string())?;
        loop {
            self.consola.seguir()?;
            match canal.esperar_mensaje(plazo_en(PASO)) {
                Ok(m) => {
                    let Ok(s) = SucesoDelEscritorio::leer(&m.datos) else { continue };
                    self.linea(es, &if json { s.json() } else { s.texto() });
                }
                Err(Error::PlazoVencido | Error::Interrumpido) => {}
                Err(Error::ParCerrado) => return Ok(()),
                Err(e) => return Err(format!("dejaron de llegar los sucesos: {}", e.nombre())),
            }
        }
    }
}
