//! Los arreglos por modelo de equipo y cómo se elige el que toca. Las tablas
//! las tiene el módulo de cada fabricante (I-110).

use controlador::buses::hda::CodecHda;

use crate::arreglos::Arreglo;
use crate::codec::Codec;

/// Una luz que dice que algo está silenciado.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Led {
    #[default]
    Ninguno,
    /// Líneas GPIO del grupo de audio: en 1 con la luz encendida.
    Gpio { mascara: u8, invertido: bool },
    /// La referencia de tensión (80 % encendida) de un pin de micrófono.
    Pin { nodo: u8, invertido: bool },
    /// Bits de un coeficiente del nodo 0x20.
    Coeficiente { indice: u16, mascara: u16, encendido: u16, apagado: u16 },
}

/// Lo de un equipo que pide hacer algo mientras funciona, no solo al arrancar.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rasgos {
    pub led_mudo: Led,
    pub led_micro: Led,
    /// Conector combinado: hay que averiguar el tipo de diadema (CTIA u OMTP).
    pub diadema: bool,
    /// Amplificador fuera del códec que este equipo lleva; "" si ninguno.
    pub amplificador: &'static str,
}

/// Un equipo de una tabla: a quién le toca y qué.
pub struct Modelo {
    /// Fabricante en la mitad alta, modelo en la baja.
    pub ssid: u32,
    pub mascara: u32,
    /// Se compara con el subsistema del códec en vez del de su controlador.
    pub del_codec: bool,
    pub arreglos: &'static [Arreglo],
    pub rasgos: &'static Rasgos,
}

pub const fn m(ssid: u32, mascara: u32, del_codec: bool, arreglos: &'static [Arreglo], rasgos: &'static Rasgos) -> Modelo {
    Modelo { ssid, mascara, del_codec, arreglos, rasgos }
}

/// Un equipo que no se reconoce por su subsistema sino por cómo el firmware
/// configuró sus pines.
pub struct PorPines {
    pub codec: u32,
    pub fabricante: u16,
    /// (pin, configuración por defecto) que tienen que coincidir.
    pub pines: &'static [(u16, u32)],
    /// Además, todo pin conectado del códec tiene que estar en la lista.
    pub todos: bool,
    pub arreglos: &'static [Arreglo],
    pub rasgos: &'static Rasgos,
}

/// El primer modelo de la tabla que le toca a este códec: por el subsistema de
/// su controlador o, los que lo piden, por el suyo.
pub fn elegir(tabla: &'static [Modelo], hda: &dyn CodecHda) -> Option<&'static Modelo> {
    let (fabricante, modelo) = hda.subsistema_controlador();
    let controlador = (u32::from(fabricante) << 16) | u32::from(modelo);
    let codec = hda.subsistema();
    tabla.iter().find(|m| {
        let ssid = if m.del_codec { codec } else { controlador };
        ssid & m.mascara == m.ssid & m.mascara
    })
}

/// El que coincide por fabricante del equipo y pines, ya recorrido el códec. Se
/// comparan sin asociación ni secuencia; dos «sin conexión» se dan por iguales.
pub fn elegir_por_pines(tabla: &'static [PorPines], hda: &dyn CodecHda, codec: &Codec) -> Option<&'static PorPines> {
    const SIN_CONEXION: u32 = 0x4000_0000;
    let fabricante = (hda.subsistema() >> 16) as u16;
    let ninguno = |c: u32| c & 0xf000_0000 == SIN_CONEXION;
    tabla.iter().find(|p| {
        p.codec == hda.identificador()
            && p.fabricante == fabricante
            && codec.widgets.iter().filter_map(|w| w.pin.as_ref().map(|i| (w.nid, i.config))).all(|(nid, config)| {
                match p.pines.iter().find(|x| x.0 == nid) {
                    Some(&(_, c)) => c & !0xff == config & !0xff || (ninguno(c) && ninguno(config)),
                    None => !p.todos || ninguno(config),
                }
            })
    })
}
