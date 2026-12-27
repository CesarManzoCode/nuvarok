//! El estado que la impresora cuenta por su propio lenguaje, por el mismo camino de
//! los trabajos: PJL (`INFO STATUS`), ZPL (`~HS`) y ESC/POS (`DLE EOT`). Lo que
//! contesta es dato del aparato: se lee con topes y se muestra limpio.
//!
//! Formatos: PJL Technical Reference Manual de HP (cap. 7 y apéndice D), guía de ZPL
//! de Zebra (`~HS`) y manual de órdenes ESC/POS de Sewoo LK-P41 (ver I-108).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use impresion_formatos::Lenguaje;
use nv::tiempo::Duracion;

use biblioteca as nv;

use crate::flujo::Flujo;

/// Lo que se espera cada respuesta.
const PLAZO: Duracion = Duracion::desde_s(5);
const TOPE: usize = 8 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Protocolo {
    Pjl,
    Zpl,
    EscPos,
}

/// Con qué se le pregunta, según lo que habla. `dichos` son los lenguajes tal como
/// los nombra el aparato.
pub fn protocolo(lenguajes: &[Lenguaje], dichos: &[String]) -> Option<Protocolo> {
    let dice = |x: &str| dichos.iter().any(|d| d.trim().eq_ignore_ascii_case(x));
    if dice("PJL") {
        Some(Protocolo::Pjl)
    } else if lenguajes.contains(&Lenguaje::Zpl) {
        Some(Protocolo::Zpl)
    } else if lenguajes.contains(&Lenguaje::EscPos) {
        Some(Protocolo::EscPos)
    } else if lenguajes.iter().any(|l| matches!(l, Lenguaje::Pcl5e | Lenguaje::Pcl5c | Lenguaje::PclXl)) {
        Some(Protocolo::Pjl)
    } else {
        None
    }
}

/// Lee hasta que `basta` diga que está entero.
fn leer_hasta(f: &mut dyn Flujo, basta: impl Fn(&[u8]) -> bool) -> Result<Vec<u8>, String> {
    let mut todo = Vec::new();
    let mut trozo = [0u8; 512];
    while !basta(&todo) {
        let n = f.leer(&mut trozo)?;
        if n == 0 {
            return Err(String::from("la impresora cerró sin contestar"));
        }
        if todo.len().saturating_add(n) > TOPE {
            return Err(String::from("la impresora contestó demasiado"));
        }
        todo.extend_from_slice(trozo.get(..n).unwrap_or(&[]));
    }
    Ok(todo)
}

fn limpio(t: &str) -> String {
    t.chars().filter(|c| !c.is_control()).take(120).collect()
}

fn grupo_pjl(codigo: u32) -> &'static str {
    match codigo / 1000 {
        10 => "informativo",
        11 | 41 => "esperando papel",
        12 => "estado de una bandeja",
        15 => "estado de una salida",
        20 | 25 | 27 => "error en una orden PJL",
        30 => "aviso: sigue sola",
        32 => "error del sistema de archivos",
        35 => "puede necesitar atención",
        40 => "necesita atención",
        42 => "atasco de papel",
        _ => "otro",
    }
}

fn pjl(f: &mut dyn Flujo) -> Result<String, String> {
    f.escribir(b"\x1b%-12345X@PJL\r\n@PJL INFO STATUS\r\n\x1b%-12345X")?;
    let r = leer_hasta(f, |t| {
        t.windows(5).position(|w| w == b"CODE=").is_some_and(|k| t.get(k..).is_some_and(|x| x.contains(&0x0C)))
    })?;
    let texto = String::from_utf8_lossy(&r);
    let mut s = String::new();
    for linea in texto.lines() {
        let linea = linea.trim();
        if let Some(c) = linea.strip_prefix("CODE=") {
            let codigo = c.trim().parse::<u32>().unwrap_or(0);
            s.push_str(&format!("código PJL {}: {}\n", codigo, grupo_pjl(codigo)));
        } else if let Some(d) = linea.strip_prefix("DISPLAY=") {
            s.push_str(&format!("panel: {}\n", limpio(d.trim().trim_matches('"'))));
        } else if let Some(o) = linea.strip_prefix("ONLINE=") {
            s.push_str(if o.trim().eq_ignore_ascii_case("TRUE") { "en línea: sí\n" } else { "en línea: no\n" });
        }
    }
    Ok(s)
}

