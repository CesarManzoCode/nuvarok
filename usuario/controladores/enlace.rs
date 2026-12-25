//! El `build.rs` de todos los módulos de controlador (`build = "../../enlace.rs"`):
//! los enlaza como objeto compartido cuya entrada es la que pone
//! `controlador::modulo!`.
//!
//! - `-shared` y `-no-pie`: rustc pide `-pie` para un ejecutable y el enlazador
//!   no admite los dos.
//! - `-Bsymbolic`: sus propios símbolos se resuelven dentro, sin tabla.
//! - `-ztext` y `-zdefs`: ni reubicaciones en el código ni nada sin definir; si
//!   al módulo le falta algo se sabe al construirlo y no al cargarlo.
//! - Páginas de 4 KiB y segmentos separados, para mapearlos con W^X.

fn main() {
    let nombre = std::env::var("CARGO_PKG_NAME").expect("cargo da CARGO_PKG_NAME");
    println!("cargo:rerun-if-changed=../../enlace.rs");
    for opcion in [
        "-shared",
        "-no-pie",
        "-enuvarok_modulo",
        "-Bsymbolic",
        "-ztext",
        "-zdefs",
        "-zmax-page-size=4096",
        "-zseparate-loadable-segments",
    ] {
        println!("cargo:rustc-link-arg-bins={opcion}");
    }
    println!("cargo:rustc-link-arg-bins=-soname={nombre}.so");
}
