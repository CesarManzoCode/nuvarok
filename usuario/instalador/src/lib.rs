//! Lo que la instalación decide sin tocar nada: qué partición anterior hay,
//! dónde va la nueva, en qué orden se hace y qué claves valen.
//! Declaración: `docs/declaraciones/instalador.md`.

#![no_std]

extern crate alloc;

pub mod uefi;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Un disco en la lista de la que se elige.
pub fn describir(d: &entorno::ancla::Disco) -> String {
    format!(
        "{:<32} {:>9} MiB  {}{}",
        d.nombre,
        d.bytes() >> 20,
        if d.interno { "interno" } else { "USB" },
        if d.arranque { ", desde el que corre Nuvarok" } else { "" }
    )
}

/// La posición del disco que se escribió, contando desde 1.
pub fn elegido(texto: &str, cuantos: usize) -> Option<usize> {
    texto.trim().parse().ok().filter(|n| (1..=cuantos).contains(n)).map(|n: usize| n - 1)
}

/// El gestor que se escribió, por número o por nombre: `Some(None)` es
/// «ninguno».
pub fn gestor_elegido(texto: &str, gestores: &[&str]) -> Option<Option<usize>> {
    let t = texto.trim();
    if t == "ninguno" {
        return Some(None);
    }
    elegido(t, gestores.len()).or_else(|| gestores.iter().position(|g| *g == t)).map(Some)
}

/// Las personalidades que hay, con lo que hace cada una (P-13).
pub const PERSONALIDADES: [(&str, &str); 2] = [
    ("linux", "corre los programas de Linux"),
    ("ninguna", "solo Nuvarok: nada de Linux se carga ni se ofrece"),
];

/// La personalidad que se escribió, por número o por nombre.
pub fn personalidad_elegida(texto: &str) -> Option<&'static str> {
    let t = texto.trim();
    let i = elegido(t, PERSONALIDADES.len()).or_else(|| PERSONALIDADES.iter().position(|p| p.0 == t))?;
    PERSONALIDADES.get(i).map(|p| p.0)
}

/// Lo menos que ocupa NUVAROK-SISTEMA.
pub const MINIMO: u64 = 512 << 20;
pub const NOMBRE_PARTICION: &str = "NUVAROK-SISTEMA";
/// La partición de arranque que se agrega si el disco no tiene una con sitio.
pub const NOMBRE_ARRANQUE: &str = "NUVAROK-ARRANQUE";
/// Lo menos que mide.
pub const MINIMO_ARRANQUE: u64 = 512 << 20;

/// Lo que mide la partición de arranque que se agrega: lo que hace falta hoy y
/// una cuarta parte más, para que quepan versiones que pesen más.
pub fn tamano_arranque(hace_falta: u64) -> u64 {
    let con_margen = hace_falta.saturating_add(hace_falta / 4);
    con_margen.div_ceil(1 << 20).saturating_mul(1 << 20).max(MINIMO_ARRANQUE)
}

/// Nuvarok en un menú de arranque que sigue la «Boot Loader Specification».
pub const MENU: &str = "title Nuvarok\nefi /EFI/NUVAROK/BOOTX64.EFI\n";

/// Las particiones (índice y GUID de tipo) que ya son de ese tipo.
pub fn anteriores(particiones: &[(u32, [u8; 16])], tipo: &[u8; 16]) -> Vec<u32> {
    particiones.iter().filter(|p| p.1 == *tipo).map(|p| p.0).collect()
}

/// El espacio libre más grande (primer bloque y cantidad), si alcanza.
pub fn elegir(libres: &[(u64, u64)], tamano_bloque: u32) -> Result<(u64, u64), String> {
    // Con dos iguales, el primero del disco.
    let mayor = libres.iter().copied().fold(None, |m: Option<(u64, u64)>, l| if m.is_some_and(|m| m.1 >= l.1) { m } else { Some(l) });
    let bytes = |l: (u64, u64)| l.1.saturating_mul(u64::from(tamano_bloque));
    match mayor {
        Some(l) if bytes(l) >= MINIMO => Ok(l),
        _ => Err(format!(
            "no hay sitio: el espacio libre más grande tiene {} MiB y hacen falta {}",
            mayor.map_or(0, bytes) >> 20,
            MINIMO >> 20
        )),
    }
}

/// Parte un espacio libre en la partición de arranque, de `arranque` bytes, y lo que queda para
/// NUVAROK-SISTEMA.
pub fn separar(libre: (u64, u64), tamano_bloque: u32, arranque: u64) -> Result<((u64, u64), (u64, u64)), String> {
    let bloques = arranque / u64::from(tamano_bloque.max(1));
    let resto = (libre.0 + bloques, libre.1.saturating_sub(bloques));
    elegir(&[resto], tamano_bloque)
        .map(|resto| ((libre.0, bloques), resto))
        .map_err(|e| format!("{}, además de {} para arrancar", e, arranque >> 20))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paso {
    Llave,
    Paquete,
    Particion,
    Formato,
    Montaje,
    Contenido,
    AlMedio,
    Arranque,
    Terminar,
}

impl Paso {
    pub fn que(self) -> &'static str {
        match self {
            Paso::Llave => "definir el super sudo y levantarlo",
            Paso::Paquete => "leer el sistema que se instala",
            Paso::Particion => "crear la partición NUVAROK-SISTEMA",
            Paso::Formato => "darle formato",
            Paso::Montaje => "montarla en /disco",
            Paso::Contenido => "crear /sistema, /personas y la configuración",
            Paso::AlMedio => "llevar todo al disco",
            Paso::Arranque => "poner Nuvarok en el arranque del disco",
            Paso::Terminar => "entrar sobre la instalación con su cuenta",
        }
    }
}

/// Los pasos de «lo básico», en orden.
pub const PLAN: [Paso; 9] = [
    Paso::Llave,
    Paso::Paquete,
    Paso::Particion,
    Paso::Formato,
    Paso::Montaje,
    Paso::Contenido,
    Paso::AlMedio,
    Paso::Arranque,
    Paso::Terminar,
];

pub fn comprobar_clave(clave: &[u8], minimo: usize, maximo: usize) -> Result<(), String> {
    if clave.len() < minimo.max(1) {
        Err(format!("tiene que medir al menos {} bytes", minimo.max(1)))
    } else if clave.len() > maximo {
        Err(format!("tiene que medir como mucho {} bytes", maximo))
    } else {
        Ok(())
    }
}
