//! Enlaza el núcleo con su guion propio: segmentos separados por permiso
//! (texto RX, solo lectura R, reubicaciones R, datos RW) para que el cargador
//! los mapee con W^X y aplique las reubicaciones con el desplazamiento aleatorio.

fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    println!("cargo:rerun-if-changed={dir}/enlace.ld");
    println!("cargo:rustc-link-arg-bins=-T{dir}/enlace.ld");
    println!("cargo:rustc-link-arg-bins=-zmax-page-size=4096");
    println!("cargo:rustc-link-arg-bins=--no-dynamic-linker");
}
