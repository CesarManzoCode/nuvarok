//! Enlaza el servicio `politica-energia` como ejecutable estático
//! independiente de su posición (static-pie), igual que `inicio`: el cargador
//! del núcleo (`ProgramaCargar`) lo pone en una base aleatoria y aplica sus
//! reubicaciones `R_X86_64_RELATIVE`, así que no debe pedir intérprete
//! dinámico y sus segmentos se separan por página para poder mapearse con W^X.
//! Solo afecta al ejecutable; la biblioteca del protocolo (que usan los
//! clientes) se compila como cualquier otra.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-link-arg-bins=-pie");
    println!("cargo:rustc-link-arg-bins=--no-dynamic-linker");
    println!("cargo:rustc-link-arg-bins=-zmax-page-size=4096");
    println!("cargo:rustc-link-arg-bins=-zseparate-loadable-segments");
}
