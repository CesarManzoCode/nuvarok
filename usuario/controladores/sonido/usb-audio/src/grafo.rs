//! Los caminos del audio por el grafo de entidades: de cada terminal USB a los
//! conectores, altavoces y micrófonos que alcanza.

use alloc::vec::Vec;

use controlador::familias::sonido::{Sentido, TipoPunto};

use crate::modelo::{Clase, Control, TERMINAL_USB};

/// Un camino entre un terminal USB y uno del mundo.
#[derive(Clone)]
pub struct Ruta {
    pub sentido: Sentido,
    /// El terminal por el que entra o sale por USB (el de las alternativas).
    pub usb: u16,
    /// El altavoz, conector o micrófono.
    pub extremo: u16,
    pub tipo_terminal: u16,
    /// Del terminal de salida al de entrada, con los dos.
    pub camino: Vec<u16>,
}

impl Ruta {
    /// El elemento que sigue a `id` hacia la fuente.
    pub fn fuente_de(&self, id: u16) -> Option<u16> {
        let k = self.camino.iter().position(|&x| x == id)?;
        self.camino.get(k + 1).copied()
    }
}

fn buscar(c: &Control, desde: u16, hasta: u16, camino: &mut Vec<u16>) -> bool {
    if camino.len() >= 32 || camino.contains(&desde) {
        return false;
    }
    camino.push(desde);
    if desde == hasta {
        return true;
    }
    if let Some(e) = c.entidad(desde) {
        for &f in e.fuentes() {
            if buscar(c, f, hasta, camino) {
                return true;
            }
        }
    }
    camino.pop();
    false
}

/// Las rutas de los terminales USB que tienen alternativas (`usados`: terminal y
/// sentido).
pub fn rutas(c: &Control, usados: &[(u16, Sentido)]) -> Vec<Ruta> {
    let mut rutas = Vec::new();
    let salidas = c.entidades.iter().filter_map(|e| match e.clase {
        Clase::TerminalSalida { tipo, .. } => Some((e.id, tipo)),
        _ => None,
    });
    let entradas = c.entidades.iter().filter_map(|e| match e.clase {
        Clase::TerminalEntrada { tipo, .. } => Some((e.id, tipo)),
        _ => None,
    });
    let (salidas, entradas): (Vec<_>, Vec<_>) = (salidas.collect(), entradas.collect());
    for &(usb, sentido) in usados {
        // En reproducción el USB es la fuente; en captura, el destino.
        let otros = if sentido == Sentido::Salida { &salidas } else { &entradas };
        for &(extremo, tipo_terminal) in otros {
            if tipo_terminal == TERMINAL_USB {
                continue;
            }
            let (desde, hasta) = if sentido == Sentido::Salida { (extremo, usb) } else { (usb, extremo) };
            let mut camino = Vec::new();
            if buscar(c, desde, hasta, &mut camino) {
                rutas.push(Ruta { sentido, usb, extremo, tipo_terminal, camino });
            }
        }
    }
    rutas
}

/// Qué es el punto según su `wTerminalType` (Terminal Types, 2.x) y su nombre.
pub fn tipo_de(terminal: u16, sentido: Sentido) -> (TipoPunto, &'static str) {
    let salida = sentido == Sentido::Salida;
    match terminal {
        0x0201..=0x0206 => (TipoPunto::Microfono, "micrófono"),
        0x0301 | 0x0304 => (TipoPunto::Altavoz, "altavoces"),
        0x0302 | 0x0303 => (TipoPunto::Auriculares, "audífonos"),
        0x0305 => (TipoPunto::Altavoz, "altavoces de sala"),
        0x0306 => (TipoPunto::Altavoz, "altavoz de voz"),
        0x0307 => (TipoPunto::Altavoz, "subwoofer"),
        0x0401 | 0x0402 if salida => (TipoPunto::Auriculares, "diadema"),
        0x0401 | 0x0402 => (TipoPunto::Microfono, "micrófono de la diadema"),
        0x0403..=0x0405 if salida => (TipoPunto::Altavoz, "manos libres"),
        0x0403..=0x0405 => (TipoPunto::Microfono, "micrófono de manos libres"),
        0x0602 | 0x0605 if salida => (TipoPunto::Spdif, "salida digital"),
        0x0602 | 0x0605 => (TipoPunto::Digital, "entrada digital"),
        0x0601 | 0x0603 | 0x0604 if salida => (TipoPunto::Linea, "línea"),
        0x0601 | 0x0603 | 0x0604 => (TipoPunto::EntradaLinea, "entrada de línea"),
        _ if salida => (TipoPunto::Otro, "salida"),
        _ => (TipoPunto::Otro, "entrada"),
    }
}
