//! Los canales con radares (DFS), para el punto de acceso propio: oírlos antes de
//! usarlos, dejarlos si aparece uno y no volver en media hora.

use alloc::vec::Vec;

use controlador::familias::wifi::{Canal, Region};

use crate::region;

const SEGUNDO: i64 = 1_000_000_000;
/// Cuánto no se usa un canal tras ver un radar.
const VEDA: i64 = 30 * 60 * SEGUNDO;
/// Cuánto vale haberlo oído sin radares: en Europa se puede adelantar; en las demás
/// regiones solo da tiempo de empezar.
const VALE_ETSI: i64 = 24 * 3600 * SEGUNDO;
const VALE: i64 = 2 * SEGUNDO;

#[derive(Default)]
pub struct Radares {
    /// Canales de 20 MHz (MHz) y hasta cuándo.
    vedados: Vec<(u16, i64)>,
    libres: Vec<(u16, i64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paso {
    /// Se puede usar ya.
    Libre,
    /// Hay que oírlo estos milisegundos.
    Oir(u32),
    /// Hubo un radar: hasta cuándo no se puede.
    Vedado(i64),
}

impl Radares {
    pub const fn nuevos() -> Radares {
        Radares { vedados: Vec::new(), libres: Vec::new() }
    }

    pub fn puede(&mut self, region: &Region, canal: &Canal, ahora: i64) -> Paso {
        self.vedados.retain(|v| v.1 > ahora);
        self.libres.retain(|v| v.1 > ahora);
        let trozos = canal.de_20_mhz();
        if let Some(h) = self.vedados.iter().filter(|v| trozos.contains(&v.0)).map(|v| v.1).max() {
            return Paso::Vedado(h);
        }
        let faltan = trozos.iter().any(|m| {
            region::permitido(region, *m).is_some_and(|c| c.limites & controlador::familias::wifi::limite::RADAR != 0)
                && !self.libres.iter().any(|l| l.0 == *m)
        });
        if !faltan {
            return Paso::Libre;
        }
        // En Europa los radares del clima (5600 a 5650 MHz) se oyen diez minutos.
        let clima = region.radar == 2 && trozos.iter().any(|m| m + 10 > 5600 && m - 10 < 5650);
        Paso::Oir(if clima { 600_000 } else { 60_000 })
    }

    pub fn libre(&mut self, region: &Region, canal: &Canal, ahora: i64) {
        let vale = if region.radar == 2 { VALE_ETSI } else { VALE };
        for m in canal.de_20_mhz() {
            self.libres.push((m, ahora.saturating_add(vale)));
        }
    }

    /// Se vio un radar en `mhz`: se veda todo el canal en uso.
    pub fn radar(&mut self, mhz: u16, canal: Option<&Canal>, ahora: i64) {
        let trozos = canal.map(Canal::de_20_mhz).filter(|t| t.contains(&mhz)).unwrap_or_else(|| alloc::vec![mhz]);
        self.libres.retain(|l| !trozos.contains(&l.0));
        self.vedados.extend(trozos.into_iter().map(|m| (m, ahora.saturating_add(VEDA))));
    }
}
