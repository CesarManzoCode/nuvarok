//! Las reglas de cada país.
//!
//! Sin país conocido rige `00`, lo que se puede en todas partes: en 5 GHz solo se
//! contesta a redes que ya están ahí.

mod tabla;

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, Canal, CanalChip, CanalPermitido, Region, limite, mhz_de, Banda};

use self::tabla::{PAISES, REGLAS};

/// Desde, hasta (kHz), ancho (MHz), potencia (dBm) y banderas.
pub struct Regla(u32, u32, u16, i8, u8);

/// Banderas de una regla.
const SOLO_ESCUCHAR: u8 = 1;
const RADAR: u8 = 2;
const INTERIORES: u8 = 4;
/// El ancho puede seguir en la regla vecina.
const SE_JUNTA: u8 = 8;
const SIN_OFDM: u8 = 16;
const SIN_HE: u8 = 32;
const SIN_EHT: u8 = 64;

pub const MUNDO: [u8; 2] = *b"00";

fn buscar(pais: [u8; 2]) -> Option<(u8, &'static [Regla])> {
    let i = PAISES.binary_search_by(|p| p.0.cmp(&pais)).ok()?;
    let (_, radar, cual) = PAISES[i];
    Some((radar, REGLAS.get(usize::from(cual)).copied()?))
}

pub fn conocido(pais: [u8; 2]) -> bool {
    buscar(pais).is_some()
}

/// Los países que hay, en orden.
pub fn paises() -> impl Iterator<Item = [u8; 2]> {
    PAISES.iter().map(|p| p.0).filter(|p| *p != MUNDO)
}

/// Si un canal de `ancho` MHz que ocupa de `a` a `b` (kHz) cabe en las reglas.
fn cabe(reglas: &[Regla], a: u32, b: u32, ancho: u16) -> bool {
    if reglas.iter().any(|r| r.0 <= a && r.1 >= b && r.2 >= ancho) {
        return true;
    }
    // Sumando las que se juntan.
    let mut hasta = a;
    while hasta < b {
        match reglas.iter().filter(|r| r.4 & SE_JUNTA != 0 && r.0 <= hasta && r.1 > hasta).map(|r| r.1).max() {
            Some(n) => hasta = n,
            None => return false,
        }
    }
    true
}

/// Los canales de 20 MHz de un país (`00` si no se conoce).
pub fn region(pais: [u8; 2]) -> Region {
    let (pais, (radar, reglas)) = match buscar(pais) {
        Some(r) => (pais, r),
        None => (MUNDO, buscar(MUNDO).unwrap_or((0, &[]))),
    };
    let mut canales = Vec::new();
    let numeros = (1..=14)
        .map(|n| (Banda::G2, n))
        .chain((36..=64).step_by(4).chain((100..=144).step_by(4)).map(|n| (Banda::G5, n)))
        .chain((149..=177).step_by(4).map(|n| (Banda::G5, n)))
        .chain(core::iter::once((Banda::G6, 2)))
        .chain((1..=233).step_by(4).map(|n| (Banda::G6, n)));
    for (banda, n) in numeros {
        let Some(mhz) = mhz_de(banda, n) else { continue };
        let centro = u32::from(mhz) * 1000;
        let Some(r) = reglas.iter().find(|r| r.0 <= centro - 10_000 && r.1 >= centro + 10_000 && r.2 >= 20) else { continue };
        let mut l = 0;
        for (bandera, pone) in [
            (SOLO_ESCUCHAR, limite::SOLO_ESCUCHAR),
            // Mientras no se compruebe que no hay radares tampoco se transmite primero.
            (RADAR, limite::RADAR | limite::SOLO_ESCUCHAR),
            (INTERIORES, limite::SOLO_INTERIORES),
            (SIN_OFDM, limite::SIN_HE | limite::SIN_EHT | limite::SIN_40_ARRIBA | limite::SIN_40_ABAJO),
            (SIN_HE, limite::SIN_HE),
            (SIN_EHT, limite::SIN_EHT),
        ] {
            if r.4 & bandera != 0 {
                l |= pone;
            }
        }
        if !cabe(reglas, centro - 10_000, centro + 30_000, 40) {
            l |= limite::SIN_40_ARRIBA;
        }
        if !cabe(reglas, centro - 30_000, centro + 10_000, 40) {
            l |= limite::SIN_40_ABAJO;
        }
        for (ancho, que) in [(Ancho::M80, limite::SIN_80), (Ancho::M160, limite::SIN_160), (Ancho::M320, limite::SIN_320)] {
            let entra = super::canales::bloque(banda, mhz, ancho).is_some_and(|c| {
                let medio = u32::from(ancho.mhz()) * 500;
                let c = u32::from(c) * 1000;
                let en = |c: u32| cabe(reglas, c - medio, c + medio, ancho.mhz());
                // Los de 320 MHz se traslapan: cada canal está en dos.
                en(c) || (ancho == Ancho::M320 && en(if centro < c { c - 160_000 } else { c + 160_000 }))
            });
            if !entra {
                l |= que;
            }
        }
        canales.push(CanalPermitido { mhz, potencia_max: r.3, limites: l });
    }
    Region { pais, radar, canales }
}

