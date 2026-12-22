//! Rutas y comodines.

use alloc::string::String;
use alloc::vec::Vec;

use crate::analisis::Letra;

/// La ruta absoluta de `ruta` vista desde `en`, sin `.` ni `..` (se resuelven
/// por el texto, como hace `ir`).
pub fn absoluta(en: &str, ruta: &str) -> String {
    let mut partes: Vec<&str> = Vec::new();
    let base = if ruta.starts_with('/') { "" } else { en };
    for p in base.split('/').chain(ruta.split('/')) {
        match p {
            "" | "." => {}
            ".." => {
                partes.pop();
            }
            p => partes.push(p),
        }
    }
    let mut s = String::new();
    for p in &partes {
        s.push('/');
        s.push_str(p);
    }
    if s.is_empty() {
        s.push('/');
    }
    s
}

pub fn nombre(ruta: &str) -> &str {
    ruta.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

pub fn unir(directorio: &str, nombre: &str) -> String {
    let mut s = String::from(directorio.trim_end_matches('/'));
    s.push('/');
    s.push_str(nombre);
    s
}

/// `*` es cualquier tramo y `?` un carácter.
pub fn coincide(patron: &[Letra], nombre: &str) -> bool {
    let n: Vec<char> = nombre.chars().collect();
    let (mut i, mut j) = (0, 0);
    // Dónde volver si lo que sigue a la última estrella no cuadra.
    let mut estrella: Option<(usize, usize)> = None;
    while j < n.len() {
        match patron.get(i) {
            Some(l) if l.comodin && l.c == '*' => {
                estrella = Some((i, j));
                i += 1;
            }
            Some(l) if (l.comodin && l.c == '?') || l.c == n[j] => {
                i += 1;
                j += 1;
            }
            _ => match estrella {
                Some((e, k)) => {
                    estrella = Some((e, k + 1));
                    i = e + 1;
                    j = k + 1;
                }
                None => return false,
            },
        }
    }
    patron[i..].iter().all(|l| l.comodin && l.c == '*')
}

/// Los nombres que cuadran con un patrón, escritos como se escribió el patrón
/// (relativo si era relativo). `listar` da los nombres de un directorio dado
/// por su ruta absoluta; lo oculto solo cuadra si el tramo empieza por punto.
/// Sin comodines o sin coincidencias, queda la palabra tal cual.
pub fn expandir(palabra: &[Letra], en: &str, listar: &mut dyn FnMut(&str) -> Vec<String>) -> Vec<String> {
    let literal: String = palabra.iter().map(|l| l.c).collect();
    if !palabra.iter().any(|l| l.comodin) {
        return alloc::vec![literal];
    }
    let raiz = palabra.first().is_some_and(|l| l.c == '/');
    let mut hechos: Vec<String> = alloc::vec![String::from(if raiz { "/" } else { "" })];
    let tramos: Vec<&[Letra]> = palabra.split(|l| l.c == '/').filter(|t| !t.is_empty()).collect();
    for (i, tramo) in tramos.iter().enumerate() {
        let ultimo = i + 1 == tramos.len();
        let mut siguientes = Vec::new();
        for hecho in &hechos {
            let pegar = |n: &str| {
                let mut s = hecho.clone();
                s.push_str(n);
                if !ultimo {
                    s.push('/');
                }
                s
            };
            if tramo.iter().any(|l| l.comodin) {
                let punto = tramo[0].c == '.';
                let mut nombres = listar(&absoluta(en, hecho));
                nombres.sort();
                siguientes.extend(
                    nombres.iter().filter(|n| (punto || !n.starts_with('.')) && coincide(tramo, n)).map(|n| pegar(n)),
                );
            } else {
                let fijo: String = tramo.iter().map(|l| l.c).collect();
                // Un tramo fijo después de un comodín tiene que existir.
                if !ultimo || listar(&absoluta(en, hecho)).iter().any(|n| *n == fijo) || fijo == "." || fijo == ".." {
                    siguientes.push(pegar(&fijo));
                }
            }
        }
        hechos = siguientes;
    }
    if hechos.is_empty() { alloc::vec![literal] } else { hechos }
}
