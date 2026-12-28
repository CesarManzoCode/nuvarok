//! Cuándo hay que vigilar un canal por radares. Cómo se detectan es de cada
//! chip.

use controlador::familias::wifi::{Canal, Region, limite};

/// Las regiones que saben los detectores, con el número de `Region::radar`.
pub fn hay_region(region: Option<&Region>) -> bool {
    region.is_some_and(|r| (1..=3).contains(&r.radar))
}

/// Si en ese canal hay que comprobar que no haya radares.
pub fn pide_vigilar(region: Option<&Region>, canal: &Canal) -> bool {
    hay_region(region)
        && region.is_some_and(|r| canal.de_20_mhz().iter().any(|m| r.canales.iter().any(|c| c.mhz == *m && c.limites & limite::RADAR != 0)))
}
