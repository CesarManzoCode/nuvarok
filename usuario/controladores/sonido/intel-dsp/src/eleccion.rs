//! HD Audio simple o DSP. Las dos cosas son el mismo controlador: se elige el
//! DSP cuando hay algo que sin él no suena (micrófonos digitales, códecs I²S o
//! SoundWire, o una clase que no es la de HD Audio). Si el DSP no hace falta o
//! falta su firmware, se queda en HD Audio con los códecs de siempre.

use alloc::format;
use alloc::string::String;

use crate::nhlt::{APARATO_I2S, Nhlt};

/// La clase PCI entera de HD Audio.
const CLASE_HDA: u32 = 0x04_0300;
/// La de un aparato de audio que no es HD Audio: exige el DSP.
const CLASE_AUDIO: u32 = 0x04_0100;

pub struct Eleccion {
    pub dsp: bool,
    pub motivo: String,
}

/// `analogico`: si entre los códecs de HD Audio hay alguno que no sea el de
/// vídeo de Intel.
pub fn decidir(clase: u32, nhlt: Option<&Nhlt<'_>>, analogico: bool) -> Eleccion {
    let si = |motivo: String| Eleccion { dsp: true, motivo };
    let no = |motivo: String| Eleccion { dsp: false, motivo };
    if clase == CLASE_AUDIO {
        return si(String::from("DSP: la clase PCI no es la de HD Audio"));
    }
    if let Some(n) = nhlt {
        let microfonos = n.microfonos();
        if microfonos > 0 {
            return si(format!("DSP: el NHLT declara {microfonos} micrófonos digitales"));
        }
        if n.ssps(APARATO_I2S) != 0 {
            return si(String::from("DSP: el NHLT declara códecs I²S"));
        }
    }
    if !analogico {
        return si(String::from("DSP: no hay códec de HD Audio para altavoces; deben de ser I²S o SoundWire"));
    }
    if nhlt.is_none() && clase != CLASE_HDA {
        return si(format!("DSP: clase PCI {clase:#08x} y sin NHLT que descarte micrófonos digitales"));
    }
    no(String::from("HD Audio simple: el códec no necesita el DSP"))
}
