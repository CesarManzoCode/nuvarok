//! Qué gráfica es y cómo están repartidos sus registros de pantalla.

/// Las plataformas que maneja este módulo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Plataforma {
    I965,
    G4x,
    Ironlake,
    SandyBridge,
    IvyBridge,
    Valleyview,
    Haswell,
    Broadwell,
    Cherryview,
}

/// Cómo está hecha la pantalla.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arquitectura {
    /// Las tuberías manejan los puertos directamente (i965, G4x, Valleyview, Cherryview).
    Gmch,
    /// Tuberías en el procesador y puertos en el PCH, unidos por FDI (Ironlake a Ivy Bridge).
    Pch,
    /// Puertos digitales DDI (Haswell, Broadwell).
    Ddi,
}

#[derive(Clone, Copy, Debug)]
pub struct Chip {
    pub id: u16,
    pub plataforma: Plataforma,
}

/// Los identificadores PCI de cada plataforma (fabricante 0x8086).
pub fn plataforma(id: u16) -> Option<Plataforma> {
    use Plataforma::*;
    Some(match id {
        0x2972 | 0x2982 | 0x2992 | 0x29a2 | 0x2a02 | 0x2a12 => I965,
        0x2a42 | 0x2e02 | 0x2e12 | 0x2e22 | 0x2e32 | 0x2e42 | 0x2e92 => G4x,
        0x0042 | 0x0046 => Ironlake,
        0x0102 | 0x010a | 0x0112 | 0x0122 | 0x0106 | 0x0116 | 0x0126 => SandyBridge,
        0x0152 | 0x015a | 0x0162 | 0x016a | 0x0156 | 0x0166 => IvyBridge,
        0x0f30..=0x0f33 => Valleyview,
        0x22b0..=0x22b3 => Cherryview,
        // Haswell: la familia 04xx, 0Axx (bajo consumo), 0Cxx (desarrollo) y 0Dxx.
        0x0402 | 0x0406 | 0x040a | 0x040b | 0x040e | 0x0412 | 0x0416 | 0x041a | 0x041b | 0x041e | 0x0422 | 0x0426
        | 0x042a | 0x042b | 0x042e | 0x0a02 | 0x0a06 | 0x0a0a | 0x0a0b | 0x0a0e | 0x0a12 | 0x0a16 | 0x0a1a | 0x0a1b
        | 0x0a1e | 0x0a22 | 0x0a26 | 0x0a2a | 0x0a2b | 0x0a2e | 0x0c02 | 0x0c06 | 0x0c0a | 0x0c0b | 0x0c0e | 0x0c12
        | 0x0c16 | 0x0c1a | 0x0c1b | 0x0c1e | 0x0c22 | 0x0c26 | 0x0c2a | 0x0c2b | 0x0c2e | 0x0d02 | 0x0d06 | 0x0d0a
        | 0x0d0b | 0x0d0e | 0x0d12 | 0x0d16 | 0x0d1a | 0x0d1b | 0x0d1e | 0x0d22 | 0x0d26 | 0x0d2a | 0x0d2b | 0x0d2e => {
            Haswell
        }
        0x1602 | 0x1606 | 0x160a | 0x160b | 0x160d | 0x160e | 0x1612 | 0x1616 | 0x161a | 0x161b | 0x161d | 0x161e
        | 0x1622 | 0x1626 | 0x162a | 0x162b | 0x162d | 0x162e | 0x1632 | 0x1636 | 0x163a | 0x163b | 0x163d | 0x163e => {
            Broadwell
        }
        _ => return None,
    })
}

impl Chip {
    pub fn nombre(&self) -> &'static str {
        match self.plataforma {
            Plataforma::I965 => "Intel GMA 965 (i965)",
            Plataforma::G4x => "Intel GMA X4500 (G4x)",
            Plataforma::Ironlake => "Intel HD Graphics (Ironlake)",
            Plataforma::SandyBridge => "Intel HD Graphics (Sandy Bridge)",
            Plataforma::IvyBridge => "Intel HD Graphics (Ivy Bridge)",
            Plataforma::Valleyview => "Intel HD Graphics (Bay Trail)",
            Plataforma::Haswell => "Intel HD/Iris Graphics (Haswell)",
            Plataforma::Broadwell => "Intel HD/Iris Graphics (Broadwell)",
            Plataforma::Cherryview => "Intel HD Graphics (Cherry Trail / Braswell)",
        }
    }

    /// La generación gráfica (G4x cuenta como 4; Valleyview es 7; Cherryview, 8).
    pub fn generacion(&self) -> u8 {
        match self.plataforma {
            Plataforma::I965 | Plataforma::G4x => 4,
            Plataforma::Ironlake => 5,
            Plataforma::SandyBridge => 6,
            Plataforma::IvyBridge | Plataforma::Valleyview | Plataforma::Haswell => 7,
            Plataforma::Broadwell | Plataforma::Cherryview => 8,
        }
    }

    pub fn arquitectura(&self) -> Arquitectura {
        match self.plataforma {
            Plataforma::I965 | Plataforma::G4x | Plataforma::Valleyview | Plataforma::Cherryview => Arquitectura::Gmch,
            Plataforma::Ironlake | Plataforma::SandyBridge | Plataforma::IvyBridge => Arquitectura::Pch,
            Plataforma::Haswell | Plataforma::Broadwell => Arquitectura::Ddi,
        }
    }

    pub fn atom(&self) -> bool {
        matches!(self.plataforma, Plataforma::Valleyview | Plataforma::Cherryview)
    }

    /// Cuánto hay que sumar a los registros de pantalla.
    pub fn base_pantalla(&self) -> usize {
        if self.atom() { 0x18_0000 } else { 0 }
    }

    pub fn tuberias(&self) -> usize {
        match self.plataforma {
            Plataforma::IvyBridge | Plataforma::Haswell | Plataforma::Broadwell | Plataforma::Cherryview => 3,
            _ => 2,
        }
    }

    /// Bits de dirección de memoria que caben en una entrada de la GTT.
    pub fn bits_dma(&self) -> u32 {
        if self.generacion() < 6 { 36 } else { 39 }
    }

    // --- Registros por tubería (sin la base de pantalla) ------------------------------------

    /// El bloque de la tubería `t`: PIPECONF en +8, los planos desde +0x180.
    pub fn tuberia(&self, t: usize) -> usize {
        if self.plataforma == Plataforma::Cherryview && t == 2 { 0x7_4000 } else { 0x7_0000 + 0x1000 * t }
    }

    /// El bloque de tiempos de la tubería `t`.
    pub fn transcodificador(&self, t: usize) -> usize {
        if self.plataforma == Plataforma::Cherryview && t == 2 { 0x6_3000 } else { 0x6_0000 + 0x1000 * t }
    }

    pub fn cursor(&self, t: usize) -> usize {
        match (self.plataforma, t) {
            (_, 0) => 0x7_0080,
            (Plataforma::Cherryview, 2) => 0x7_00e0,
            (Plataforma::IvyBridge | Plataforma::Haswell | Plataforma::Broadwell, _) => 0x7_0080 + 0x1000 * t,
            _ => 0x7_00c0,
        }
    }
}
