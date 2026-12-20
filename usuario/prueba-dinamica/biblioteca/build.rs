//! Enlaza `libprueba.so` como objeto compartido: `-shared` y `-no-pie`
//! (rustc ya pidió `-pie` para un ejecutable y el enlazador no admite los
//! dos), con el nombre `libprueba.so`, páginas de 4 KiB y segmentos
//! separados para poder mapearlos con W^X. Sus símbolos sin definir
//! (`prueba_doble`, `prueba_anotar` del programa y `__tls_get_addr` del
//! cargador) quedan para el cargador dinámico.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-link-arg-bins=-shared");
    println!("cargo:rustc-link-arg-bins=-no-pie");
    println!("cargo:rustc-link-arg-bins=-soname=libprueba.so");
    println!("cargo:rustc-link-arg-bins=-zmax-page-size=4096");
    println!("cargo:rustc-link-arg-bins=-zseparate-loadable-segments");
}
