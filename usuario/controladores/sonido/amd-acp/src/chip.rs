//! Las generaciones del ACP, por la revisión PCI, y lo que cambia entre ellas.

use crate::registros::SCRATCH_0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Familia {
    /// ACP 3.x de Raven y Picasso.
    Raven,
    /// Renoir, Lucienne, Cezanne.
    Renoir,
    /// 5.x, Van Gogh.
    VanGogh,
    /// 6.x: Yellow Carp, Rembrandt, Raptor.
    Rembrandt,
    /// 6.3: Phoenix, Hawk Point.
    Acp63,
    /// 7.0, 7.1 y 7.2: Strix y siguientes.
    Acp70,
}

#[derive(Clone, Copy, Debug)]
pub struct Chip {
    pub familia: Familia,
    pub revision: u8,
    pub pgfsm_control: usize,
    pub pgfsm_estado: usize,
    /// Lo que se escribe para encender.
    pub pgfsm_encender: u32,
    /// Los bits del estado que en cero dicen «encendido».
    pub pgfsm_mascara: u32,
    pub clkmux: Option<usize>,
    pub patillas: usize,
    /// Base de las interrupciones: habilitación; detrás, control y estado.
    pub irq: usize,
    /// Base del primer sentido del primer enlace I²S.
    pub dma_i2s: usize,
    /// Dirección con que el ACP ve sus registros de trabajo.
    pub sram: u32,
}

impl Chip {
    pub fn de(revision: u8) -> Option<Chip> {
        let familia = match revision {
            0x00 => Familia::Raven,
            0x01 => Familia::Renoir,
            0x50 => Familia::VanGogh,
            0x60 | 0x62 | 0x6f => Familia::Rembrandt,
            0x63 => Familia::Acp63,
            0x70..=0x72 => Familia::Acp70,
            _ => return None,
        };
        use Familia::*;
        let (pgfsm_control, pgfsm_estado) = match familia {
            Raven | Renoir => (0x141c, 0x1420),
            VanGogh => (0x1424, 0x1428),
            Rembrandt | Acp63 | Acp70 => (0x1024, 0x1028),
        };
        let nuevo = matches!(familia, Rembrandt | Acp63 | Acp70);
        Some(Chip {
            familia,
            revision,
            pgfsm_control,
            pgfsm_estado,
            pgfsm_encender: if familia == Acp70 { 0x1f } else { 0x1 },
            pgfsm_mascara: if familia == Acp70 { 0xff } else { 0x3 },
            clkmux: match familia {
                Renoir => Some(0x1424),
                VanGogh => Some(0x142c),
                Rembrandt => Some(0x102c),
                Raven | Acp63 | Acp70 => None,
            },
            patillas: match familia {
                Raven | Renoir | VanGogh => 0x1400,
                Rembrandt | Acp63 | Acp70 => 0x1440,
            },
            irq: if nuevo { 0x1a00 } else { 0x1800 },
            dma_i2s: if nuevo { 0x3a00 } else { 0x2000 },
            sram: if nuevo { 0x0380_0000 } else { 0x0205_0000 },
        })
    }

    pub fn nombre(&self) -> &'static str {
        match self.familia {
            Familia::Raven => "ACP 3.x (Raven)",
            Familia::Renoir => "ACP de Renoir/Cezanne",
            Familia::VanGogh => "ACP 5.x (Van Gogh)",
            Familia::Rembrandt => "ACP 6.x (Yellow Carp/Rembrandt)",
            Familia::Acp63 => "ACP 6.3 (Phoenix)",
            Familia::Acp70 => "ACP 7.x",
        }
    }

    /// El ACP pone los relojes de I²S; en las demás los pone el códec.
    pub fn acp_amo(&self) -> bool {
        !matches!(self.familia, Familia::Raven | Familia::Renoir)
    }

    /// Dónde va en los registros de trabajo la tabla de un anillo: `ranura`
    /// cuenta de 0. Cada una tiene 16 entradas de 8 bytes.
    pub fn tabla(&self, ranura: usize) -> (usize, u32) {
        let desplazamiento = ranura * 0x80;
        // Cada entrada son 4 KiB de la ventana: 8 bytes de tabla, 4096 de ventana.
        (SCRATCH_0 + desplazamiento, crate::registros::VENTANA_DMA + (desplazamiento as u32) * 512)
    }
}

/// Lo que el firmware dejó dicho en el registro de patillas que hay conectado.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Declarado {
    pub pdm: bool,
    pub i2s: bool,
    pub soundwire: bool,
}

impl Declarado {
    pub fn leer(familia: Familia, patillas: u32) -> Declarado {
        let en = |lista: &[u32]| lista.contains(&patillas);
        match familia {
            Familia::Raven => Declarado { i2s: patillas == 4, ..Declarado::default() },
            // Sin poder preguntar `_WOV` al ACPI, solo un 0 dice que no hay nada.
            Familia::Renoir => Declarado { pdm: patillas != 0 && patillas != u32::MAX, i2s: patillas == 4, soundwire: false },
            Familia::VanGogh => Declarado { i2s: patillas == 0, ..Declarado::default() },
            Familia::Rembrandt => Declarado { pdm: en(&[4, 5, 6, 7, 8, 10, 11, 12, 13, 14]), i2s: en(&[9, 10, 12, 13]), soundwire: false },
            Familia::Acp63 => Declarado {
                pdm: en(&[4, 5, 6, 7, 8, 10, 11, 12, 13, 14]),
                i2s: en(&[9, 10, 12, 13]),
                soundwire: en(&[2, 3, 6, 7, 8, 12, 13, 14]),
            },
            Familia::Acp70 => Declarado {
                pdm: en(&[4, 5, 6, 7, 8, 10, 11, 12, 13, 14, 17, 18, 19, 20]),
                i2s: en(&[9, 10, 12, 13, 19, 20]),
                soundwire: en(&[2, 3, 6, 7, 8, 12, 13, 14, 16, 17, 18, 19]),
            },
        }
    }
}
