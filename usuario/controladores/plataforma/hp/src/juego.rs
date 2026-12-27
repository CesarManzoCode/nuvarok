//! El perfil de energía de las Omen y las Victus, que depende de la placa: con
//! qué números se pide y dónde dice el controlador embebido cuál está puesto
//! (I-116).

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use controlador::buses::concesion::Embebido;
use controlador::familias::plataforma::{Lectura, Perfil, Perfiles};
use controlador::{Causa, Fallo};
use marcas::fuera;

use crate::{DE_JUEGO, Hp};

const FIJAR_PERFIL: u32 = 0x1a;
const DISENO: u32 = 0x28;
const LEER_GRAFICA: u32 = 0x21;
const FIJAR_GRAFICA: u32 = 0x22;
/// Del controlador embebido.
const PERFIL_PUESTO: u8 = 0x95;
const PERFIL_PUESTO_S: u8 = 0x59;
const BANDERAS: u8 = 0x62;
const TEMPORIZADOR: u8 = 0x63;
const SIN_TEMPORIZADOR: u8 = 0x02;
const TURBO: u8 = 0x04;

const OMEN: &[&str] = &[
    "84DA", "84DB", "84DC", "8572", "8573", "8574", "8575", "8600", "8601", "8602", "8603", "8604", "8605", "8606", "8607",
    "860A", "8746", "8747", "8748", "8749", "874A", "8786", "8787", "8788", "878A", "878B", "878C", "87B5", "886B", "886C",
    "88C8", "88CB", "88D1", "88F4", "88F5", "88F6", "88F7", "88FD", "88FE", "88FF", "8900", "8901", "8902", "8912", "8917",
    "8918", "8949", "894A", "89EB", "8A15", "8A17", "8A18", "8A42", "8A43", "8BAD", "8C58", "8E41",
];
const OMEN_VERSION_0: &[&str] = &["8607", "8746", "8747", "8748", "8749", "874A"];
/// Las que vuelven solas a equilibrado si no se para su temporizador.
const OMEN_CON_TEMPORIZADOR: &[&str] = &["8A15", "8A17", "8A42", "8BAD"];
const VICTUS: &[&str] = &["88EE", "88F8", "8A25", "8A26"];

/// Las de después: cómo dicen y cómo piden el perfil.
#[derive(Clone, Copy)]
struct Numeros {
    rendimiento: u8,
    equilibrado: u8,
    bajo: u8,
    /// Dónde dice el controlador embebido cuál está puesto.
    puesto: Option<u8>,
}

const PLANOS: Numeros = Numeros { rendimiento: 1, equilibrado: 0, bajo: 0, puesto: None };
const CON_SILENCIOSO: Numeros = Numeros { rendimiento: 1, equilibrado: 0, bajo: 3, puesto: Some(PERFIL_PUESTO) };
const UNO: Numeros = Numeros { rendimiento: 0x31, equilibrado: 0x30, bajo: 0x30, puesto: Some(PERFIL_PUESTO_S) };
const UNO_ANTERIOR: Numeros = Numeros { rendimiento: 0x31, equilibrado: 0x30, bajo: 0x30, puesto: Some(PERFIL_PUESTO) };
const UNO_SIN_REGISTRO: Numeros = Numeros { rendimiento: 0x31, equilibrado: 0x30, bajo: 0x30, puesto: None };

const POSTERIORES: &[(&str, Numeros)] = &[
    ("88D2", UNO_ANTERIOR), ("8902", UNO_ANTERIOR), ("8A3D", CON_SILENCIOSO), ("8A44", UNO_ANTERIOR),
    ("8A4D", UNO_ANTERIOR), ("8BAA", UNO), ("8BA9", UNO), ("8BAB", UNO), ("8B2F", PLANOS), ("8BB3", UNO_SIN_REGISTRO),
    ("8BBE", PLANOS), ("8BC2", UNO), ("8BCA", UNO), ("8BCD", UNO), ("8BD4", PLANOS), ("8BD5", PLANOS), ("8C30", PLANOS),
    ("8C76", UNO), ("8C77", UNO), ("8C78", UNO), ("8C99", PLANOS), ("8C9A", PLANOS), ("8C9C", PLANOS), ("8CC0", UNO),
    ("8D24", UNO_ANTERIOR), ("8D26", UNO_ANTERIOR), ("8D3F", UNO_ANTERIOR), ("8D40", UNO_SIN_REGISTRO),
    ("8D41", UNO_SIN_REGISTRO), ("8D42", UNO_SIN_REGISTRO), ("8D87", UNO_SIN_REGISTRO), ("8D88", UNO_SIN_REGISTRO),
    ("8DD0", UNO_SIN_REGISTRO), ("8DD6", UNO_SIN_REGISTRO), ("8DE1", PLANOS), ("8E35", UNO_ANTERIOR),
    ("8E41", UNO_ANTERIOR), ("8F06", UNO_ANTERIOR), ("8F1C", UNO_ANTERIOR), ("8F21", UNO_ANTERIOR),
];

#[derive(Clone, Copy)]
enum Clase {
    Omen { version: u8, temporizador: bool },
    Victus,
    Posterior(Numeros),
}

