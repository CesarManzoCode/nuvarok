//! Las claves de la configuración que piden super sudo, para saber tras
//! guardar el archivo si alguna quedó pendiente: lo escrito no es lo que rige.

use alloc::string::String;
use alloc::vec::Vec;

/// Cada clave protegida con su valor de fábrica.
pub const PROTEGIDAS: [(&str, &str); 10] = [
    ("sistema.entrada_automatica", ""),
    ("ancla.discos", "si"),
    ("ancla.sistema", "si"),
    ("ancla.arranque", "si"),
    ("ancla.aparatos", "si"),
    ("ancla.cuentas", "si"),
    ("ancla.base", "si"),
    ("ancla.gestores", "si"),
    ("ancla.minutos", "15"),
    ("ancla.aviso", "si"),
];

/// Lo que el archivo dice de cada protegida (la de fábrica si no la trae).
pub fn escritas(archivo: &str) -> Vec<(&'static str, String)> {
    let mut valores: Vec<(&'static str, String)> = PROTEGIDAS.iter().map(|&(c, v)| (c, String::from(v))).collect();
    let mut seccion = "";
    for renglon in archivo.lines() {
        let r = renglon.trim();
        if let Some(s) = r.strip_prefix('[') {
            seccion = s.split(']').next().unwrap_or("").trim();
        } else if !r.starts_with('#')
            && let Some((nombre, valor)) = r.split_once('=')
        {
            let valor = valor.split(" #").next().unwrap_or("").trim();
            for (clave, escrito) in &mut valores {
                if clave.split_once('.') == Some((seccion, nombre.trim())) {
                    *escrito = String::from(valor);
                }
            }
        }
    }
    valores
}

pub fn iguales(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim().trim_matches('"'), b.trim().trim_matches('"'));
    match (a.parse::<i64>(), b.parse::<i64>()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a.eq_ignore_ascii_case(b),
    }
}
