//! Calcula la huella de la interfaz entre los servicios y los módulos: el
//! compilador, sus opciones y todo el código cuya forma cruza de un lado al
//! otro. Un módulo y un servicio con la misma huella se pueden pasar tipos de
//! Rust; con otra, el cargador rechaza el módulo.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Lo que cruza: estas piezas enteras.
const PIEZAS: [&str; 5] =
    ["../../comun/src", "../biblioteca/src", "../paquete-controladores/src", "src", "build.rs"];
/// Las opciones del compilador que cambian la forma o la llamada.
const OPCIONES: [&str; 5] = ["TARGET", "OPT_LEVEL", "DEBUG", "CARGO_ENCODED_RUSTFLAGS", "CARGO_CFG_TARGET_FEATURE"];

/// Dos FNV-1a de 64 bits con semillas distintas: la huella no protege de nadie,
/// distingue construcciones.
struct Suma([u64; 2]);

impl Suma {
    fn agregar(&mut self, bytes: &[u8]) {
        for b in (bytes.len() as u64).to_le_bytes().iter().chain(bytes) {
            for h in self.0.iter_mut() {
                *h = (*h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
}

fn archivos(en: &Path, lista: &mut Vec<PathBuf>) {
    if en.is_file() {
        lista.push(en.to_path_buf());
        return;
    }
    let carpeta = fs::read_dir(en).unwrap_or_else(|e| panic!("no se puede listar {}: {e}", en.display()));
    for entrada in carpeta {
        archivos(&entrada.expect("leer la carpeta").path(), lista);
    }
}

fn main() {
    let mut suma = Suma([0xcbf2_9ce4_8422_2325, 0x9e37_79b9_7f4a_7c15]);
    let rustc = env::var("RUSTC").expect("cargo da RUSTC");
    let version = Command::new(&rustc).arg("-vV").output().expect("preguntarle la versión a rustc");
    assert!(version.status.success(), "rustc -vV falló");
    suma.agregar(&version.stdout);
    for opcion in OPCIONES {
        println!("cargo:rerun-if-env-changed={opcion}");
        suma.agregar(env::var(opcion).unwrap_or_default().as_bytes());
    }
    for pieza in PIEZAS {
        println!("cargo:rerun-if-changed={pieza}");
        let mut lista = Vec::new();
        archivos(Path::new(pieza), &mut lista);
        lista.sort();
        for ruta in lista {
            suma.agregar(ruta.to_string_lossy().as_bytes());
            suma.agregar(&fs::read(&ruta).unwrap_or_else(|e| panic!("no se puede leer {}: {e}", ruta.display())));
        }
    }
    let bytes: Vec<String> = suma.0.iter().flat_map(|h| h.to_le_bytes()).map(|b| b.to_string()).collect();
    let salida = PathBuf::from(env::var("OUT_DIR").expect("cargo da OUT_DIR")).join("huella.rs");
    fs::write(&salida, format!("[{}]", bytes.join(", "))).expect("guardar la huella");
}