/// La región con lo que además limita el chip. `propia`: el chip lleva su regla y
/// es la única que cuenta para lo que prohíbe.
pub fn cruzar(region: &Region, chip: &[CanalChip], propia: bool) -> Region {
    let mut r = Region { pais: region.pais, radar: region.radar, canales: Vec::new() };
    for c in chip.iter().filter(|c| c.limites & limite::APAGADO == 0) {
        match region.canales.iter().find(|p| p.mhz == c.mhz) {
            Some(p) => r.canales.push(CanalPermitido {
                mhz: c.mhz,
                potencia_max: p.potencia_max.min(c.potencia_max),
                limites: p.limites | c.limites,
            }),
            None if propia => r.canales.push(CanalPermitido { mhz: c.mhz, potencia_max: c.potencia_max, limites: c.limites }),
            None => {}
        }
    }
    r
}

pub fn permitido(region: &Region, mhz: u16) -> Option<&CanalPermitido> {
    region.canales.iter().find(|c| c.mhz == mhz)
}

/// Si se puede usar el canal entero; como punto de acceso (`primero`), que además
/// se pueda transmitir sin que haya nadie.
pub fn admite(region: &Region, canal: &Canal, primero: bool) -> bool {
    let veda_ancho = match canal.ancho {
        Ancho::M20SinHt | Ancho::M20 | Ancho::M40 => 0,
        Ancho::M80 | Ancho::M80Mas80 => limite::SIN_80,
        Ancho::M160 => limite::SIN_160,
        Ancho::M320 => limite::SIN_320,
    };
    let veda_40 = match canal.ancho {
        Ancho::M20SinHt | Ancho::M20 => 0,
        _ if canal.secundario_arriba() => limite::SIN_40_ARRIBA,
        _ => limite::SIN_40_ABAJO,
    };
    let trozos = canal.de_20_mhz();
    let Some(p) = permitido(region, canal.primario) else { return false };
    if p.limites & (veda_40 | veda_ancho) != 0 || trozos.is_empty() {
        return false;
    }
    let veda = limite::APAGADO | if primero { limite::SOLO_ESCUCHAR } else { 0 };
    trozos.iter().all(|m| permitido(region, *m).is_some_and(|c| c.limites & veda == 0))
}

/// La potencia que cabe en todo el canal, en dBm.
pub fn potencia(region: &Region, canal: &Canal) -> i8 {
    canal.de_20_mhz().iter().filter_map(|m| permitido(region, *m)).map(|c| c.potencia_max).min().unwrap_or(0)
}

/// Si hay que oír radares en alguna parte del canal.
pub fn con_radar(region: &Region, canal: &Canal) -> bool {
    canal.de_20_mhz().iter().any(|m| permitido(region, *m).is_some_and(|c| c.limites & limite::RADAR != 0))
}
