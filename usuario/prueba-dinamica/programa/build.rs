//! Enlaza `prueba-dinamica` como ejecutable independiente de su posición y
//! enlazado dinámicamente contra `libprueba.so` (`DT_NEEDED`), con el
//! cargador dinámico de Nuvarok como intérprete (`PT_INTERP`
//! = `cargador-dinamico.elf`, el nombre del archivo en el paquete de
//! arranque). `__tls_get_addr`, que usa la biblioteca, lo pone el cargador:
//! por eso se permiten símbolos sin definir en las bibliotecas.
//!
//! La ruta de `libprueba.so` la da `construir.sh` en `NUVAROK_LIBPRUEBA`
//! (se construye antes que este programa).

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=NUVAROK_LIBPRUEBA");
    let biblioteca = std::env::var("NUVAROK_LIBPRUEBA").unwrap_or_else(|_| {
        panic!(
            "falta NUVAROK_LIBPRUEBA con la ruta de libprueba.so: este programa se construye con construir.sh, después de prueba-dinamica-biblioteca"
        )
    });
    println!("cargo:rerun-if-changed={biblioteca}");
    println!("cargo:rustc-link-arg-bins=-pie");
    println!("cargo:rustc-link-arg-bins=--dynamic-linker=cargador-dinamico.elf");
    println!("cargo:rustc-link-arg-bins=--allow-shlib-undefined");
    println!("cargo:rustc-link-arg-bins=-zmax-page-size=4096");
    println!("cargo:rustc-link-arg-bins=-zseparate-loadable-segments");
    println!("cargo:rustc-link-arg-bins={biblioteca}");
}
