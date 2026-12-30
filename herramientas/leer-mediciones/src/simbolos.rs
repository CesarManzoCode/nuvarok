//! De direcciones a funciones y líneas, con `llvm-addr2line`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::UNIX_EPOCH;

use comun::medicion::{SUMA_INICIAL, modo, sumar};

use crate::R;
use crate::lectura::{Medicion, Pila};

const PAGINA: usize = 4096;

/// Guarda cada programa completo con la huella del que va en la imagen, que es
/// la que dice la medición (de sus páginas enteras).
pub fn preparar(paquete: &Path, completos: &Path, destino: &Path) -> R<()> {
    for e in fs::read_dir(paquete).map_err(|e| format!("{}: {e}", paquete.display()))? {
        let e = e.map_err(|e| e.to_string())?;
        let nombre = e.file_name().to_string_lossy().into_owned();
        let completo = completos.join(&nombre);
        if !completo.exists() {
            continue;
        }
        let mut b = fs::read(e.path()).map_err(|e| e.to_string())?;
        b.resize(b.len().next_multiple_of(PAGINA), 0);
        fs::copy(&completo, destino.join(format!("{:016x}-{nombre}", sumar(SUMA_INICIAL, &b)))).map_err(|e| format!("copiar {nombre}: {e}"))?;
    }
    Ok(())
}

pub fn buscar(carpeta: &Path, huella: u64) -> Option<PathBuf> {
    let inicio = format!("{huella:016x}-");
    fs::read_dir(carpeta).ok()?.flatten().find(|e| e.file_name().to_string_lossy().starts_with(&inicio)).map(|e| e.path())
}

/// El de un programa que no viene con huella: `inicio` no se recibe a sí mismo.
pub fn buscar_nombre(carpeta: &Path, nombre: &str) -> Option<PathBuf> {
    let igual = |n: &str| n.split_once('-').is_some_and(|(_, n)| n == nombre);
    fs::read_dir(carpeta).ok()?.flatten().find(|e| igual(&e.file_name().to_string_lossy())).map(|e| e.path())
}

/// Las carpetas de símbolos que se guardan: la de la última imagen y las de antes.
fn imagenes() -> Vec<PathBuf> {
    let imagen = crate::nombres::raiz().join("imagen");
    let antes = fs::read_dir(imagen.join("simbolos-anteriores")).into_iter().flatten().flatten().map(|e| e.path());
    std::iter::once(imagen.join("simbolos")).chain(antes).collect()
}

/// El núcleo de la última imagen hecha antes de una parada, por la hora de su nombre (la
/// del arranque siguiente).
pub fn nucleo_de(parada: &Path) -> Option<PathBuf> {
    let s: u64 = parada.file_stem()?.to_str()?.strip_prefix(comun::medicion::caja::PREFIJO)?.parse().ok()?;
    let hecha = |c: &PathBuf| Some(fs::metadata(c.join("nucleo")).ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs());
    let elegida = imagenes().into_iter().filter_map(|c| Some((hecha(&c)?, c))).filter(|x| x.0 <= s).max_by_key(|x| x.0)?;
    Some(elegida.1.join("nucleo"))
}

/// Copia los símbolos de la imagen que tenía esos ejecutables en `sesion` (hora de
/// pared en ns). Devuelve los que no se hallaron.
pub fn copiar(ejecutables: &[(u64, String)], sesion: u64, destino: &Path) -> R<Vec<String>> {
    fs::create_dir_all(destino).map_err(|e| format!("crear {}: {e}", destino.display()))?;
    // La que más tenga y, entre iguales, la última que ya estaba hecha.
    let valor = |c: &PathBuf| {
        let hecha = fs::metadata(c.join("nucleo")).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as u64);
        (ejecutables.iter().filter(|e| buscar(c, e.0).is_some()).count(), hecha <= sesion, hecha)
    };
    let imagen = imagenes().into_iter().max_by_key(valor).ok_or("no hay símbolos de ninguna imagen")?;
    let mut faltan = Vec::new();
    let mut van = vec![imagen.join("nucleo")];
    van.extend(buscar_nombre(&imagen, "inicio"));
    for (huella, nombre) in ejecutables {
        match buscar(&imagen, *huella) {
            Some(s) => van.push(s),
            None => faltan.push(nombre.clone()),
        }
    }
    for s in van {
        fs::copy(&s, destino.join(s.file_name().unwrap())).map_err(|e| format!("copiar {}: {e}", s.display()))?;
    }
    Ok(faltan)
}

/// Un punto del código: la función (sin sus parámetros genéricos) y la línea.
#[derive(Clone)]
pub struct Punto {
    pub funcion: String,
    pub linea: String,
}

pub struct Simbolos {
    /// Archivo de símbolos de cada proceso.
    archivos: BTreeMap<u64, PathBuf>,
    /// Lo de cada dirección, de la función más de adentro a la que la contiene.
    puntos: HashMap<(PathBuf, u64), Vec<Punto>>,
}

fn sin_genericos(nombre: &str) -> String {
    // `<A as B>::f` conserva su forma; los `::<…>` sobran.
    let mut salida = String::new();
    let mut resto = nombre;
    while let Some(i) = resto.find("::<") {
        salida.push_str(&resto[..i]);
        let (mut hondo, mut fin) = (0, resto.len());
        for (k, c) in resto[i + 2..].char_indices() {
            match c {
                '<' => hondo += 1,
                '>' if !resto[..i + 2 + k].ends_with('-') => hondo -= 1,
                _ => {}
            }
            if hondo == 0 {
                fin = i + 2 + k + c.len_utf8();
                break;
            }
        }
        resto = &resto[fin..];
    }
    salida + resto
}

