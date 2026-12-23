//! Lee lo que grabó Nuvarok con la opción de arranque `medir` (formato en
//! `comun::medicion`). Declaración: `docs/declaraciones/leer-mediciones.md`.
//!
//! - `sacar <partición NUVAROK-PRUEBAS> <carpeta>`: copia lo medido y los
//!   símbolos de esa imagen, para que la carpeta se pueda leer siempre.
//! - `informe <carpeta>`: escribe los informes en la carpeta y dice cuáles.
//! - `comparar <carpeta antes> <carpeta después>`: qué cambió.
//! - `simbolos <paquete> <completos> <destino>`: lo usa `construir.sh`.

mod informe;
mod lectura;
mod nombres;
mod simbolos;

use std::path::Path;
use std::process::ExitCode;

pub type R<T> = Result<T, String>;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let r = match args.as_slice() {
        ["sacar", de, a] => lectura::sacar(Path::new(de), Path::new(a)),
        ["informe", carpeta] => informe::escribir(Path::new(carpeta)),
        ["comparar", antes, despues] => informe::comparar(Path::new(antes), Path::new(despues)),
        ["simbolos", paquete, completos, destino] => simbolos::preparar(Path::new(paquete), Path::new(completos), Path::new(destino)),
        _ => Err("uso: leer-mediciones sacar <partición> <carpeta> | informe <carpeta> | comparar <antes> <después>".into()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(t) => {
            eprintln!("leer-mediciones: {t}");
            ExitCode::FAILURE
        }
    }
}
