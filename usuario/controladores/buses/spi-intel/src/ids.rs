//! Los SPI de Intel LPSS por PCI y la forma de cada generación.

use controlador::Regla;

use crate::Forma;

pub const FORMAS: &[Forma] = &[crate::SPT, crate::CNL, crate::BXT, crate::TGL];

/// `dato` es el índice de la forma.
pub const REGLAS_PCI: &[Regla] = &[
    Regla::pci(0x8086, 0x9d29).dato(0), Regla::pci(0x8086, 0x9d2a).dato(0), Regla::pci(0x8086, 0xa129).dato(0),
    Regla::pci(0x8086, 0xa12a).dato(0), Regla::pci(0x8086, 0xa2a9).dato(0), Regla::pci(0x8086, 0xa2aa).dato(0),
    Regla::pci(0x8086, 0xa3a9).dato(0), Regla::pci(0x8086, 0xa3aa).dato(0), Regla::pci(0x8086, 0x02aa).dato(1),
    Regla::pci(0x8086, 0x02ab).dato(1), Regla::pci(0x8086, 0x02fb).dato(1), Regla::pci(0x8086, 0x06aa).dato(1),
    Regla::pci(0x8086, 0x06ab).dato(1), Regla::pci(0x8086, 0x06fb).dato(1), Regla::pci(0x8086, 0x34aa).dato(1),
    Regla::pci(0x8086, 0x34ab).dato(1), Regla::pci(0x8086, 0x34fb).dato(1), Regla::pci(0x8086, 0x4daa).dato(1),
    Regla::pci(0x8086, 0x4dab).dato(1), Regla::pci(0x8086, 0x4dfb).dato(1), Regla::pci(0x8086, 0x9daa).dato(1),
    Regla::pci(0x8086, 0x9dab).dato(1), Regla::pci(0x8086, 0x9dfb).dato(1), Regla::pci(0x8086, 0xa0aa).dato(1),
    Regla::pci(0x8086, 0xa0ab).dato(1), Regla::pci(0x8086, 0xa0de).dato(1), Regla::pci(0x8086, 0xa0df).dato(1),
    Regla::pci(0x8086, 0xa0fb).dato(1), Regla::pci(0x8086, 0xa0fd).dato(1), Regla::pci(0x8086, 0xa0fe).dato(1),
    Regla::pci(0x8086, 0xa32a).dato(1), Regla::pci(0x8086, 0xa32b).dato(1), Regla::pci(0x8086, 0xa37b).dato(1),
    Regla::pci(0x8086, 0x0ac2).dato(2), Regla::pci(0x8086, 0x0ac4).dato(2), Regla::pci(0x8086, 0x0ac6).dato(2),
    Regla::pci(0x8086, 0x1ac2).dato(2), Regla::pci(0x8086, 0x1ac4).dato(2), Regla::pci(0x8086, 0x1ac6).dato(2),
    Regla::pci(0x8086, 0x31c2).dato(2), Regla::pci(0x8086, 0x31c4).dato(2), Regla::pci(0x8086, 0x31c6).dato(2),
    Regla::pci(0x8086, 0x4b2a).dato(2), Regla::pci(0x8086, 0x4b2b).dato(2), Regla::pci(0x8086, 0x4b37).dato(2),
    Regla::pci(0x8086, 0x5ac2).dato(2), Regla::pci(0x8086, 0x5ac4).dato(2), Regla::pci(0x8086, 0x5ac6).dato(2),
    Regla::pci(0x8086, 0x98aa).dato(2), Regla::pci(0x8086, 0x43aa).dato(3), Regla::pci(0x8086, 0x43ab).dato(3),
    Regla::pci(0x8086, 0x43fb).dato(3), Regla::pci(0x8086, 0x43fd).dato(3), Regla::pci(0x8086, 0x4d27).dato(3),
    Regla::pci(0x8086, 0x4d30).dato(3), Regla::pci(0x8086, 0x4d46).dato(3), Regla::pci(0x8086, 0x51aa).dato(3),
    Regla::pci(0x8086, 0x51ab).dato(3), Regla::pci(0x8086, 0x51fb).dato(3), Regla::pci(0x8086, 0x54aa).dato(3),
    Regla::pci(0x8086, 0x54ab).dato(3), Regla::pci(0x8086, 0x54fb).dato(3), Regla::pci(0x8086, 0x6e2a).dato(3),
    Regla::pci(0x8086, 0x6e2b).dato(3), Regla::pci(0x8086, 0x6e5e).dato(3), Regla::pci(0x8086, 0x7727).dato(3),
    Regla::pci(0x8086, 0x7730).dato(3), Regla::pci(0x8086, 0x7746).dato(3), Regla::pci(0x8086, 0x7a2a).dato(3),
    Regla::pci(0x8086, 0x7a2b).dato(3), Regla::pci(0x8086, 0x7a79).dato(3), Regla::pci(0x8086, 0x7a7b).dato(3),
    Regla::pci(0x8086, 0x7aaa).dato(3), Regla::pci(0x8086, 0x7aab).dato(3), Regla::pci(0x8086, 0x7af9).dato(3),
    Regla::pci(0x8086, 0x7afb).dato(3), Regla::pci(0x8086, 0x7e27).dato(3), Regla::pci(0x8086, 0x7e30).dato(3),
    Regla::pci(0x8086, 0x7e46).dato(3), Regla::pci(0x8086, 0x7f2a).dato(3), Regla::pci(0x8086, 0x7f2b).dato(3),
    Regla::pci(0x8086, 0x7f5e).dato(3), Regla::pci(0x8086, 0x7f5f).dato(3), Regla::pci(0x8086, 0xa827).dato(3),
    Regla::pci(0x8086, 0xa830).dato(3), Regla::pci(0x8086, 0xa846).dato(3), Regla::pci(0x8086, 0xd327).dato(3),
    Regla::pci(0x8086, 0xd330).dato(3), Regla::pci(0x8086, 0xd347).dato(3), Regla::pci(0x8086, 0xe327).dato(3),
    Regla::pci(0x8086, 0xe330).dato(3), Regla::pci(0x8086, 0xe346).dato(3), Regla::pci(0x8086, 0xe427).dato(3),
    Regla::pci(0x8086, 0xe430).dato(3), Regla::pci(0x8086, 0xe446).dato(3),
];
