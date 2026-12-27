//! Donde quedan los vínculos: un archivo que solo lee el sistema, reemplazado
//! entero en cada cambio. Las claves quedan protegidas por el cifrado del disco
//! cuando el disco está cifrado.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use archivos::Cliente as Archivos;
use biblioteca::Canal;
use comun::archivos::ErrorArchivos;

const CARPETA: &str = "/sistema/bluetooth";
const VINCULOS: &str = "/sistema/bluetooth/vinculos";
const NUEVO: &str = "/sistema/bluetooth/vinculos.nuevo";

pub struct Almacen {
    archivos: Archivos,
}

impl Almacen {
    /// Devuelve también lo que ya había guardado.
    pub fn abrir(canal: Canal) -> Result<(Almacen, Option<Vec<u8>>), String> {
        let archivos = Archivos::nuevo(canal);
        if let Err(e) = archivos.crear_directorio(CARPETA, 0o700)
            && e.archivos() != Some(ErrorArchivos::YaExiste)
        {
            return Err(format!("crear {CARPETA}: {e}"));
        }
        let guardado = match archivos.leer_todo(VINCULOS) {
            Ok(d) => Some(d),
            Err(e) if e.archivos() == Some(ErrorArchivos::NoExiste) => None,
            Err(e) => return Err(format!("leer {VINCULOS}: {e}")),
        };
        Ok((Almacen { archivos }, guardado))
    }

    /// Lo que un perfil guardó, si algo.
    pub fn leer_de(&self, nombre: &str) -> Result<Option<Vec<u8>>, String> {
        let ruta = format!("{CARPETA}/perfil-{nombre}");
        match self.archivos.leer_todo(&ruta) {
            Ok(d) => Ok(Some(d)),
            Err(e) if e.archivos() == Some(ErrorArchivos::NoExiste) => Ok(None),
            Err(e) => Err(format!("leer {ruta}: {e}")),
        }
    }

    pub fn guardar_de(&self, nombre: &str, datos: &[u8]) -> Result<(), String> {
        let ruta = format!("{CARPETA}/perfil-{nombre}");
        let nueva = format!("{ruta}.nuevo");
        self.archivos.escribir_archivo(&nueva, datos, 0o600).map_err(|e| format!("escribir {nueva}: {e}"))?;
        self.archivos.renombrar(&nueva, &ruta).map_err(|e| format!("poner {ruta}: {e}"))
    }

    pub fn guardar(&self, datos: &[u8]) -> Result<(), String> {
        self.archivos.escribir_archivo(NUEVO, datos, 0o600).map_err(|e| format!("escribir {NUEVO}: {e}"))?;
        self.archivos.renombrar(NUEVO, VINCULOS).map_err(|e| format!("poner {VINCULOS}: {e}"))
    }
}
