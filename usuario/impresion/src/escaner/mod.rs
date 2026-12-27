//! Los escáneres: eSCL y WSD-Scan (por red, y eSCL también por USB) y SANE por
//! red. Cada uno dice lo que sabe hacer y entrega las páginas como imágenes.

pub mod escl;
pub mod sane;
pub mod wsd;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::documento::Documento;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fuente {
    #[default]
    Plana,
    Alimentador,
    /// El alimentador por las dos caras.
    AlimentadorDoble,
}

impl Fuente {
    pub fn nombre(self) -> &'static str {
        match self {
            Fuente::Plana => "plana",
            Fuente::Alimentador => "alimentador",
            Fuente::AlimentadorDoble => "alimentador-doble",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Modo {
    #[default]
    Color,
    Gris,
    BlancoNegro,
}

impl Modo {
    pub fn nombre(self) -> &'static str {
        match self {
            Modo::Color => "color",
            Modo::Gris => "gris",
            Modo::BlancoNegro => "bn",
        }
    }
}

/// Lo pedido para un escaneo.
#[derive(Clone, Copy, Debug, Default)]
pub struct Ajustes {
    pub fuente: Fuente,
    pub modo: Modo,
    /// Puntos por pulgada; 0, el de siempre (300).
    pub ppp: u32,
    /// Toda la superficie, rápido y a baja resolución.
    pub vista_previa: bool,
}

/// La resolución que se pide, entre las que el escáner tiene (vacía, cualquiera).
pub fn resolucion(ajustes: &Ajustes, hay: &[u32]) -> u32 {
    let pedida = if ajustes.vista_previa { 75 } else if ajustes.ppp == 0 { 300 } else { ajustes.ppp };
    hay.iter().copied().min_by_key(|&r| (r.abs_diff(pedida), r)).unwrap_or(pedida)
}

/// Lo que se hace con cada página según llega.
pub type Entregar<'a> = dyn FnMut(&str, Documento) -> Result<(), String> + 'a;

/// Lo que admite una de las entradas del escáner.
#[derive(Clone, Debug, Default)]
pub struct Entrada {
    pub fuente: Fuente,
    pub modos: Vec<Modo>,
    pub resoluciones: Vec<u32>,
    /// El área máxima, en las unidades del protocolo.
    pub ancho: u32,
    pub alto: u32,
    pub formatos: Vec<String>,
}

pub fn describir_entradas(entradas: &[Entrada], unidades_por_pulgada: u32) -> String {
    let mut texto = String::new();
    for e in entradas {
        let modos: Vec<&str> = e.modos.iter().map(|m| m.nombre()).collect();
        let ppp: Vec<String> = e.resoluciones.iter().map(|r| format!("{}", r)).collect();
        texto.push_str(&format!("fuente={} color={} ppp={}", e.fuente.nombre(), modos.join(","), ppp.join(",")));
        if unidades_por_pulgada > 0 && e.ancho > 0 && e.alto > 0 {
            let mm = |u: u32| u64::from(u) * 254 / (u64::from(unidades_por_pulgada) * 10);
            texto.push_str(&format!(" área={}x{}mm", mm(e.ancho), mm(e.alto)));
        }
        texto.push('\n');
    }
    texto
}

/// La entrada que sirve para lo pedido.
pub fn entrada<'a>(entradas: &'a [Entrada], ajustes: &Ajustes) -> Result<&'a Entrada, String> {
    let e = entradas
        .iter()
        .find(|e| e.fuente == ajustes.fuente)
        .ok_or_else(|| format!("el escáner no tiene fuente={}", ajustes.fuente.nombre()))?;
    if !e.modos.is_empty() && !e.modos.contains(&ajustes.modo) {
        return Err(format!("el escáner no tiene color={} en esa fuente", ajustes.modo.nombre()));
    }
    Ok(e)
}
