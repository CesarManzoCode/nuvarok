//! Lo que algunos controladores de HD Audio necesitan distinto de la
//! especificación, por su identificador PCI. La lista es la del manejador `hdac`
//! de FreeBSD (solo como dato; I-074).

/// Lo que cambia en un controlador.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rarezas {
    /// No entrega sus interrupciones por MSI: se le pide la de línea.
    pub sin_msi: bool,
    /// Dice hacer DMA de 64 bits (`GCAP.64OK`) y no lo hace.
    pub sin_dma64: bool,
    /// Hay que dejarlo en la clase de tráfico 0 (`TCSEL`, configuración PCI 0x44).
    pub tc0: bool,
}

const INTEL: u16 = 0x8086;
const NVIDIA: u16 = 0x10de;
const CREATIVE: u16 = 0x1102;

/// NVIDIA: MCP51, MCP55, 0x0be2 a 0x0be4, GT100, GT104, GT106, GT108, GT116 y GF110.
const NVIDIA_SIN_MSI: [u16; 12] = [0x026c, 0x0371, 0x0be2, 0x0be3, 0x0be4, 0x0be5, 0x0beb, 0x0be9, 0x0bea, 0x0bee, 0x0e09, 0x0e0c];
/// NVIDIA MCP78.
const NVIDIA_SIN_DMA64: [u16; 4] = [0x0774, 0x0775, 0x0776, 0x0777];
/// Creative Sound Blaster Audigy FX (SB1570).
const CREATIVE_SB1570: u16 = 0x0012;

pub fn de(fabricante: u16, dispositivo: u16) -> Rarezas {
    Rarezas {
        sin_msi: fabricante == NVIDIA && NVIDIA_SIN_MSI.contains(&dispositivo),
        sin_dma64: (fabricante == NVIDIA && NVIDIA_SIN_DMA64.contains(&dispositivo))
            || (fabricante == CREATIVE && dispositivo == CREATIVE_SB1570),
        tc0: fabricante == INTEL,
    }
}
