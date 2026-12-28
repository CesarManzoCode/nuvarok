//! Qué códec va en qué enlace, por su identificador del ACPI: los cableados que
//! traen los equipos con ACP.

use controlador::reglas::Identidad;

use crate::chip::Familia;
use crate::enlace::Instancia;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Papel {
    /// Códec de auriculares y micrófono de clavija.
    Clavija,
    /// Amplificador de altavoces.
    Amplificador {
        /// Tiene volumen propio.
        con_volumen: bool,
    },
}

const CLAVIJA: &[&str] = &["10EC5682", "RTL5682", "NVTN2020", "10508825", "ESSX8336", "DLGS7219"];
const AMPLIFICADORES: &[(&str, bool)] = &[
    ("10EC1019", true),
    ("10EC1015", true),
    ("ADS8388", true),
    ("VLV1776", true),
    ("MX98357A", false),
    ("MX98360A", false),
    ("RTL1015", false),
    ("AMDI1019", false),
];

/// El enlace y el papel de ese códec en un equipo de esa generación.
pub fn donde(familia: Familia, identidad: &Identidad) -> Option<(Instancia, Papel)> {
    identidad.textos.iter().find_map(|id| {
        let id = id.as_str();
        let papel = if CLAVIJA.contains(&id) {
            Papel::Clavija
        } else {
            let (_, con_volumen) = AMPLIFICADORES.iter().find(|(a, _)| *a == id)?;
            Papel::Amplificador { con_volumen: *con_volumen }
        };
        let amplificador = papel != Papel::Clavija;
        let instancia = match familia {
            // En los equipos de Raven los altavoces van en el enlace BT.
            Familia::Raven if amplificador => Instancia::Bt,
            Familia::Raven | Familia::Renoir => Instancia::Sp,
            Familia::VanGogh if amplificador => Instancia::Hs,
            Familia::VanGogh => Instancia::Sp,
            Familia::Rembrandt | Familia::Acp63 | Familia::Acp70 => Instancia::Hs,
        };
        Some((instancia, papel))
    })
}
