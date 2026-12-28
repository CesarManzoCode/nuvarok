//! Cómo se escribe lo que se fija de la energía de una gráfica (`grafica.*`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Puntos de una curva de ventilador como mucho.
const PUNTOS: usize = 16;
/// La temperatura más alta que se admite en una curva, en grados.
const GRADOS: u32 = 150;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ventilador {
    Automatico,
    Fijo(u8),
    /// Grados y por ciento, de menor a mayor temperatura.
    Curva(Vec<(u32, u8)>),
}

fn numero(v: &str, desde: u32, hasta: u32) -> Option<u32> {
    v.trim().parse().ok().filter(|n| (desde..=hasta).contains(n))
}

fn porciento(v: &str) -> Option<u8> {
    let v = v.trim();
    numero(v.strip_suffix('%').unwrap_or(v), 0, 100).map(|n| n as u8)
}

/// `automatico`, un por ciento, o `GRADOS:PORCIENTO` separados por comas.
pub fn ventilador(v: &str) -> Option<Ventilador> {
    if v == "automatico" {
        return Some(Ventilador::Automatico);
    }
    if !v.contains(':') {
        return porciento(v).map(Ventilador::Fijo);
    }
    let puntos = v
        .split(',')
        .map(|p| {
            let (grados, cuanto) = p.split_once(':')?;
            Some((numero(grados, 0, GRADOS)?, porciento(cuanto)?))
        })
        .collect::<Option<Vec<_>>>()?;
    let en_orden = puntos.windows(2).all(|p| p[0].0 < p[1].0);
    (en_orden && puntos.len() <= PUNTOS).then_some(Ventilador::Curva(puntos))
}

/// `fabrica` (`Some(None)`) o vatios.
pub fn potencia(v: &str) -> Option<Option<u32>> {
    if v == "fabrica" {
        return Some(None);
    }
    numero(v, 1, 2000).map(Some)
}

/// `fabrica` (`Some(None)`) o `MINIMO-MAXIMO` en MHz.
pub fn tramo(v: &str) -> Option<Option<(u32, u32)>> {
    if v == "fabrica" {
        return Some(None);
    }
    let (a, b) = v.split_once('-')?;
    let (minimo, maximo) = (numero(a, 1, 0xffff)?, numero(b, 1, 0xffff)?);
    (minimo <= maximo).then_some(Some((minimo, maximo)))
}

/// Como se deja escrito en el archivo.
pub fn escribir_ventilador(v: &Ventilador) -> String {
    match v {
        Ventilador::Automatico => String::from("automatico"),
        Ventilador::Fijo(p) => format!("{}%", p),
        Ventilador::Curva(puntos) => puntos.iter().map(|(g, p)| format!("{}:{}", g, p)).collect::<Vec<_>>().join(", "),
    }
}
