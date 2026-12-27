//! Lo que hacen mal algunos modelos. Los datos salen de la tabla de rarezas del
//! controlador NVMe de Linux (I-070).

use crate::datos::IdControlador;

/// Bits de `Rarezas`.
pub mod bit {
    /// Hay que esperar antes de mirar si se apagó.
    pub const ESPERAR: u32 = 1 << 0;
    /// Se cuelga con cualquier ahorro automático.
    pub const SIN_APST: u32 = 1 << 1;
    /// Se cuelga en su estado de menor consumo.
    pub const SIN_ULTIMO: u32 = 1 << 2;
    pub const PRIORIDAD_MEDIA: u32 = 1 << 3;
    pub const SIN_CEROS: u32 = 1 << 4;
    /// Falla con la lista de descriptores (CNS 3).
    pub const SIN_DESCRIPTORES: u32 = 1 << 5;
    /// Solo entiende CNS 0 y 1.
    pub const CNS_VIEJO: u32 = 1 << 6;
    pub const BITS_48: u32 = 1 << 7;
    /// Su identificador único se repite entre discos.
    pub const ID_REPETIDO: u32 = 1 << 8;
    pub const SIN_MSI: u32 = 1 << 9;
    pub const SIN_FUA: u32 = 1 << 10;
    /// Lo descartado se lee en ceros aunque no lo diga.
    pub const DESCARTE_EN_CEROS: u32 = 1 << 11;
    /// Parte las órdenes en franjas de su tamaño máximo.
    pub const FRANJAS: u32 = 1 << 12;
    pub const UN_VECTOR: u32 = 1 << 13;
    /// De a una orden, para no perder datos.
    pub const DE_A_UNA: u32 = 1 << 14;
    /// Entradas de 128 bytes en las colas de E/S.
    pub const ENTRADAS_128: u32 = 1 << 15;
    /// Un identificador no se puede repetir entre las colas, y son pocos.
    pub const IDS_COMPARTIDOS: u32 = 1 << 16;
    /// Dice que sus colas miden una entrada, y son de 64.
    pub const COLA_64: u32 = 1 << 17;
}

use bit::*;

const INTEL: u16 = 0x8086;
const SAMSUNG: u16 = 0x144d;
const SILICON_MOTION: u16 = 0x126f;
const SANDISK: u16 = 0x15b7;
const PHISON: u16 = 0x1987;
const ADATA: u16 = 0x1cc1;
const REALTEK: u16 = 0x10ec;
const KINGSTON: u16 = 0x2646;
const HYNIX: u16 = 0x1c5c;
const UMIS: u16 = 0x1cc4;
const MAXIO: u16 = 0x1e4b;
const LEXAR: u16 = 0x1d97;
const NETAC: u16 = 0x1f40;
const INNOGRIT: u16 = 0x1dbe;
const AMAZON: u16 = 0x1d0f;
pub const APPLE: u16 = 0x106b;

