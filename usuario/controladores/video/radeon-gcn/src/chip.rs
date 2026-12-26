//! Los chips que este módulo maneja y lo que cambia de uno a otro.
//!
//! Los identificadores PCI (fabricante 1002) están en `main.rs`, en las reglas,
//! que dan a cada uno su número de chip como dato.

/// Un chip de GCN 1 a 4.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chip {
    Tahiti,
    Pitcairn,
    Verde,
    Oland,
    Hainan,
    Bonaire,
    Hawaii,
    Kaveri,
    Kabini,
    Mullins,
    Topaz,
    Tonga,
    Fiji,
    Carrizo,
    Stoney,
    Polaris10,
    Polaris11,
    Polaris12,
    VegaM,
}

/// La generación: decide el mapa de memoria, las interrupciones y los motores.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Familia {
    /// Southern Islands (GCN 1).
    Si,
    /// Sea Islands (GCN 2).
    Ci,
    /// Volcanic Islands y Polaris (GCN 3 y 4).
    Vi,
}

/// La versión del bloque de pantalla.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Dce {
    V6,
    V8,
    V10,
    V11,
    /// Polaris y VegaM: los PLL van en los PHY.
    V112,
}

impl Chip {
    pub const TODOS: [Chip; 19] = [
        Chip::Tahiti,
        Chip::Pitcairn,
        Chip::Verde,
        Chip::Oland,
        Chip::Hainan,
        Chip::Bonaire,
        Chip::Hawaii,
        Chip::Kaveri,
        Chip::Kabini,
        Chip::Mullins,
        Chip::Topaz,
        Chip::Tonga,
        Chip::Fiji,
        Chip::Carrizo,
        Chip::Stoney,
        Chip::Polaris10,
        Chip::Polaris11,
        Chip::Polaris12,
        Chip::VegaM,
    ];

    /// El número que va como dato en las reglas.
    pub const fn numero(self) -> u64 {
        self as u64
    }

    pub fn de_numero(n: u64) -> Option<Chip> {
        Chip::TODOS.get(usize::try_from(n).ok()?).copied()
    }

    pub fn nombre(self) -> &'static str {
        match self {
            Chip::Tahiti => "Tahiti",
            Chip::Pitcairn => "Pitcairn",
            Chip::Verde => "Cape Verde",
            Chip::Oland => "Oland",
            Chip::Hainan => "Hainan",
            Chip::Bonaire => "Bonaire",
            Chip::Hawaii => "Hawaii",
            Chip::Kaveri => "Kaveri",
            Chip::Kabini => "Kabini",
            Chip::Mullins => "Mullins",
            Chip::Topaz => "Topaz",
            Chip::Tonga => "Tonga",
            Chip::Fiji => "Fiji",
            Chip::Carrizo => "Carrizo",
            Chip::Stoney => "Stoney",
            Chip::Polaris10 => "Polaris 10",
            Chip::Polaris11 => "Polaris 11",
            Chip::Polaris12 => "Polaris 12",
            Chip::VegaM => "Vega M",
        }
    }

    /// El principio de los nombres de su microcódigo en `amdgpu/`.
    pub fn microcodigo(self) -> &'static str {
        match self {
            Chip::Tahiti => "tahiti",
            Chip::Pitcairn => "pitcairn",
            Chip::Verde => "verde",
            Chip::Oland => "oland",
            Chip::Hainan => "hainan",
            Chip::Bonaire => "bonaire",
            Chip::Hawaii => "hawaii",
            Chip::Kaveri => "kaveri",
            Chip::Kabini => "kabini",
            Chip::Mullins => "mullins",
            Chip::Topaz => "topaz",
            Chip::Tonga => "tonga",
            Chip::Fiji => "fiji",
            Chip::Carrizo => "carrizo",
            Chip::Stoney => "stoney",
            Chip::Polaris10 => "polaris10",
            Chip::Polaris11 => "polaris11",
            Chip::Polaris12 => "polaris12",
            Chip::VegaM => "vegam",
        }
    }

    pub fn familia(self) -> Familia {
        match self {
            Chip::Tahiti | Chip::Pitcairn | Chip::Verde | Chip::Oland | Chip::Hainan => Familia::Si,
            Chip::Bonaire | Chip::Hawaii | Chip::Kaveri | Chip::Kabini | Chip::Mullins => Familia::Ci,
            _ => Familia::Vi,
        }
    }

    /// Gráfica dentro de un procesador: su memoria es la del sistema.
    pub fn integrada(self) -> bool {
        matches!(self, Chip::Kaveri | Chip::Kabini | Chip::Mullins | Chip::Carrizo | Chip::Stoney)
    }

    /// `None`: el chip no tiene pantalla.
    pub fn dce(self) -> Option<Dce> {
        match self {
            Chip::Hainan | Chip::Topaz => None,
            Chip::Tahiti | Chip::Pitcairn | Chip::Verde | Chip::Oland => Some(Dce::V6),
            Chip::Bonaire | Chip::Hawaii | Chip::Kaveri | Chip::Kabini | Chip::Mullins => Some(Dce::V8),
            Chip::Tonga | Chip::Fiji => Some(Dce::V10),
            Chip::Carrizo | Chip::Stoney => Some(Dce::V11),
            Chip::Polaris10 | Chip::Polaris11 | Chip::Polaris12 | Chip::VegaM => Some(Dce::V112),
        }
    }

    /// Cuántas tuberías de pantalla tiene.
    pub fn tuberias(self) -> usize {
        match self {
            Chip::Hainan | Chip::Topaz => 0,
            Chip::Oland | Chip::Kabini | Chip::Mullins | Chip::Stoney => 2,
            Chip::Carrizo => 3,
            Chip::Kaveri => 4,
            Chip::Polaris11 | Chip::Polaris12 => 5,
            _ => 6,
        }
    }
}
