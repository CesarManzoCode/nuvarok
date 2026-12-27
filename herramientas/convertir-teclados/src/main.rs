//! Arma los datos de `usuario/teclado` a partir de fuentes públicas.
//!
//! Uso: `convertir-teclados DIRECTORIO_DE_FUENTES` (ver `fuentes.sh`, que las
//! descarga). Del anfitrión usa `xkbcli` (xkeyboard-config ya resuelto),
//! `keysymdef.h` y el archivo Compose de libX11. Escribe
//! `usuario/teclado/datos/teclado.dat`. Con las mismas fuentes da los mismos bytes.

mod diccionarios;
mod distribuciones;
mod xml;

use std::error::Error;
use std::path::{Path, PathBuf};

pub type R<T> = Result<T, Box<dyn Error>>;

/// Un archivo de texto entero, con los finales de línea en `\n`.
pub fn leer(ruta: impl AsRef<Path>) -> R<String> {
    let ruta = ruta.as_ref();
    let t = std::fs::read_to_string(ruta).map_err(|e| format!("{}: {}", ruta.display(), e))?;
    Ok(t.replace("\r\n", "\n").replace('\r', "\n"))
}

/// A lo sumo `tope` bytes de `t` sin partir un carácter, precedidos de su largo.
pub fn corta(a: &mut Vec<u8>, t: &str) {
    let mut n = t.len().min(255);
    while !t.is_char_boundary(n) {
        n -= 1;
    }
    a.push(n as u8);
    a.extend_from_slice(&t.as_bytes()[..n]);
}

pub fn u16_(n: usize) -> R<[u8; 2]> {
    Ok(u16::try_from(n).map_err(|_| format!("{n} no cabe en 16 bits"))?.to_le_bytes())
}

pub fn u32_(n: usize) -> R<[u8; 4]> {
    Ok(u32::try_from(n).map_err(|_| format!("{n} no cabe en 32 bits"))?.to_le_bytes())
}

/// El contenedor `NVTD`: la lista de partes y, después, sus bytes.
fn juntar(partes: &[(&str, Vec<u8>)]) -> R<Vec<u8>> {
    let mut en = 8 + partes.iter().map(|p| 1 + p.0.len() + 8).sum::<usize>();
    let mut a = b"NVTD".to_vec();
    a.extend_from_slice(&u32_(partes.len())?);
    for (nombre, datos) in partes {
        corta(&mut a, nombre);
        a.extend_from_slice(&u32_(en)?);
        a.extend_from_slice(&u32_(datos.len())?);
        en += datos.len();
    }
    for (nombre, datos) in partes {
        println!("{nombre}: {} bytes", datos.len());
        a.extend_from_slice(datos);
    }
    Ok(a)
}

fn principal() -> R<()> {
    let fuentes = PathBuf::from(std::env::args_os().nth(1).ok_or("uso: convertir-teclados DIRECTORIO_DE_FUENTES")?);
    let salida = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../usuario/teclado/datos/teclado.dat");
    let keysyms = distribuciones::Keysyms::del_anfitrion()?;
    let nvt = distribuciones::distribuciones(&keysyms, &fuentes)?;
    let nvc = distribuciones::componer(&keysyms)?;
    let (japones, romaji) = diccionarios::japones(&fuentes)?;
    let pinyin = diccionarios::pinyin(&fuentes)?;
    let zhuyin = diccionarios::zhuyin(&fuentes)?;
    let todo = juntar(&[
        ("distribuciones.nvt", nvt),
        ("componer.nvc", nvc),
        ("japones.nvd", japones),
        ("romaji.tsv", romaji),
        ("pinyin.nvd", pinyin),
        ("zhuyin.nvd", zhuyin),
    ])?;
    std::fs::write(&salida, &todo).map_err(|e| format!("{}: {}", salida.display(), e))?;
    println!("{}: {} bytes", salida.display(), todo.len());
    Ok(())
}

fn main() -> std::process::ExitCode {
    match principal() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("convertir-teclados: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}