/// Las dos primeras de las tres líneas de `~HS`, cada una entre STX y ETX.
fn zpl(f: &mut dyn Flujo) -> Result<String, String> {
    f.escribir(b"~HS")?;
    let r = leer_hasta(f, |t| t.iter().filter(|&&b| b == 0x03).count() >= 3).map_err(|e| {
        format!("{} (una Zebra no contesta a ~HS sin papel o sin cinta, con el cabezal abierto o caliente o con el rebobinador lleno)", e)
    })?;
    let lineas: Vec<Vec<String>> = r
        .split(|&b| b == 0x03)
        .filter_map(|l| {
            let desde = l.iter().position(|&b| b == 0x02)?;
            let texto = String::from_utf8_lossy(l.get(desde.saturating_add(1)..)?);
            Some(texto.split(',').map(|c| limpio(c.trim())).collect())
        })
        .collect();
    let si = |linea: usize, campo: usize| lineas.get(linea).and_then(|l| l.get(campo)).is_some_and(|c| c == "1");
    if lineas.len() < 2 {
        return Err(String::from("la respuesta a ~HS no tiene la forma esperada"));
    }
    let mut problemas = Vec::new();
    for (linea, campo, que) in [
        (0, 1, "sin papel"),
        (0, 2, "en pausa"),
        (0, 5, "memoria de recepción llena"),
        (0, 9, "configuración perdida"),
        (0, 10, "temperatura baja"),
        (0, 11, "temperatura alta"),
        (1, 2, "cabezal abierto"),
    ] {
        if si(linea, campo) {
            problemas.push(que);
        }
    }
    // Sin cinta solo importa en transferencia térmica.
    if si(1, 3) && si(1, 4) {
        problemas.push("sin cinta");
    }
    let pendientes = lineas.get(1).and_then(|l| l.get(8)).map(String::as_str).unwrap_or("?");
    Ok(format!(
        "estado ZPL: {}\netiquetas pendientes: {}\n",
        if problemas.is_empty() { String::from("lista") } else { problemas.join(", ") },
        pendientes
    ))
}

/// `DLE EOT n`: un byte por pregunta, con los bits 1 y 4 siempre puestos.
fn dle_eot(f: &mut dyn Flujo, n: u8) -> Result<u8, String> {
    f.escribir(&[0x10, 0x04, n])?;
    let r = leer_hasta(f, |t| !t.is_empty())?;
    let b = r.last().copied().unwrap_or(0);
    if b & 0x93 != 0x12 {
        return Err(format!("la respuesta {:#04x} a DLE EOT {} no es un byte de estado", b, n));
    }
    Ok(b)
}

fn escpos(f: &mut dyn Flujo) -> Result<String, String> {
    let impresora = dle_eot(f, 1)?;
    let fuera = dle_eot(f, 2)?;
    let errores = dle_eot(f, 3)?;
    let papel = dle_eot(f, 4)?;
    let mut problemas = Vec::new();
    for (byte, mascara, que) in [
        (impresora, 0x08, "fuera de línea"),
        (fuera, 0x04, "tapa abierta"),
        (fuera, 0x20, "parada por fin de papel"),
        (errores, 0x08, "error de la cortadora"),
        (errores, 0x20, "error sin arreglo"),
        (errores, 0x40, "error que se pasa solo (temperatura o tapa)"),
        (papel, 0x60, "sin papel"),
    ] {
        if byte & mascara != 0 {
            problemas.push(que);
        }
    }
    if papel & 0x60 == 0 && papel & 0x0C != 0 {
        problemas.push("queda poco papel");
    }
    Ok(format!("estado ESC/POS: {}\n", if problemas.is_empty() { String::from("lista") } else { problemas.join(", ") }))
}

/// Pregunta y devuelve lo contestado en líneas.
pub fn preguntar(f: &mut dyn Flujo, p: Protocolo) -> Result<String, String> {
    f.plazo(PLAZO);
    match p {
        Protocolo::Pjl => pjl(f),
        Protocolo::Zpl => zpl(f),
        Protocolo::EscPos => escpos(f),
    }
}
