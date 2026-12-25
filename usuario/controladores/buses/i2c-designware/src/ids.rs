//! Los anfitriones I²C de Intel LPSS por PCI: su identificador, el reloj que les
//! entra y los tiempos de su placa. Datos de hardware, por generación.

use controlador::Regla;

use crate::dw::Perfil;

pub const SPT: Perfil = Perfil { reloj_khz: 120000, sda_ns: 230, caida_sda_ns: 0, caida_scl_ns: 0 };
pub const BXT: Perfil = Perfil { reloj_khz: 133000, sda_ns: 42, caida_sda_ns: 171, caida_scl_ns: 208 };
pub const APL: Perfil = Perfil { reloj_khz: 133000, sda_ns: 207, caida_sda_ns: 171, caida_scl_ns: 208 };
pub const GLK: Perfil = Perfil { reloj_khz: 133000, sda_ns: 313, caida_sda_ns: 171, caida_scl_ns: 290 };
pub const CNL: Perfil = Perfil { reloj_khz: 216000, sda_ns: 230, caida_sda_ns: 0, caida_scl_ns: 0 };
pub const EHL: Perfil = Perfil { reloj_khz: 100000, sda_ns: 42, caida_sda_ns: 171, caida_scl_ns: 208 };

pub const PERFILES: &[Perfil] = &[SPT, BXT, APL, GLK, CNL, EHL];

