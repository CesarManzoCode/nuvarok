//! Enlaza `prueba-linux` como programa de Linux estático, con su guion. Con
//! `NUVAROK_PRUEBA_LINUX_PIE` sale independiente de su posición (static-pie,
//! que se reubica solo en `_start`); sin ella, fijo en 0x400000.

fn main() {
    println!("cargo:rerun-if-env-changed=NUVAROK_PRUEBA_LINUX_PIE");
    let dir = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    println!("cargo:rerun-if-changed={dir}/enlace.ld");
    let pie = std::env::var_os("NUVAROK_PRUEBA_LINUX_PIE").is_some();
    println!("cargo:rustc-link-arg-bins=-T{dir}/enlace.ld");
    println!("cargo:rustc-link-arg-bins=--defsym=BASE={}", if pie { "0" } else { "0x400000" });
    println!("cargo:rustc-link-arg-bins={}", if pie { "-pie" } else { "-no-pie" });
    println!("cargo:rustc-link-arg-bins=--no-dynamic-linker");
    println!("cargo:rustc-link-arg-bins=-zmax-page-size=4096");
}