impl Simbolos {
    pub fn de(m: &Medicion, carpeta: &Path) -> R<Simbolos> {
        let carpeta = carpeta.join("simbolos");
        let mut archivos = BTreeMap::new();
        archivos.insert(0, carpeta.join("nucleo"));
        let por_nombre = |nombre: &str| {
            m.ejecutables
                .iter()
                .find(|(_, e)| e.eq_ignore_ascii_case(nombre) || e.to_ascii_lowercase().strip_suffix(".elf") == Some(&nombre.to_ascii_lowercase()))
                .map_or_else(|| buscar_nombre(&carpeta, nombre), |(huella, _)| buscar(&carpeta, *huella))
        };
        let mut por_base = HashMap::new();
        for (proceso, (nombre, base)) in m.programas.iter().filter(|(p, _)| **p != 0) {
            if let Some(a) = por_nombre(nombre) {
                por_base.insert(*base, a.clone());
                archivos.insert(*proceso, a);
            }
        }
        // Los procesos de los programas de Linux comparten la imagen de `linux`.
        for (proceso, (_, base)) in &m.programas {
            if !archivos.contains_key(proceso)
                && let Some(a) = por_base.get(base)
            {
                archivos.insert(*proceso, a.clone());
            }
        }
        let mut s = Simbolos { archivos, puntos: HashMap::new() };
        let mut pedir: BTreeMap<PathBuf, BTreeSet<u64>> = BTreeMap::new();
        for p in m.pilas.iter().filter(|p| p.veces != 0) {
            for i in 0..p.direcciones.len() {
                if let Some((a, d)) = s.lugar(m, p, i) {
                    pedir.entry(a).or_default().insert(d);
                }
            }
        }
        for (archivo, direcciones) in pedir {
            s.resolver(&archivo, &direcciones)?;
        }
        Ok(s)
    }

    /// El archivo y la dirección en él del marco `i` de una pila.
    fn lugar(&self, m: &Medicion, p: &Pila, i: usize) -> Option<(PathBuf, u64)> {
        let del_nucleo = i < p.nucleo;
        if !del_nucleo && p.modo == modo::HUESPED {
            return None;
        }
        let proceso = if del_nucleo { 0 } else { p.proceso };
        let base = m.programas.get(&proceso)?.1;
        let d = p.direcciones[i].checked_sub(base)?;
        // Menos la punta, son direcciones de vuelta: la llamada está justo antes.
        let punta = i == 0 && p.clase == comun::medicion::clase::MUESTRA || !del_nucleo && i == p.nucleo;
        Some((self.archivos.get(&proceso)?.clone(), if punta { d } else { d.saturating_sub(1) }))
    }

    fn resolver(&mut self, archivo: &Path, direcciones: &BTreeSet<u64>) -> R<()> {
        let mut hijo = Command::new("llvm-addr2line")
            .args(["-a", "-f", "-i", "-C", "-e"])
            .arg(archivo)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("llvm-addr2line: {e}"))?;
        let mut entrada = hijo.stdin.take().unwrap();
        let texto: String = direcciones.iter().map(|d| format!("{d:#x}\n")).collect();
        let escribe = std::thread::spawn(move || entrada.write_all(texto.as_bytes()));
        let salida = hijo.wait_with_output().map_err(|e| e.to_string())?;
        escribe.join().unwrap().map_err(|e| format!("llvm-addr2line: {e}"))?;
        let raiz = format!("{}/", crate::nombres::raiz().display());
        let salida = String::from_utf8_lossy(&salida.stdout).into_owned();
        let mut lineas = salida.lines().peekable();
        while let Some(l) = lineas.next() {
            let Some(d) = l.strip_prefix("0x").and_then(|h| u64::from_str_radix(h, 16).ok()) else { continue };
            let mut puntos = Vec::new();
            while let Some(funcion) = lineas.next_if(|l| !l.starts_with("0x")) {
                let linea = lineas.next().unwrap_or("??:0");
                let linea = linea.split(" (discriminator").next().unwrap_or(linea);
                puntos.push(Punto { funcion: sin_genericos(funcion), linea: linea.replace(&raiz, "") });
            }
            self.puntos.insert((archivo.to_path_buf(), d), puntos);
        }
        Ok(())
    }

    /// Las funciones de una pila, de la que corría a la primera, con las
    /// incrustadas. La marca es del lado del núcleo.
    pub fn pila(&self, m: &Medicion, p: &Pila) -> Vec<(bool, Punto)> {
        let mut v = Vec::new();
        for i in 0..p.direcciones.len() {
            let del_nucleo = i < p.nucleo;
            let hallado = self.lugar(m, p, i).and_then(|l| self.puntos.get(&l)).filter(|p| !p.is_empty());
            match hallado {
                Some(puntos) => v.extend(puntos.iter().map(|x| (del_nucleo, x.clone()))),
                None => {
                    let que = if p.modo == modo::HUESPED && !del_nucleo { "código del programa de Linux" } else { "?" };
                    v.push((del_nucleo, Punto { funcion: format!("{que} {:#x}", p.direcciones[i]), linea: "?".into() }));
                }
            }
        }
        v
    }
}
