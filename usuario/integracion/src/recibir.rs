//! Los archivos que llegan arrastrados desde el anfitrión: se guardan en la
//! carpeta «Recibidos» de quien está en el escritorio, con su credencial y sin
//! pisar nada.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use archivos::protocolo::{ErrorServicio, abrir};
use comun::archivos::ErrorArchivos;
use controlador::familias::integracion::TAMANO_DESCONOCIDO;

/// Lo que se junta en memoria antes de escribirlo.
const TANDA: usize = 256 * 1024;
/// Cuántos nombres se prueban antes de rendirse.
const INTENTOS: u32 = 100;

pub struct Llegando {
    /// El módulo y su número de archivo.
    pub de: (u32, u32),
    pub nombre: String,
    ruta: String,
    escrito: u64,
    esperado: u64,
    pendiente: Vec<u8>,
}

/// El nombre con el número `n` antes de la extensión.
fn variante(nombre: &str, n: u32) -> String {
    if n == 1 {
        return String::from(nombre);
    }
    match nombre.rsplit_once('.') {
        Some((base, extension)) if !base.is_empty() => format!("{} ({}).{}", base, n, extension),
        _ => format!("{} ({})", nombre, n),
    }
}

impl Llegando {
    /// Crea el archivo vacío en `carpeta`.
    pub fn empezar(
        archivos: &archivos::Cliente,
        carpeta: &str,
        de: (u32, u32),
        nombre: &str,
        esperado: u64,
    ) -> Result<Llegando, String> {
        // Que ya exista es lo normal; si no se puede crear, lo dirá abrir.
        let _ = archivos.crear_directorio(carpeta, 0o755);
        for n in 1..=INTENTOS {
            let nombre = variante(nombre, n);
            let ruta = format!("{}/{}", carpeta, nombre);
            match archivos.abrir(&ruta, abrir::ESCRIBIR | abrir::CREAR | abrir::EXCLUSIVO, 0o644) {
                Ok(_) => return Ok(Llegando { de, nombre, ruta, escrito: 0, esperado, pendiente: Vec::new() }),
                Err(ErrorServicio::Archivos { error: ErrorArchivos::YaExiste, .. }) => {}
                Err(e) => return Err(format!("{}: {}", ruta, e)),
            }
        }
        Err(format!("{}/{}: ya hay demasiados con ese nombre", carpeta, nombre))
    }

    fn volcar(&mut self, archivos: &archivos::Cliente) -> Result<(), String> {
        if self.pendiente.is_empty() {
            return Ok(());
        }
        let abierto = archivos.abrir(&self.ruta, abrir::ESCRIBIR, 0).map_err(|e| format!("{}: {}", self.ruta, e))?;
        let n = abierto.escribir_en(self.escrito, &self.pendiente).map_err(|e| format!("{}: {}", self.ruta, e))?;
        if n < self.pendiente.len() {
            return Err(format!("{}: no cupo entero", self.ruta));
        }
        self.escrito += n as u64;
        self.pendiente.clear();
        Ok(())
    }

    pub fn trozo(&mut self, archivos: &archivos::Cliente, datos: &[u8]) -> Result<(), String> {
        let total = self.escrito + self.pendiente.len() as u64 + datos.len() as u64;
        if total > self.esperado {
            return Err(format!("{}: el anfitrión manda más de lo que anunció", self.ruta));
        }
        self.pendiente.extend_from_slice(datos);
        if self.pendiente.len() >= TANDA {
            self.volcar(archivos)?;
        }
        Ok(())
    }

    /// Escribe lo que falta y comprueba que llegó todo.
    pub fn terminar(&mut self, archivos: &archivos::Cliente) -> Result<(), String> {
        self.volcar(archivos)?;
        if self.esperado != TAMANO_DESCONOCIDO && self.escrito != self.esperado {
            return Err(format!("{}: llegaron {} de {} bytes", self.ruta, self.escrito, self.esperado));
        }
        Ok(())
    }

    /// Borra lo que quedó a medias.
    pub fn descartar(&self, archivos: &archivos::Cliente) {
        let _ = archivos.borrar(&self.ruta);
    }
}
