//! El menú de salida: sus botones, los de fábrica y los propios.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use entorno::ajustes::Ajustes;

use crate::atajos::{Accion, combinacion};
use crate::lanzador::{Entrada, Extra, Interno};

const DE_FABRICA: [(&str, &str, &str); 6] = [
    ("salir", "Salir del escritorio", "cerrar_sesion"),
    ("bloquear", "Bloquear", "bloquear"),
    ("suspender", "Suspender", "suspender"),
    ("reiniciar", "Reiniciar", "reiniciar"),
    ("apagar", "Apagar", "apagar"),
    ("cancelar", "Cancelar", "cancelar"),
];

fn propia(texto: &str) -> Option<Accion> {
    Some(match texto {
        "cerrar_sesion" => Accion::SalirDelEscritorio,
        "bloquear" => Accion::Bloquear,
        "suspender" => Accion::Suspender,
        "reiniciar" => Accion::Reiniciar,
        "apagar" => Accion::Apagar,
        "cancelar" => Accion::Nada,
        _ => return None,
    })
}

/// Las entradas del menú; `casa` es la carpeta de la persona.
pub fn botones(a: &Ajustes, casa: &str) -> (Vec<Entrada>, BTreeMap<String, Extra>) {
    let lista = a.texto("salida.botones").unwrap_or("salir, bloquear, suspender, reiniciar, apagar, cancelar");
    let mut entradas = Vec::new();
    let mut extras = BTreeMap::new();
    for nombre in lista.split(',').map(str::trim).filter(|n| !n.is_empty()).take(24) {
        let o = a.objeto("salida", nombre, "");
        let de_fabrica = DE_FABRICA.iter().find(|b| b.0 == nombre);
        let propio = |clave: &str| a.texto(&alloc::format!("salida.{nombre}.{clave}")).filter(|v| !v.is_empty());
        let texto = propio("texto").map(String::from).unwrap_or_else(|| String::from(de_fabrica.map_or(nombre, |b| b.1)));
        let Some(escrita) = propio("accion").or(de_fabrica.map(|b| b.2)) else { continue };
        let (accion, interno) = match propia(escrita) {
            Some(a) => (a, None),
            None => (Accion::Nada, Some(Interno::Accion(String::from(escrita)))),
        };
        let tecla = propio("tecla").and_then(combinacion);
        let mut visible = texto.clone();
        if o.si("mostrar_tecla", false)
            && let Some(t) = propio("tecla")
        {
            visible = alloc::format!("{texto} ({t})");
        }
        let icono = propio("icono").map(|r| crate::lamina::ruta(r, casa));
        let confirmar = o.si("confirmar", false);
        let extra = Extra { nombre: String::from(nombre), icono, tecla, confirmar, interno, ..Extra::default() };
        extras.insert(visible.clone(), extra);
        entradas.push(Entrada { texto: visible, accion, distribucion: None });
    }
    // Sin un solo botón bueno, siempre se puede cerrar.
    if entradas.is_empty() {
        entradas.push(Entrada { texto: String::from("Cancelar"), accion: Accion::Nada, distribucion: None });
    }
    (entradas, extras)
}
