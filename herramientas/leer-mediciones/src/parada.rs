//! Lo que quedó de una máquina que se paró de golpe (`comun::medicion::caja`): el registro
//! del núcleo, lo último que hizo cada CPU y, si llegó a caer, su volcado.

use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use comun::medicion::caja;

use crate::R;

/// Eventos de cada CPU que se escriben.
const EVENTOS: usize = 400;

fn u64_en(b: &[u8], i: usize) -> u64 {
    b.get(i..i + 8).and_then(|t| t.try_into().ok()).map_or(0, u64::from_le_bytes)
}

struct Evento {
    tsc: u64,
    categoria: u8,
    tipo: u8,
    extra: u32,
    dato: u64,
}

/// Lo que quiere decir el dato: un número o una dirección del núcleo.
fn que(e: &Evento) -> (&'static str, bool) {
    match (e.categoria, e.tipo) {
        (0, 1) => ("entra el hilo", false),
        (0, 2) => ("despierta al hilo", false),
        (1, 1) => ("interrupción", false),
        (1, 2) if e.extra == 0 => ("corría, en el núcleo,", true),
        (1, 2) => ("corría, en un programa,", false),
        (2, 1) => ("llamada", false),
        (3, 1) => ("fallo de página en", false),
        (4, 1) => ("manda la IPI", false),
        (4, 2) => ("recibe la IPI", false),
        (5, 1) => ("vacía el TLB desde", false),
        (6, 1) => ("reserva páginas:", false),
        (6, 2) => ("libera páginas:", false),
        (7, 1) => ("ESPERA EL CANDADO", true),
        (8, 1) => ("pasa al estado de energía", false),
        _ => ("?", false),
    }
}

fn registro(b: &[u8]) -> String {
    let mut t = String::new();
    let mut i = 0;
    while i + 24 <= b.len() {
        let largo = u32::from_le_bytes(b[i + 20..i + 24].try_into().unwrap()) as usize;
        let Some(texto) = b.get(i + 24..i + 24 + largo) else { break };
        let cpu = u16::from_le_bytes([b[i + 16], b[i + 17]]);
        let nivel = ["ERROR", "AVISO", "info", "depurar"].get(usize::from(b[i + 18])).unwrap_or(&"?");
        let _ = writeln!(t, "{:12.6} cpu{cpu:<2} {nivel:7} {}", u64_en(b, i + 8) as f64 / 1e9, String::from_utf8_lossy(texto));
        i += 24 + largo;
    }
    t
}

/// Cada dirección del núcleo con su símbolo, de lo que dice `nm`.
fn simbolos(nucleo: &Path) -> R<Vec<(u64, String)>> {
    let s = Command::new("llvm-nm").args(["-C", "--defined-only", "-n"]).arg(nucleo).output().map_err(|e| format!("llvm-nm: {e}"))?;
    let linea = |l: &str| {
        let mut p = l.splitn(3, ' ');
        Some((u64::from_str_radix(p.next()?, 16).ok()?, p.nth(1)?.to_string()))
    };
    Ok(String::from_utf8_lossy(&s.stdout).lines().filter_map(linea).collect())
}

fn nombre(simbolos: &[(u64, String)], d: u64) -> String {
    match simbolos.partition_point(|s| s.0 <= d).checked_sub(1) {
        Some(i) => format!("{} + {:#x}", simbolos[i].1, d - simbolos[i].0),
        None => String::from("?"),
    }
}

fn cpus(b: &[u8], nucleo: Option<&Path>) -> R<String> {
    if u64_en(b, 0) != caja::FIRMA {
        return Ok(String::from("No quedó lo de las CPU.\n"));
    }
    let palabra = |n: usize| u64_en(b, n * 8);
    let (frecuencia, base) = (palabra(caja::EN_FRECUENCIA).max(1), palabra(caja::EN_NUCLEO));
    let segundos = |tsc: u64| {
        (palabra(caja::EN_NS) as f64 + (tsc as i64 - palabra(caja::EN_TSC) as i64) as f64 * 1e9 / frecuencia as f64) / 1e9
    };
    let simbolos = nucleo.map(simbolos).transpose()?.unwrap_or_default();
    let mut todas = Vec::new();
    for cpu in 0..caja::CPUS {
        let anillo = &b[caja::CABECERA + cpu * caja::POR_CPU..][..caja::POR_CPU];
        let mut v: Vec<(u64, Evento)> = anillo
            .chunks_exact(caja::BYTES_EVENTO)
            .filter(|e| u64_en(e, 0) != 0)
            .map(|e| {
                let meta = u64_en(e, 16);
                (u64_en(e, 0), Evento { tsc: u64_en(e, 8), categoria: meta as u8, tipo: (meta >> 8) as u8, extra: (meta >> 32) as u32, dato: u64_en(e, 24) })
            })
            .collect();
        v.sort_by_key(|e| e.0);
        if !v.is_empty() {
            todas.push((cpu, v));
        }
    }
    let escribir = |t: &mut String, e: &Evento| {
        let (texto, direccion) = que(e);
        let dato = if direccion { format!("{:#x}  {}", e.dato, nombre(&simbolos, e.dato.wrapping_sub(base))) } else { format!("{:#x}", e.dato) };
        let _ = writeln!(t, "{:14.7}  {texto} {dato}{}", segundos(e.tsc), if e.extra != 0 { format!("  ({:#x})", e.extra) } else { String::new() });
    };
    let mut t = String::from("== Lo último de cada CPU (segundos desde el encendido)\n");
    for (cpu, v) in &todas {
        let _ = write!(t, "cpu{cpu:<3}");
        escribir(&mut t, &v[v.len() - 1].1);
    }
    for (cpu, v) in &todas {
        let _ = writeln!(t, "\n== CPU {cpu}, los últimos {} eventos", v.len().min(EVENTOS));
        for (_, e) in &v[v.len().saturating_sub(EVENTOS)..] {
            escribir(&mut t, e);
        }
    }
    Ok(t)
}

/// Escribe junto al archivo lo que dice. `nucleo`: el de su imagen, con símbolos; si no
/// se da, el de la última hecha antes de la parada.
pub fn leer(archivo: &Path, nucleo: Option<&Path>) -> R<()> {
    let b = fs::read(archivo).map_err(|e| format!("abrir {}: {e}", archivo.display()))?;
    if b.get(..8) != Some(&caja::FIRMA_ARCHIVO[..]) {
        return Err(format!("{} no es una parada", archivo.display()));
    }
    let mut resto = &b[8..];
    let mut partes = Vec::new();
    for _ in 0..3 {
        let largo = u64_en(resto, 0) as usize;
        partes.push(resto.get(8..8 + largo).ok_or("el archivo está cortado")?);
        resto = &resto[8 + largo..];
    }
    let elegido: Option<PathBuf> = nucleo.map(Path::to_path_buf).or_else(|| crate::simbolos::nucleo_de(archivo));
    if let Some(n) = &elegido {
        println!("símbolos de {}", n.display());
    }
    for (extension, texto) in [("registro.txt", registro(partes[0])), ("cpus.txt", cpus(partes[1], elegido.as_deref())?)] {
        let ruta = archivo.with_extension(extension);
        fs::write(&ruta, texto).map_err(|e| format!("escribir {}: {e}", ruta.display()))?;
        println!("{}", ruta.display());
    }
    if !partes[2].is_empty() {
        let ruta = archivo.with_extension("volcado");
        fs::write(&ruta, partes[2]).map_err(|e| format!("escribir {}: {e}", ruta.display()))?;
        println!("{} ({} KiB)", ruta.display(), partes[2].len() >> 10);
    }
    Ok(())
}
