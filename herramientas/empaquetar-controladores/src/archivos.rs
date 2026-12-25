//! Los archivos de la carpeta de firmware, por el nombre con que los piden los
//! módulos.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use paquete_controladores::indice::Formato;

/// Un archivo de firmware.
pub struct Hallado {
    /// El archivo de verdad: varios nombres pueden ser enlaces al mismo.
    pub ruta: PathBuf,
    pub formato: Formato,
}

/// Todos los archivos de `raiz`, con su nombre relativo a ella y sin la extensión
/// con que vienen comprimidos.
pub fn recorrer(raiz: &Path) -> Result<BTreeMap<String, Hallado>, String> {
    let mut hallados = BTreeMap::new();
    let real = fs::canonicalize(raiz).map_err(|e| format!("abrir la carpeta de firmware {}: {e}", raiz.display()))?;
    carpeta(&real, "", &mut vec![real.clone()], &mut hallados)?;
    Ok(hallados)
}

/// `abiertas`: las carpetas en las que se está, para no dar vueltas por un enlace.
fn carpeta(ruta: &Path, prefijo: &str, abiertas: &mut Vec<PathBuf>, hallados: &mut BTreeMap<String, Hallado>) -> Result<(), String> {
    let mal = |e: std::io::Error| format!("leer {}: {e}", ruta.display());
    for entrada in fs::read_dir(ruta).map_err(mal)? {
        let entrada = entrada.map_err(mal)?;
        let Ok(nombre) = entrada.file_name().into_string() else {
            eprintln!("aviso: {} tiene un nombre que no es texto; no entra", entrada.path().display());
            continue;
        };
        let real = match fs::canonicalize(entrada.path()) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("aviso: {}: {e}; no entra", entrada.path().display());
                continue;
            }
        };
        let completo = format!("{prefijo}{nombre}");
        if real.is_dir() {
            if !abiertas.contains(&real) {
                abiertas.push(real.clone());
                carpeta(&real, &format!("{completo}/"), abiertas, hallados)?;
                abiertas.pop();
            }
            continue;
        }
        // El formato lo dice el archivo de verdad, no el nombre del enlace.
        let formato = formato_de(&real.to_string_lossy());
        let limpio = completo.strip_suffix(".zst").or_else(|| completo.strip_suffix(".xz")).unwrap_or(&completo);
        // Si está comprimido y sin comprimir, vale el que ya viene comprimido.
        if formato == Formato::Crudo && hallados.contains_key(limpio) {
            continue;
        }
        hallados.insert(String::from(limpio), Hallado { ruta: real, formato });
    }
    Ok(())
}

fn formato_de(nombre: &str) -> Formato {
    if nombre.ends_with(".zst") {
        Formato::Zstd
    } else if nombre.ends_with(".xz") {
        Formato::Xz
    } else {
        Formato::Crudo
    }
}
