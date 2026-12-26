//! Qué puertos tiene la máquina cuando su VBT no se consulta: el cableado de
//! referencia de cada plataforma, más lo que el firmware dejó encendido.

use alloc::vec::Vec;

use controlador::familias::video::TipoConector;

use crate::chip::{Chip, Familia};
use crate::enchufe::Enchufe;

/// Los de referencia. El A es el panel; los demás admiten HDMI y DisplayPort, y
/// cuál es se sabe al enchufar.
pub fn de_referencia(chip: &Chip) -> Vec<Enchufe> {
    // (puerto, canal AUX, par GMBUS)
    let puertos: &[(u8, u8, u8)] = match chip.familia {
        // Sunrise Point y Kaby Point.
        Familia::Skylake | Familia::KabyLake => &[(1, 1, 5), (2, 2, 4), (3, 3, 6)],
        // Cannon Point y Comet Point.
        Familia::CoffeeLake | Familia::CometLake => &[(1, 1, 1), (2, 2, 2), (3, 3, 4)],
        Familia::Broxton | Familia::GeminiLake => &[(1, 1, 1), (2, 2, 2)],
        Familia::Dg2 => &[(1, 1, 2), (2, 2, 3), (3, 3, 4)],
        _ => &[(1, 1, 2), (2, 2, 3)],
    };
    let mut lista = Vec::new();
    // En una tarjeta no hay panel.
    if !chip.discreta {
        lista.push(Enchufe { puerto: 0, tipo: TipoConector::Edp, canal_aux: Some(0), par_gmbus: None });
    }
    lista.extend(puertos.iter().map(|&(puerto, aux, par)| Enchufe { puerto, tipo: TipoConector::Hdmi, canal_aux: Some(aux), par_gmbus: Some(par) }));
    lista
}
