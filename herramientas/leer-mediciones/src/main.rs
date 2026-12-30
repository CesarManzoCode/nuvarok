//! Lee lo que grabó Nuvarok con la medición encendida (formato en
//! `comun::medicion`). Declaración: `docs/declaraciones/leer-mediciones.md`.
//!
//! - `sacar <de dónde> <carpeta>`: copia lo medido, una carpeta por sesión, con los
//!   símbolos de su imagen para que se pueda leer siempre. De dónde: el sistema de
//!   Nuvarok montado (o una carpeta de segmentos), o la partición NUVAROK-PRUEBAS.
//! - `informe <carpeta>`: escribe los informes en cada sesión y dice cuáles.
//! - `cuadros <sesión> <desde> <hasta>`: los cuadros del escritorio entre esos segundos
//!   desde el encendido, uno por renglón.
//! - `tramo <sesión> <desde> <hasta>`: en qué se fue el procesador entre esos segundos.
//! - `contador <sesión> <nombre>`: cada valor que anotó ese contador, con su segundo.
//! - `comparar <sesión antes> <sesión después>`: qué cambió.
//! - `parada <archivo> [núcleo con símbolos]`: qué hacía cada CPU cuando la máquina se
//!   paró de golpe (`parada-*.caja`, junto a las mediciones).
//! - `simbolos <paquete> <completos> <destino>`: lo usa `construir.sh`.

mod escritorio;
mod informe;
mod lectura;
mod nombres;
mod parada;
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
        ["cuadros", sesion, desde, hasta] => informe::listar_cuadros(Path::new(sesion), desde, hasta),
        ["tramo", sesion, desde, hasta] => informe::tramo(Path::new(sesion), desde, hasta),
        ["contador", sesion, nombre] => informe::contador(Path::new(sesion), nombre),
        ["parada", archivo] => parada::leer(Path::new(archivo), None),
        ["parada", archivo, nucleo] => parada::leer(Path::new(archivo), Some(Path::new(nucleo))),
        ["simbolos", paquete, completos, destino] => simbolos::preparar(Path::new(paquete), Path::new(completos), Path::new(destino)),
        _ => Err("uso: leer-mediciones sacar <sistema montado o partición> <carpeta> | informe <carpeta> | cuadros|tramo <sesión> <desde s> <hasta s> | contador <sesión> <nombre> | comparar <antes> <después> | parada <archivo> [núcleo]".into()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(t) => {
            eprintln!("leer-mediciones: {t}");
            ExitCode::FAILURE
        }
    }
}
