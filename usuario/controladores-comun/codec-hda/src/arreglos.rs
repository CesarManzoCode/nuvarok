//! Arreglos por modelo: lo que un códec o un equipo necesita además de lo que
//! se lee de su grafo de widgets. Un módulo de códec los da en una tabla a
//! `CodecGenerico::nuevo`; se aplican los que le tocan, al armarlo y otra vez
//! al reanudar.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::hda::CodecHda;
use controlador::fallo::Fallo;

use crate::bus::Bus;
use crate::codec::Codec;
use crate::verbos::*;

/// A qué equipos les toca un arreglo.
#[derive(Clone, Copy, Debug)]
pub enum Equipo {
    Cualquiera,
    /// El subsistema que da el códec (fabricante << 16 | modelo).
    Subsistema(u32),
    /// El del controlador PCI (fabricante, modelo).
    Controlador(u16, u16),
    /// Cualquier equipo de ese fabricante, según cualquiera de los dos.
    Fabricante(u16),
}

/// Un coeficiente de procesamiento: se cambian los bits de `mascara`.
#[derive(Clone, Copy, Debug)]
pub struct Coeficiente {
    pub nid: u16,
    pub indice: u16,
    pub mascara: u16,
    pub valor: u16,
}

/// Un coeficiente para las tablas; con máscara 0xffff se escribe sin leer.
pub const fn co(nid: u16, indice: u16, mascara: u16, valor: u16) -> Coeficiente {
    Coeficiente { nid, indice, mascara, valor }
}

/// Las líneas de propósito general del grupo de audio (suelen encender un
/// amplificador o un LED).
#[derive(Clone, Copy, Debug)]
pub struct Gpio {
    pub mascara: u8,
    /// Bit a 1: salida.
    pub direccion: u8,
    pub dato: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct Arreglo {
    /// Se compara `identificador & mascara` con `codec`; máscara 0: cualquiera.
    pub codec: u32,
    pub mascara: u32,
    pub equipo: Equipo,
    /// Configuración por defecto que se usa en lugar de la del pin (nid, valor).
    pub pines: &'static [(u16, u32)],
    /// Conversor que conviene a un pin (pin, conversor), cuando el primero que
    /// alcanza no es el que suena.
    pub conversores: &'static [(u16, u16)],
    /// Verbos de 12 bits (nid, verbo, dato), en orden.
    pub verbos: &'static [(u16, u16, u8)],
    pub coeficientes: &'static [Coeficiente],
    pub gpio: Option<Gpio>,
}

impl Arreglo {
    /// Uno que no cambia nada, para escribir solo lo que haga falta.
    pub const NINGUNO: Arreglo =
        Arreglo { codec: 0, mascara: 0, equipo: Equipo::Cualquiera, pines: &[], conversores: &[], verbos: &[], coeficientes: &[], gpio: None };

    pub fn le_toca(&self, hda: &dyn CodecHda) -> bool {
        if hda.identificador() & self.mascara != self.codec & self.mascara {
            return false;
        }
        match self.equipo {
            Equipo::Cualquiera => true,
            Equipo::Subsistema(s) => hda.subsistema() == s,
            Equipo::Controlador(f, m) => hda.subsistema_controlador() == (f, m),
            Equipo::Fabricante(f) => (hda.subsistema() >> 16) as u16 == f || hda.subsistema_controlador().0 == f,
        }
    }
}

/// Pone en los pines recorridos la configuración que digan los arreglos.
pub(crate) fn aplicar_pines(arreglos: &[Arreglo], hda: &dyn CodecHda, codec: &mut Codec) {
    for a in arreglos.iter().filter(|a| a.le_toca(hda)) {
        for &(nid, config) in a.pines {
            if let Some(pin) = codec.widgets.iter_mut().find(|w| w.nid == nid).and_then(|w| w.pin.as_mut()) {
                pin.config = config;
            }
        }
    }
}

/// Los conversores preferidos de los arreglos que le tocan.
pub(crate) fn conversores_preferidos(arreglos: &[Arreglo], hda: &dyn CodecHda) -> Vec<(u16, u16)> {
    arreglos.iter().filter(|a| a.le_toca(hda)).flat_map(|a| a.conversores.iter().copied()).collect()
}

/// Manda los verbos, coeficientes y líneas de los arreglos; devuelve lo que
/// falló.
pub(crate) fn aplicar_verbos(arreglos: &[Arreglo], bus: &Bus, codec: &Codec) -> Vec<String> {
    let mut fallos = Vec::new();
    for a in arreglos.iter().filter(|a| a.le_toca(&*bus.hda)) {
        for &(nid, verbo, dato) in a.verbos {
            if let Err(f) = bus.v12(nid, u32::from(verbo), u32::from(dato)) {
                fallos.push(format!("arreglo: {}", f));
            }
        }
        for c in a.coeficientes {
            let cambiar = || -> Result<u32, Fallo> {
                if c.mascara == u16::MAX {
                    bus.v4(c.nid, V4_FIJAR_INDICE_COEFICIENTE, u32::from(c.indice))?;
                    return bus.v4(c.nid, V4_FIJAR_COEFICIENTE, u32::from(c.valor));
                }
                bus.v4(c.nid, V4_FIJAR_INDICE_COEFICIENTE, u32::from(c.indice))?;
                let antes = bus.v4(c.nid, V4_LEER_COEFICIENTE, 0)? as u16;
                bus.v4(c.nid, V4_FIJAR_INDICE_COEFICIENTE, u32::from(c.indice))?;
                bus.v4(c.nid, V4_FIJAR_COEFICIENTE, u32::from((antes & !c.mascara) | (c.valor & c.mascara)))
            };
            if let Err(f) = cambiar() {
                fallos.push(format!("arreglo, coeficiente {:#06x} del nodo {:#04x}: {}", c.indice, c.nid, f));
            }
        }
        if let (Some(g), Some(grupo)) = (a.gpio, codec.grupo_audio) {
            let fijar = || -> Result<u32, Fallo> {
                bus.v12(grupo, V_FIJAR_GPIO_MASCARA, u32::from(g.mascara))?;
                bus.v12(grupo, V_FIJAR_GPIO_DIRECCION, u32::from(g.direccion))?;
                bus.v12(grupo, V_FIJAR_GPIO_DATO, u32::from(g.dato))
            };
            if let Err(f) = fijar() {
                fallos.push(format!("arreglo, líneas GPIO: {}", f));
            }
        }
    }
    fallos
}