/// Fabricante y aparato PCI, y sus rarezas.
const TABLA: &[(u16, u16, u32)] = &[
    (INTEL, 0x0953, FRANJAS | DESCARTE_EN_CEROS),
    (INTEL, 0x0a53, FRANJAS | DESCARTE_EN_CEROS),
    (INTEL, 0x0a54, FRANJAS | ID_REPETIDO),
    (INTEL, 0x0a55, FRANJAS),
    (INTEL, 0xf1a5, SIN_ULTIMO | PRIORIDAD_MEDIA | SIN_CEROS),
    // El que emula QEMU, el viejo y el nuevo.
    (INTEL, 0x5845, CNS_VIEJO | SIN_CEROS | ID_REPETIDO),
    (0x1b36, 0x0010, ID_REPETIDO),
    (SILICON_MOTION, 0x1001, SIN_ULTIMO),
    (SILICON_MOTION, 0x2262, SIN_ULTIMO | ID_REPETIDO),
    (SILICON_MOTION, 0x2263, SIN_DESCRIPTORES | ID_REPETIDO),
    (0x1bb1, 0x0100, ESPERAR | SIN_DESCRIPTORES),
    (0x1c58, 0x0003, ESPERAR),
    (0x1c58, 0x0023, ESPERAR),
    (0x1c5f, 0x0540, ESPERAR),
    (0x1c5f, 0x0555, SIN_DESCRIPTORES),
    (SAMSUNG, 0xa821, ESPERAR | COLA_64),
    (SAMSUNG, 0xa822, ESPERAR | SIN_CEROS | COLA_64),
    (SAMSUNG, 0xa80b, SIN_CEROS | ID_REPETIDO),
    (SAMSUNG, 0xa809, SIN_CEROS),
    (SAMSUNG, 0xa802, ID_REPETIDO),
    (SANDISK, 0x5008, SIN_MSI),
    (SANDISK, 0x5009, SIN_MSI | SIN_ULTIMO),
    (SANDISK, 0x2001, SIN_CEROS),
    (PHISON, 0x5012, ID_REPETIDO),
    (PHISON, 0x5016, ID_REPETIDO),
    (PHISON, 0x5019, SIN_CEROS),
    (PHISON, 0x5021, SIN_CEROS),
    (0x1b4b, 0x1092, SIN_DESCRIPTORES),
    (ADATA, 0x33f8, ID_REPETIDO),
    (ADATA, 0x8201, SIN_ULTIMO),
    (ADATA, 0x5350, ID_REPETIDO),
    (ADATA, 0x5370, SIN_FUA),
    (REALTEK, 0x5762, ID_REPETIDO),
    (REALTEK, 0x5763, ID_REPETIDO),
    (REALTEK, 0x5765, ID_REPETIDO),
    (0x1344, 0x6001, ID_REPETIDO),
    (HYNIX, 0x1504, SIN_CEROS),
    (HYNIX, 0x174a, ID_REPETIDO),
    (HYNIX, 0x1d59, SIN_CEROS),
    (LEXAR, 0x2263, SIN_CEROS | ID_REPETIDO),
    (LEXAR, 0x1d97, ID_REPETIDO),
    (LEXAR, 0x2269, ID_REPETIDO),
    (UMIS, 0x6303, SIN_CEROS),
    (UMIS, 0x6302, SIN_CEROS),
    (KINGSTON, 0x2262, SIN_ULTIMO),
    (KINGSTON, 0x2263, SIN_ULTIMO),
    (KINGSTON, 0x5018, SIN_CEROS),
    (KINGSTON, 0x5016, SIN_CEROS),
    (KINGSTON, 0x501a, SIN_CEROS),
    (KINGSTON, 0x501b, SIN_CEROS),
    (KINGSTON, 0x501e, SIN_CEROS),
    (KINGSTON, 0x502f, SIN_CEROS),
    (NETAC, 0x1202, ID_REPETIDO),
    (NETAC, 0x5236, ID_REPETIDO),
    (MAXIO, 0x1001, ID_REPETIDO),
    (MAXIO, 0x1002, ID_REPETIDO),
    (MAXIO, 0x1202, ID_REPETIDO),
    (MAXIO, 0x1602, ID_REPETIDO),
    (INNOGRIT, 0x5216, ID_REPETIDO),
    (INNOGRIT, 0x5236, ID_REPETIDO),
    (0x1e49, 0x0021, SIN_ULTIMO),
    (0x1e49, 0x0041, SIN_ULTIMO),
    (0x025e, 0xf1ac, SIN_ULTIMO),
    (0xc0a9, 0x540a, ID_REPETIDO),
    (0x1e95, 0x9100, SIN_DESCRIPTORES),
    (AMAZON, 0x0061, BITS_48),
    (AMAZON, 0x0065, BITS_48),
    (AMAZON, 0x8061, BITS_48),
    (AMAZON, 0xcd00, BITS_48),
    (AMAZON, 0xcd01, BITS_48),
    (AMAZON, 0xcd02, BITS_48),
    (APPLE, 0x2001, UN_VECTOR | DE_A_UNA),
    (APPLE, 0x2005, UN_VECTOR | ENTRADAS_128 | IDS_COMPARTIDOS | CNS_VIEJO),
];

/// Las que comparten su identificador PCI con otro sano: fabricante y modelo.
const MODELOS: &[(u16, &str, u32)] = &[
    (0x1179, "THNSF5256GPUK TOSHIBA", SIN_APST),
    (0x1e0f, "KCD6XVUL6T40", SIN_APST),
    (SAMSUNG, "Samsung Portable SSD X5", ESPERAR | SIN_ULTIMO),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rarezas(pub u32);

impl Rarezas {
    /// Las que se saben por el identificador PCI.
    pub fn de(fabricante: u16, aparato: u16) -> Rarezas {
        Rarezas(TABLA.iter().filter(|r| (r.0, r.1) == (fabricante, aparato)).fold(0, |b, r| b | r.2))
    }

    /// Suma las que solo se saben cuando el aparato dice qué modelo es.
    pub fn sumar_modelo(&mut self, id: &IdControlador) {
        self.0 = MODELOS.iter().filter(|r| r.0 == id.fabricante && r.1 == id.modelo).fold(self.0, |b, r| b | r.2);
    }

    pub fn tiene(self, bit: u32) -> bool {
        self.0 & bit != 0
    }
}