/// Las reglas; `dato` es el índice del perfil.
pub const REGLAS_PCI: &[Regla] = &[
    Regla::pci(0x8086, 0x9d60).dato(0), Regla::pci(0x8086, 0x9d61).dato(0), Regla::pci(0x8086, 0x9d62).dato(0),
    Regla::pci(0x8086, 0x9d63).dato(0), Regla::pci(0x8086, 0x9d64).dato(0), Regla::pci(0x8086, 0x9d65).dato(0),
    Regla::pci(0x8086, 0xa0c5).dato(0), Regla::pci(0x8086, 0xa0c6).dato(0), Regla::pci(0x8086, 0xa0d8).dato(0),
    Regla::pci(0x8086, 0xa0d9).dato(0), Regla::pci(0x8086, 0xa0e8).dato(0), Regla::pci(0x8086, 0xa0e9).dato(0),
    Regla::pci(0x8086, 0xa0ea).dato(0), Regla::pci(0x8086, 0xa0eb).dato(0), Regla::pci(0x8086, 0xa160).dato(0),
    Regla::pci(0x8086, 0xa161).dato(0), Regla::pci(0x8086, 0xa162).dato(0), Regla::pci(0x8086, 0xa2e0).dato(0),
    Regla::pci(0x8086, 0xa2e1).dato(0), Regla::pci(0x8086, 0xa2e2).dato(0), Regla::pci(0x8086, 0xa2e3).dato(0),
    Regla::pci(0x8086, 0xa3e0).dato(0), Regla::pci(0x8086, 0xa3e1).dato(0), Regla::pci(0x8086, 0xa3e2).dato(0),
    Regla::pci(0x8086, 0xa3e3).dato(0), Regla::pci(0x8086, 0x0aac).dato(1), Regla::pci(0x8086, 0x0aae).dato(1),
    Regla::pci(0x8086, 0x0ab0).dato(1), Regla::pci(0x8086, 0x0ab2).dato(1), Regla::pci(0x8086, 0x0ab4).dato(1),
    Regla::pci(0x8086, 0x0ab6).dato(1), Regla::pci(0x8086, 0x0ab8).dato(1), Regla::pci(0x8086, 0x0aba).dato(1),
    Regla::pci(0x8086, 0x1aac).dato(1), Regla::pci(0x8086, 0x1aae).dato(1), Regla::pci(0x8086, 0x1ab0).dato(1),
    Regla::pci(0x8086, 0x1ab2).dato(1), Regla::pci(0x8086, 0x1ab4).dato(1), Regla::pci(0x8086, 0x1ab6).dato(1),
    Regla::pci(0x8086, 0x1ab8).dato(1), Regla::pci(0x8086, 0x1aba).dato(1), Regla::pci(0x8086, 0x34c5).dato(1),
    Regla::pci(0x8086, 0x34c6).dato(1), Regla::pci(0x8086, 0x34e8).dato(1), Regla::pci(0x8086, 0x34e9).dato(1),
    Regla::pci(0x8086, 0x34ea).dato(1), Regla::pci(0x8086, 0x34eb).dato(1), Regla::pci(0x8086, 0x43ad).dato(1),
    Regla::pci(0x8086, 0x43ae).dato(1), Regla::pci(0x8086, 0x43d8).dato(1), Regla::pci(0x8086, 0x43e8).dato(1),
    Regla::pci(0x8086, 0x43e9).dato(1), Regla::pci(0x8086, 0x43ea).dato(1), Regla::pci(0x8086, 0x43eb).dato(1),
    Regla::pci(0x8086, 0x4dc5).dato(1), Regla::pci(0x8086, 0x4dc6).dato(1), Regla::pci(0x8086, 0x4de8).dato(1),
    Regla::pci(0x8086, 0x4de9).dato(1), Regla::pci(0x8086, 0x4dea).dato(1), Regla::pci(0x8086, 0x4deb).dato(1),
    Regla::pci(0x8086, 0x51c5).dato(1), Regla::pci(0x8086, 0x51c6).dato(1), Regla::pci(0x8086, 0x51d8).dato(1),
    Regla::pci(0x8086, 0x51d9).dato(1), Regla::pci(0x8086, 0x51e8).dato(1), Regla::pci(0x8086, 0x51e9).dato(1),
    Regla::pci(0x8086, 0x51ea).dato(1), Regla::pci(0x8086, 0x51eb).dato(1), Regla::pci(0x8086, 0x54c5).dato(1),
    Regla::pci(0x8086, 0x54c6).dato(1), Regla::pci(0x8086, 0x54e8).dato(1), Regla::pci(0x8086, 0x54e9).dato(1),
    Regla::pci(0x8086, 0x54ea).dato(1), Regla::pci(0x8086, 0x54eb).dato(1), Regla::pci(0x8086, 0x7750).dato(1),
    Regla::pci(0x8086, 0x7751).dato(1), Regla::pci(0x8086, 0x7778).dato(1), Regla::pci(0x8086, 0x7779).dato(1),
    Regla::pci(0x8086, 0x777a).dato(1), Regla::pci(0x8086, 0x777b).dato(1), Regla::pci(0x8086, 0x7a4c).dato(1),
    Regla::pci(0x8086, 0x7a4d).dato(1), Regla::pci(0x8086, 0x7a4e).dato(1), Regla::pci(0x8086, 0x7a4f).dato(1),
    Regla::pci(0x8086, 0x7a7c).dato(1), Regla::pci(0x8086, 0x7a7d).dato(1), Regla::pci(0x8086, 0x7acc).dato(1),
    Regla::pci(0x8086, 0x7acd).dato(1), Regla::pci(0x8086, 0x7ace).dato(1), Regla::pci(0x8086, 0x7acf).dato(1),
    Regla::pci(0x8086, 0x7afc).dato(1), Regla::pci(0x8086, 0x7afd).dato(1), Regla::pci(0x8086, 0x7e50).dato(1),
    Regla::pci(0x8086, 0x7e51).dato(1), Regla::pci(0x8086, 0x7e78).dato(1), Regla::pci(0x8086, 0x7e79).dato(1),
    Regla::pci(0x8086, 0x7e7a).dato(1), Regla::pci(0x8086, 0x7e7b).dato(1), Regla::pci(0x8086, 0x7f4c).dato(1),
    Regla::pci(0x8086, 0x7f4d).dato(1), Regla::pci(0x8086, 0x7f4e).dato(1), Regla::pci(0x8086, 0x7f4f).dato(1),
    Regla::pci(0x8086, 0x7f7a).dato(1), Regla::pci(0x8086, 0x7f7b).dato(1), Regla::pci(0x8086, 0x98c5).dato(1),
    Regla::pci(0x8086, 0x98c6).dato(1), Regla::pci(0x8086, 0x98e8).dato(1), Regla::pci(0x8086, 0x98e9).dato(1),
    Regla::pci(0x8086, 0x98ea).dato(1), Regla::pci(0x8086, 0x98eb).dato(1), Regla::pci(0x8086, 0x5aac).dato(2),
    Regla::pci(0x8086, 0x5aae).dato(2), Regla::pci(0x8086, 0x5ab0).dato(2), Regla::pci(0x8086, 0x5ab2).dato(2),
    Regla::pci(0x8086, 0x5ab4).dato(2), Regla::pci(0x8086, 0x5ab6).dato(2), Regla::pci(0x8086, 0x5ab8).dato(2),
    Regla::pci(0x8086, 0x5aba).dato(2), Regla::pci(0x8086, 0x31ac).dato(3), Regla::pci(0x8086, 0x31ae).dato(3),
    Regla::pci(0x8086, 0x31b0).dato(3), Regla::pci(0x8086, 0x31b2).dato(3), Regla::pci(0x8086, 0x31b4).dato(3),
    Regla::pci(0x8086, 0x31b6).dato(3), Regla::pci(0x8086, 0x31b8).dato(3), Regla::pci(0x8086, 0x31ba).dato(3),
    Regla::pci(0x8086, 0x02c5).dato(4), Regla::pci(0x8086, 0x02c6).dato(4), Regla::pci(0x8086, 0x02e8).dato(4),
    Regla::pci(0x8086, 0x02e9).dato(4), Regla::pci(0x8086, 0x02ea).dato(4), Regla::pci(0x8086, 0x02eb).dato(4),
    Regla::pci(0x8086, 0x06e8).dato(4), Regla::pci(0x8086, 0x06e9).dato(4), Regla::pci(0x8086, 0x06ea).dato(4),
    Regla::pci(0x8086, 0x06eb).dato(4), Regla::pci(0x8086, 0x9dc5).dato(4), Regla::pci(0x8086, 0x9dc6).dato(4),
    Regla::pci(0x8086, 0x9de8).dato(4), Regla::pci(0x8086, 0x9de9).dato(4), Regla::pci(0x8086, 0x9dea).dato(4),
    Regla::pci(0x8086, 0x9deb).dato(4), Regla::pci(0x8086, 0xa368).dato(4), Regla::pci(0x8086, 0xa369).dato(4),
    Regla::pci(0x8086, 0xa36a).dato(4), Regla::pci(0x8086, 0xa36b).dato(4), Regla::pci(0x8086, 0x4b44).dato(5),
    Regla::pci(0x8086, 0x4b45).dato(5), Regla::pci(0x8086, 0x4b4b).dato(5), Regla::pci(0x8086, 0x4b4c).dato(5),
    Regla::pci(0x8086, 0x4b78).dato(5), Regla::pci(0x8086, 0x4b79).dato(5), Regla::pci(0x8086, 0x4b7a).dato(5),
    Regla::pci(0x8086, 0x4b7b).dato(5), Regla::pci(0x8086, 0x4d50).dato(5), Regla::pci(0x8086, 0x4d51).dato(5),
    Regla::pci(0x8086, 0x4d78).dato(5), Regla::pci(0x8086, 0x4d79).dato(5), Regla::pci(0x8086, 0x4d7a).dato(5),
    Regla::pci(0x8086, 0x4d7b).dato(5), Regla::pci(0x8086, 0x6e4c).dato(5), Regla::pci(0x8086, 0x6e4d).dato(5),
    Regla::pci(0x8086, 0x6e4e).dato(5), Regla::pci(0x8086, 0x6e4f).dato(5), Regla::pci(0x8086, 0x6e7a).dato(5),
    Regla::pci(0x8086, 0x6e7b).dato(5), Regla::pci(0x8086, 0xa850).dato(5), Regla::pci(0x8086, 0xa851).dato(5),
    Regla::pci(0x8086, 0xa878).dato(5), Regla::pci(0x8086, 0xa879).dato(5), Regla::pci(0x8086, 0xa87a).dato(5),
    Regla::pci(0x8086, 0xa87b).dato(5), Regla::pci(0x8086, 0xd350).dato(5), Regla::pci(0x8086, 0xd351).dato(5),
    Regla::pci(0x8086, 0xd378).dato(5), Regla::pci(0x8086, 0xd379).dato(5), Regla::pci(0x8086, 0xd37a).dato(5),
    Regla::pci(0x8086, 0xd37b).dato(5), Regla::pci(0x8086, 0xe350).dato(5), Regla::pci(0x8086, 0xe351).dato(5),
    Regla::pci(0x8086, 0xe378).dato(5), Regla::pci(0x8086, 0xe379).dato(5), Regla::pci(0x8086, 0xe37a).dato(5),
    Regla::pci(0x8086, 0xe37b).dato(5), Regla::pci(0x8086, 0xe450).dato(5), Regla::pci(0x8086, 0xe451).dato(5),
    Regla::pci(0x8086, 0xe478).dato(5), Regla::pci(0x8086, 0xe479).dato(5), Regla::pci(0x8086, 0xe47a).dato(5),
    Regla::pci(0x8086, 0xe47b).dato(5),
];
