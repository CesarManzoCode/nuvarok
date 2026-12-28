//! Qué topología cargar para este equipo, con lo que se sabe de él: los
//! periféricos SoundWire enumerados, los códecs I²S que el servicio fue
//! ofreciendo, si hay códecs de HD Audio y cuántos micrófonos digitales.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::maquinas::{POR_CODEC, POR_SOUNDWIRE};

/// Lo que se sabe del equipo.
#[derive(Default)]
pub struct Equipo {
    /// (enlace, fabricante, pieza) de cada periférico SoundWire.
    pub soundwire: Vec<(u8, u16, u16)>,
    /// Los `_HID` de los códecs y amplificadores I²S o SPI.
    pub codecs: Vec<String>,
    pub hda: bool,
    pub microfonos: u32,
}

/// Las plataformas cuyas tablas sirven para `nombre`, la propia primero.
fn parientes(nombre: &str) -> &[&str] {
    match nombre {
        "byt" => &["byt"],
        "cht" => &["cht"],
        "bdw" => &["hsw-bdw"],
        "apl" => &["bxt"],
        "glk" => &["glk", "bxt"],
        "cfl" => &["cfl", "cnl", "cml"],
        "cml" => &["cml", "cnl"],
        "tgl-h" => &["tgl"],
        "adl-s" => &["adl"],
        "adl-n" => &["adl"],
        "rpl-s" => &["rpl", "adl"],
        "rpl" => &["rpl", "adl"],
        "arl-s" => &["arl", "mtl"],
        "arl" => &["arl", "mtl"],
        "wcl" => &["ptl"],
        "cnl" => &["cnl"],
        "icl" => &["icl"],
        "jsl" => &["jsl"],
        "tgl" => &["tgl"],
        "ehl" => &["ehl"],
        "adl" => &["adl"],
        "mtl" => &["mtl"],
        "lnl" => &["lnl"],
        "ptl" => &["ptl"],
        _ => &[],
    }
}

fn con_extension(nombre: &str) -> String {
    if nombre.ends_with(".tplg") { String::from(nombre) } else { format!("{nombre}.tplg") }
}

/// Los nombres de archivo que sirven, del más específico al más general. `ipc4`
/// decide el nombre genérico de HD Audio.
pub fn candidatas(plataforma: &str, equipo: &Equipo) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for p in parientes(plataforma) {
        if !equipo.soundwire.is_empty() {
            if let Some((_, tabla)) = POR_SOUNDWIRE.iter().find(|(n, _)| n == p) {
                // La primera de la tabla cuyos aparatos están todos; la tabla
                // va de la máquina con más a la que tiene menos.
                for m in tabla.iter().filter(|m| m.aparatos.iter().all(|a| equipo.soundwire.contains(a))) {
                    v.push(con_extension(m.topologia));
                }
            }
        }
        if !equipo.codecs.is_empty() {
            if let Some((_, tabla)) = POR_CODEC.iter().find(|(n, _)| n == p) {
                let hay = |lista: &[&str]| lista.iter().any(|x| equipo.codecs.iter().any(|c| c.eq_ignore_ascii_case(x)));
                for m in tabla.iter().filter(|m| hay(m.codecs) && (m.ademas.is_empty() || hay(m.ademas))) {
                    v.push(con_extension(m.topologia));
                }
            }
        }
    }
    if equipo.hda && equipo.soundwire.is_empty() && equipo.codecs.is_empty() {
        if equipo.microfonos > 0 {
            v.push(format!("sof-hda-generic-{}ch.tplg", equipo.microfonos));
        }
        v.push(String::from("sof-hda-generic.tplg"));
    }
    v.dedup();
    v
}
