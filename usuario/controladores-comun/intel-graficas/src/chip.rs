//! Qué gráfica es: lo que cambia entre generaciones. Cada módulo arma el suyo
//! a partir del identificador PCI; el resto del código decide por estos datos.

/// Las familias que se reconocen, en orden de salida.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Familia {
    Skylake,
    Broxton,
    GeminiLake,
    KabyLake,
    CoffeeLake,
    CometLake,
    IceLake,
    ElkhartLake,
    JasperLake,
    TigerLake,
    RocketLake,
    Dg1,
    AlderLakeS,
    RaptorLakeS,
    AlderLakeP,
    AlderLakeN,
    RaptorLakeP,
    Dg2,
    MeteorLake,
    ArrowLake,
    LunarLake,
    Battlemage,
    PantherLake,
}

#[derive(Clone, Copy, Debug)]
pub struct Chip {
    pub familia: Familia,
    pub nombre: &'static str,
    /// Versión del motor de pantalla: 9, 10 (Gemini Lake), 11, 12, 13, 14, 20 o 30.
    pub pantalla: u32,
    /// Versión del motor gráfico, por cien: 900, 1100, 1200, 1255, 1270, 2000…
    pub graficos: u32,
    /// Con memoria propia (LMEM) en el BAR 2.
    pub discreta: bool,
    /// Tuberías de pantalla que tiene.
    pub tuberias: u8,
}

impl Chip {
    /// Bloques del búfer de datos de la pantalla (DBuf) que se reparten.
    pub fn bloques_dbuf(&self) -> u32 {
        match self.familia {
            Familia::Broxton => 508,
            Familia::GeminiLake => 1020,
            Familia::Skylake | Familia::KabyLake | Familia::CoffeeLake | Familia::CometLake => 892,
            f if f >= Familia::AlderLakeP => 4096,
            _ => 2048,
        }
    }

    /// Planos universales de una tubería, el principal incluido (sin el del
    /// puntero).
    pub fn planos(&self, tuberia: u8) -> usize {
        match self.familia {
            Familia::Skylake | Familia::KabyLake | Familia::CoffeeLake | Familia::CometLake => 2,
            Familia::Broxton => {
                if tuberia >= 2 { 2 } else { 3 }
            }
            Familia::GeminiLake => 4,
            Familia::RocketLake | Familia::AlderLakeS | Familia::RaptorLakeS => 5,
            _ if self.pantalla >= 13 => 5,
            _ => 7,
        }
    }

    /// Píxeles por ciclo del reloj de pantalla (CDCLK).
    pub fn pixeles_por_ciclo(&self) -> u32 {
        if self.pantalla >= 10 { 2 } else { 1 }
    }

    /// Desde Tiger Lake el transcodificador lleva sus propios registros de
    /// entrenamiento y cambia el campo de puerto.
    pub fn transcodificador_nuevo(&self) -> bool {
        self.pantalla >= 12
    }

    /// Los de Broxton y Gemini Lake: otra familia de PHY y de PLL.
    pub fn es_atom9(&self) -> bool {
        matches!(self.familia, Familia::Broxton | Familia::GeminiLake)
    }
}