pub struct Juego {
    clase: Clase,
    ec: Box<dyn Embebido>,
    /// El último pedido, para las que no dicen cuál tienen.
    pedido: Option<Perfil>,
}

/// El de la placa, si es una de las que lo tienen.
pub fn buscar(h: &Hp, placa: &str, ec: Box<dyn Embebido>) -> Result<Option<Juego>, Fallo> {
    let clase = if OMEN.contains(&placa) {
        let version = if OMEN_VERSION_0.contains(&placa) {
            0
        } else {
            let r = h.consulta(DE_JUEGO, DISENO, &[0; 8], 8)?;
            r.get(3).copied().unwrap_or(0xff)
        };
        if version > 1 {
            return Err(Fallo::no_soportado("la versión de perfiles que dice esta Omen"));
        }
        Clase::Omen { version, temporizador: OMEN_CON_TEMPORIZADOR.contains(&placa) }
    } else if VICTUS.contains(&placa) {
        Clase::Victus
    } else if let Some((_, n)) = POSTERIORES.iter().find(|p| p.0 == placa) {
        Clase::Posterior(*n)
    } else {
        return Ok(None);
    };
    Ok(Some(Juego { clase, ec, pedido: None }))
}

impl Juego {
    /// Los giros de estas van por otra consulta.
    pub fn es_posterior(&self) -> bool {
        matches!(self.clase, Clase::Posterior(_))
    }

    fn tabla(&self) -> Vec<(Perfil, u8)> {
        match self.clase {
            Clase::Omen { version: 0, .. } => vec![(Perfil::Fresco, 2), (Perfil::Equilibrado, 0), (Perfil::Rendimiento, 1)],
            Clase::Omen { .. } => vec![(Perfil::Fresco, 0x50), (Perfil::Equilibrado, 0x30), (Perfil::Rendimiento, 0x31)],
            Clase::Victus => vec![(Perfil::Silencioso, 3), (Perfil::Equilibrado, 0), (Perfil::Rendimiento, 1)],
            Clase::Posterior(n) => {
                vec![(Perfil::BajoConsumo, n.bajo), (Perfil::Equilibrado, n.equilibrado), (Perfil::Rendimiento, n.rendimiento)]
            }
        }
    }

    pub fn leer(&self, h: &Hp) -> Result<Lectura, Fallo> {
        let tabla = self.tabla();
        let registro = match self.clase {
            Clase::Posterior(n) => n.puesto,
            _ => Some(PERFIL_PUESTO),
        };
        let mut actual = self.pedido;
        if let Some(r) = registro {
            let v = self.ec.leer(r)?;
            // Algunas arrancan diciendo 0 o 1 en vez de 0x30 o 0x31.
            let v = match (self.clase, v) {
                (Clase::Posterior(n), 0 | 1) if n.equilibrado == 0x30 => 0x30 + v,
                _ => v,
            };
            actual = tabla.iter().find(|p| p.1 == v).map(|p| p.0);
            // Bajo consumo y equilibrado comparten número: los distingue la gráfica.
            if let Clase::Posterior(n) = self.clase {
                if n.bajo == n.equilibrado && v == n.equilibrado {
                    let g = h.consulta(DE_JUEGO, LEER_GRAFICA, &[0; 4], 4)?;
                    let bajo = g.get(1).copied().unwrap_or(1) == 0;
                    actual = Some(if bajo { Perfil::BajoConsumo } else { Perfil::Equilibrado });
                }
            }
        }
        Ok(Lectura::Perfiles(Perfiles {
            disponibles: tabla.iter().map(|p| p.0).collect(),
            actual: actual.unwrap_or(Perfil::Personalizado),
        }))
    }

    pub fn fijar(&mut self, h: &Hp, perfil: Perfil) -> Result<(), Fallo> {
        let numero = self.tabla().iter().find(|p| p.0 == perfil).map(|p| p.1).ok_or_else(|| fuera("perfil"))?;
        h.consulta(DE_JUEGO, FIJAR_PERFIL, &[0xff, numero], 0)?;
        match self.clase {
            Clase::Omen { temporizador: true, .. } => {
                self.ec.escribir(TEMPORIZADOR, 0)?;
                let banderas = if perfil == Perfil::Rendimiento { SIN_TEMPORIZADOR | TURBO } else { 0 };
                self.ec.escribir(BANDERAS, banderas)?;
            }
            Clase::Posterior(_) => {
                // La temperatura de frenado de la gráfica se deja como está.
                let actual = h.consulta(DE_JUEGO, LEER_GRAFICA, &[0; 4], 4)?;
                let frenado = actual.get(3).copied().ok_or_else(|| Fallo::nuevo(Causa::Protocolo, "respuesta corta"))?;
                let turbo = u8::from(perfil == Perfil::Rendimiento);
                let reparto = u8::from(perfil != Perfil::BajoConsumo);
                h.consulta(DE_JUEGO, FIJAR_GRAFICA, &[turbo, reparto, 1, frenado], 0)?;
            }
            _ => {}
        }
        self.pedido = Some(perfil);
        Ok(())
    }
}
