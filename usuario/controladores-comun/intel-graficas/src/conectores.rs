//! Qué puertos tiene la máquina: lo que dice su VBT (`intel-pantalla`) y, si no
//! se puede leer, el cableado de referencia de cada plataforma. A eso se suma
//! después lo que el firmware dejó encendido.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::{Aparato, Recurso};
use controlador::familias::video::TipoConector;
use controlador::modulo::Diario;
use intel_pantalla::opregion::OpRegion;
use intel_pantalla::vbt::{self, Pines};

use crate::chip::{Chip, Familia};
use crate::enchufe::Enchufe;

/// Cómo numera pines y canales el VBT de cada plataforma.
fn pines(familia: Familia) -> Pines {
    use Familia::*;
    match familia {
        Skylake | KabyLake | Broxton | GeminiLake | Dg1 => Pines::Directo,
        CoffeeLake | CometLake => Pines::Cnp,
        IceLake | ElkhartLake | JasperLake | TigerLake | Dg2 => Pines::Icp,
        RocketLake => Pines::RklTgp,
        AlderLakeS | RaptorLakeS => Pines::AdlS,
        _ => Pines::AdlP,
    }
}

/// El DDI de la letra que usa el VBT, que en algunas plataformas no coincide.
fn puerto_de(familia: Familia, letra: u8) -> u8 {
    use Familia::*;
    match familia {
        // El VBT numera por PHY: C y D son USB-C 1 y 2.
        RocketLake | Dg1 if letra >= 2 => letra + 1,
        AlderLakeS | RaptorLakeS if letra >= 1 => letra + 2,
        // Desde Alder Lake P, D y E son los puertos 7 y 8, y F a I, USB-C 1 a 4.
        AlderLakeP | AlderLakeN | RaptorLakeP | Dg2 | MeteorLake | ArrowLake | LunarLake | Battlemage | PantherLake => match letra {
            0..=2 => letra,
            3 | 4 => letra + 4,
            _ => letra - 2,
        },
        _ => letra,
    }
}

fn del_vbt(t: &vbt::Vbt, chip: &Chip) -> Vec<Enchufe> {
    let pines = pines(chip.familia);
    let mut lista: Vec<Enchufe> = Vec::new();
    for h in &t.hijos {
        let Some(letra) = h.letra() else { continue };
        if h.es_crt() || h.es_dsi() || h.es_lvds() || !(h.es_dp() || h.es_dvi()) {
            continue;
        }
        let puerto = puerto_de(chip.familia, letra);
        // Los canales de DG1 se numeran como los de Rocket Lake.
        let tabla_aux = if chip.familia == Familia::Dg1 { Pines::RklTgp } else { pines };
        let canal = if h.aux == 0 { Some(puerto) } else { tabla_aux.aux(h.aux) };
        let par = pines.gmbus(h.pin_ddc);
        let tipo = if h.es_edp() {
            TipoConector::Edp
        } else if h.usb_c {
            TipoConector::UsbC
        } else if h.es_hdmi() {
            TipoConector::Hdmi
        } else if h.es_dp() {
            TipoConector::DisplayPort
        } else {
            TipoConector::Dvi
        };
        let nuevo = Enchufe {
            puerto,
            tipo,
            canal_aux: canal.filter(|_| h.es_dp()),
            par_gmbus: par.filter(|_| h.es_dvi()),
            tbt: false,
            pantalla: chip.pantalla,
        };
        // Un puerto de doble modo puede venir en dos entradas.
        match lista.iter_mut().find(|e| e.puerto == puerto) {
            Some(e) => {
                e.canal_aux = e.canal_aux.or(nuevo.canal_aux);
                e.par_gmbus = e.par_gmbus.or(nuevo.par_gmbus);
            }
            None => lista.push(nuevo),
        }
    }
    // El panel primero.
    lista.sort_by_key(|e| (e.tipo != TipoConector::Edp, e.puerto));
    lista
}

pub fn de_la_maquina(aparato: &Aparato, chip: &Chip, recursos: &[(String, Recurso)], diario: &mut Diario) -> Vec<Enchufe> {
    let fisica = recursos.iter().find(|(n, _)| n == "memoria-fisica").map(|(_, r)| r);
    let opregion = match OpRegion::abrir(aparato, fisica) {
        Ok(o) => o,
        Err(f) => {
            diario.avisar(format!("FALLO al leer el OpRegion: {f}"));
            None
        }
    };
    match vbt::obtener(fisica, opregion.as_ref()) {
        Ok((t, origen)) => {
            diario.anotar(format!("VBT {} de {origen}", t.version));
            let lista = del_vbt(&t, chip);
            if !lista.is_empty() {
                return lista;
            }
            diario.avisar("el VBT no describe puertos digitales: se usa el cableado de referencia");
        }
        Err(f) => diario.avisar(format!("sin VBT ({f}): se usa el cableado de referencia de la plataforma")),
    }
    de_referencia(chip)
}

/// El A es el panel; los demás admiten HDMI y DisplayPort, y cuál es se sabe al
/// enchufar.
fn de_referencia(chip: &Chip) -> Vec<Enchufe> {
    use Familia::*;
    // (puerto, canal AUX, par GMBUS)
    let puertos: &[(u8, u8, u8)] = match chip.familia {
        // Sunrise Point y Kaby Point.
        Skylake | KabyLake => &[(1, 1, 5), (2, 2, 4), (3, 3, 6)],
        // Cannon Point y Comet Point.
        CoffeeLake | CometLake => &[(1, 1, 1), (2, 2, 2), (3, 3, 4)],
        Broxton | GeminiLake => &[(1, 1, 1), (2, 2, 2)],
        IceLake => &[(1, 1, 2), (2, 2, 9), (3, 3, 10)],
        ElkhartLake | JasperLake => &[(1, 1, 2), (2, 2, 3)],
        Dg1 => &[(1, 1, 2), (3, 3, 3), (4, 4, 4)],
        AlderLakeS | RaptorLakeS => &[(3, 3, 9), (4, 4, 10), (5, 5, 11), (6, 6, 12)],
        Dg2 => &[(1, 1, 2), (2, 2, 3), (3, 3, 4)],
        _ => &[(1, 1, 2), (3, 3, 9), (4, 4, 10)],
    };
    let mut lista = Vec::new();
    // En una tarjeta no hay panel.
    if !chip.discreta {
        lista.push(Enchufe { puerto: 0, tipo: TipoConector::Edp, canal_aux: Some(0), par_gmbus: None, tbt: false, pantalla: chip.pantalla });
    }
    let pantalla = chip.pantalla;
    lista.extend(puertos.iter().map(|&(puerto, aux, par)| Enchufe { puerto, tipo: TipoConector::Hdmi, canal_aux: Some(aux), par_gmbus: Some(par), tbt: false, pantalla }));
    lista
}
