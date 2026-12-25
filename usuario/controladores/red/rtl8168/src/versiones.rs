//! La tabla de las versiones 8169/8168/810x: qué bits de `TxConfig` las
//! delatan y qué pide cada una.

use controlador::familias::red::velocidades::{G1, M10, M100};
use realtek::version::{Entrada, Gen, Gestion, Mdio, Version};

use crate::{mac, phys};

const CIEN: u32 = M10 | M100;
const MIL: u32 = M10 | M100 | G1;

/// Lo común; cada versión cambia lo suyo.
const BASE: Version = Version {
    nombre: "",
    orden: 0,
    generacion: Gen::Express,
    mdio: Mdio::Phyar,
    base_gestion_alta: false,
    sin_irq_al_apagar_phy: false,
    firmware: None,
    admite: MIL,
    mtu_maximo: 0,
    rss: None,
    gestion: Gestion::No,
    arranque: mac::nada,
    phy: phys::nada,
};

static V02: Version = Version {
    nombre: "RTL8169s",
    orden: 2,
    generacion: Gen::Pci,
    mtu_maximo: 7 * 1024 - 18,
    arranque: mac::pci,
    phy: phys::s_8169,
    ..BASE
};

static V03: Version = Version {
    nombre: "RTL8110s",
    orden: 3,
    generacion: Gen::Pci,
    mtu_maximo: 7 * 1024 - 18,
    arranque: mac::pci,
    phy: phys::s_8169,
    ..BASE
};

static V04: Version = Version {
    nombre: "RTL8169sb/8110sb",
    orden: 4,
    generacion: Gen::Pci,
    mtu_maximo: 7 * 1024 - 18,
    arranque: mac::pci,
    phy: phys::sb_8169,
    ..BASE
};

static V05: Version = Version {
    nombre: "RTL8169sc/8110sc",
    orden: 5,
    generacion: Gen::Pci,
    mtu_maximo: 7 * 1024 - 18,
    arranque: mac::pci,
    phy: phys::scd_8169,
    ..BASE
};

static V06: Version = Version {
    nombre: "RTL8169sc/8110sc (XID 98x)",
    orden: 6,
    generacion: Gen::Pci,
    mtu_maximo: 7 * 1024 - 18,
    arranque: mac::pci,
    phy: phys::sce_8169,
    ..BASE
};

static V07: Version = Version {
    nombre: "RTL8102e",
    orden: 7,
    admite: CIEN,
    arranque: mac::a_8102e_1,
    phy: phys::a_8102e,
    ..BASE
};

static V08: Version = Version {
    nombre: "RTL8102e (XID 249)",
    orden: 8,
    admite: CIEN,
    arranque: mac::a_8102e_3,
    phy: phys::a_8102e,
    ..BASE
};

static V09: Version = Version {
    nombre: "RTL8102e/8103e",
    orden: 9,
    admite: CIEN,
    arranque: mac::a_8102e_2,
    phy: phys::a_8102e,
    ..BASE
};

static V10: Version = Version {
    nombre: "RTL8101e/8100e",
    orden: 10,
    admite: CIEN,
    ..BASE
};

static V14: Version = Version {
    nombre: "RTL8401",
    orden: 14,
    admite: CIEN,
    arranque: mac::a_8401,
    phy: phys::a_8401,
    ..BASE
};

static V17: Version = Version {
    nombre: "RTL8168b/8111b",
    orden: 17,
    mtu_maximo: 4 * 1024 - 18,
    arranque: mac::b,
    phy: phys::bef,
    ..BASE
};

static V18: Version = Version {
    nombre: "RTL8168cp/8111cp",
    orden: 18,
    mtu_maximo: 6 * 1024 - 18,
    arranque: mac::cp_1,
    phy: phys::cp_1,
    ..BASE
};

static V19: Version = Version {
    nombre: "RTL8168c/8111c",
    orden: 19,
    mtu_maximo: 6 * 1024 - 18,
    arranque: mac::c_1,
    phy: phys::c_1,
    ..BASE
};

static V20: Version = Version {
    nombre: "RTL8168c/8111c (XID 3c2)",
    orden: 20,
    mtu_maximo: 6 * 1024 - 18,
    arranque: mac::c_2,
    phy: phys::c_2,
    ..BASE
};

static V21: Version = Version {
    nombre: "RTL8168c/8111c (XID 3c3)",
    orden: 21,
    mtu_maximo: 6 * 1024 - 18,
    arranque: mac::c_2,
    phy: phys::c_3,
    ..BASE
};

static V22: Version = Version {
    nombre: "RTL8168c/8111c (XID 3cx)",
    orden: 22,
    mtu_maximo: 6 * 1024 - 18,
    arranque: mac::c_4,
    phy: phys::c_3,
    ..BASE
};

static V23: Version = Version {
    nombre: "RTL8168cp/8111cp (XID 3c9)",
    orden: 23,
    mtu_maximo: 6 * 1024 - 18,
    arranque: mac::cp_2,
    phy: phys::cp_2,
    ..BASE
};

static V24: Version = Version {
    nombre: "RTL8168cp/8111cp (XID 3cx)",
    orden: 24,
    mtu_maximo: 6 * 1024 - 18,
    arranque: mac::cp_3,
    phy: phys::cp_2,
    ..BASE
};

static V25: Version = Version {
    nombre: "RTL8168d/8111d",
    orden: 25,
    firmware: Some("rtl_nic/rtl8168d-1.fw"),
    mtu_maximo: 9 * 1024 - 18,
    arranque: mac::d,
    phy: phys::d_1,
    ..BASE
};

static V26: Version = Version {
    nombre: "RTL8168d/8111d (XID 28x)",
    orden: 26,
    firmware: Some("rtl_nic/rtl8168d-2.fw"),
    mtu_maximo: 9 * 1024 - 18,
    arranque: mac::d,
    phy: phys::d_2,
    ..BASE
};

static V28: Version = Version {
    nombre: "RTL8168dp/8111dp",
    orden: 28,
    mdio: Mdio::Dp,
    mtu_maximo: 9 * 1024 - 18,
    gestion: Gestion::Dp,
    arranque: mac::d_4,
    phy: phys::d_4,
    ..BASE
};

static V31: Version = Version {
    nombre: "RTL8168dp/8111dp (XID 28b)",
    orden: 31,
    mdio: Mdio::Dp,
    mtu_maximo: 9 * 1024 - 18,
    gestion: Gestion::Dp,
    arranque: mac::d,
    ..BASE
};

static V29: Version = Version {
    nombre: "RTL8105e",
    orden: 29,
    firmware: Some("rtl_nic/rtl8105e-1.fw"),
    admite: CIEN,
    arranque: mac::a_8105e_1,
    phy: phys::a_8105e,
    ..BASE
};

static V30: Version = Version {
    nombre: "RTL8105e (XID 40x)",
    orden: 30,
    firmware: Some("rtl_nic/rtl8105e-1.fw"),
    admite: CIEN,
    arranque: mac::a_8105e_2,
    phy: phys::a_8105e,
    ..BASE
};

static V32: Version = Version {
    nombre: "RTL8168e/8111e",
    orden: 32,
    firmware: Some("rtl_nic/rtl8168e-1.fw"),
    mtu_maximo: 9 * 1024 - 18,
    arranque: mac::e_1,
    phy: phys::e_1,
    ..BASE
};

static V33: Version = Version {
    nombre: "RTL8168e/8111e (XID 2cx)",
    orden: 33,
    firmware: Some("rtl_nic/rtl8168e-2.fw"),
    mtu_maximo: 9 * 1024 - 18,
    arranque: mac::e_1,
    phy: phys::e_1,
    ..BASE
};

static V34: Version = Version {
    nombre: "RTL8168evl/8111evl",
    orden: 34,
    firmware: Some("rtl_nic/rtl8168e-3.fw"),
    mtu_maximo: 9 * 1024 - 18,
    arranque: mac::e_2,
    phy: phys::e_2,
    ..BASE
};

static V35: Version = Version {
    nombre: "RTL8168f/8111f",
    orden: 35,
    firmware: Some("rtl_nic/rtl8168f-1.fw"),
    mtu_maximo: 9 * 1024 - 18,
    arranque: mac::f_1,
    phy: phys::f_1,
    ..BASE
};

static V36: Version = Version {
    nombre: "RTL8168f/8111f (XID 481)",
    orden: 36,
    firmware: Some("rtl_nic/rtl8168f-2.fw"),
    mtu_maximo: 9 * 1024 - 18,
    arranque: mac::f_1,
    phy: phys::f_2,
    ..BASE
};

static V37: Version = Version {
    nombre: "RTL8402",
    orden: 37,
    firmware: Some("rtl_nic/rtl8402-1.fw"),
    admite: CIEN,
    mtu_maximo: 9 * 1024 - 18,
    arranque: mac::a_8402,
    phy: phys::a_8402,
    ..BASE
};

static V38: Version = Version {
    nombre: "RTL8411",
    orden: 38,
    firmware: Some("rtl_nic/rtl8411-1.fw"),
    mtu_maximo: 9 * 1024 - 18,
    arranque: mac::a_8411,
    phy: phys::a_8411,
    ..BASE
};

static V39: Version = Version {
    nombre: "RTL8106e",
    orden: 39,
    firmware: Some("rtl_nic/rtl8106e-1.fw"),
    admite: CIEN,
    mtu_maximo: 9 * 1024 - 18,
    arranque: mac::a_8106,
    phy: phys::a_8106e,
    ..BASE
};

static V40: Version = Version {
    nombre: "RTL8168g/8111g",
    orden: 40,
    mdio: Mdio::Ocp,
    sin_irq_al_apagar_phy: true,
    firmware: Some("rtl_nic/rtl8168g-2.fw"),
    mtu_maximo: 9 * 1024 - 18,
    arranque: mac::g_1,
    phy: phys::g_1,
    ..BASE
};

static V42: Version = Version {
    nombre: "RTL8168gu/8111gu",
    orden: 42,
    mdio: Mdio::Ocp,
    firmware: Some("rtl_nic/rtl8168g-3.fw"),
    mtu_maximo: 9 * 1024 - 18,
    arranque: mac::g_2,
    phy: phys::g_2,
    ..BASE
};

static V43: Version = Version {
    nombre: "RTL8106eus",
    orden: 43,
    mdio: Mdio::Ocp,
    firmware: Some("rtl_nic/rtl8106e-2.fw"),
    admite: CIEN,
    mtu_maximo: 9 * 1024 - 18,
    arranque: mac::g_2,
    phy: phys::g_2,
    ..BASE
};

static V44: Version = Version {
    nombre: "RTL8411b",
    orden: 44,
    mdio: Mdio::Ocp,
    firmware: Some("rtl_nic/rtl8411-2.fw"),
    mtu_maximo: 9 * 1024 - 18,
    arranque: mac::a_8411_2,
    phy: phys::g_2,
    ..BASE
};

static V46: Version = Version {
    nombre: "RTL8168h/8111h",
    orden: 46,
    mdio: Mdio::Ocp,
    firmware: Some("rtl_nic/rtl8168h-2.fw"),
    mtu_maximo: 9 * 1024 - 18,
    arranque: mac::h_1,
    phy: phys::h_2,
    ..BASE
};

static V48: Version = Version {
    nombre: "RTL8107e",
    orden: 48,
    mdio: Mdio::Ocp,
    firmware: Some("rtl_nic/rtl8107e-2.fw"),
    admite: CIEN,
    mtu_maximo: 9 * 1024 - 18,
    arranque: mac::h_1,
    phy: phys::h_2,
    ..BASE
};

static V51: Version = Version {
    nombre: "RTL8168ep/8111ep",
    orden: 51,
    mdio: Mdio::Ocp,
    mtu_maximo: 9 * 1024 - 18,
    gestion: Gestion::Ep,
    arranque: mac::ep_3,
    phy: phys::ep_2,
    ..BASE
};

static V52: Version = Version {
    nombre: "RTL8168fp/RTL8117",
    orden: 52,
    mdio: Mdio::Ocp,
    base_gestion_alta: true,
    mtu_maximo: 9 * 1024 - 18,
    gestion: Gestion::Ep,
    arranque: mac::a_8117,
    phy: phys::a_8117,
    ..BASE
};

static V52F: Version = Version {
    nombre: "RTL8168fp/RTL8117 (con firmware)",
    orden: 52,
    mdio: Mdio::Ocp,
    base_gestion_alta: true,
    firmware: Some("rtl_nic/rtl8168fp-3.fw"),
    mtu_maximo: 9 * 1024 - 18,
    gestion: Gestion::Ep,
    arranque: mac::a_8117,
    phy: phys::a_8117,
    ..BASE
};

/// Manda la primera fila que coincida.
pub static GIGABIT: &[Entrada] = &[
    Entrada { mascara: 0x7cf, valor: 0x54b, version: &V52 },
    Entrada { mascara: 0x7cf, valor: 0x54a, version: &V52F },
    Entrada { mascara: 0x7cf, valor: 0x502, version: &V51 },
    Entrada { mascara: 0x7cf, valor: 0x541, version: &V46 },
    Entrada { mascara: 0x7cf, valor: 0x540, version: &V46 },
    Entrada { mascara: 0x7cf, valor: 0x6c0, version: &V46 },
    Entrada { mascara: 0x7cf, valor: 0x5c8, version: &V44 },
    Entrada { mascara: 0x7cf, valor: 0x509, version: &V42 },
    Entrada { mascara: 0x7cf, valor: 0x4c0, version: &V40 },
    Entrada { mascara: 0x7c8, valor: 0x488, version: &V38 },
    Entrada { mascara: 0x7cf, valor: 0x481, version: &V36 },
    Entrada { mascara: 0x7cf, valor: 0x480, version: &V35 },
    Entrada { mascara: 0x7c8, valor: 0x2c8, version: &V34 },
    Entrada { mascara: 0x7cf, valor: 0x2c1, version: &V32 },
    Entrada { mascara: 0x7c8, valor: 0x2c0, version: &V33 },
    Entrada { mascara: 0x7cf, valor: 0x281, version: &V25 },
    Entrada { mascara: 0x7c8, valor: 0x280, version: &V26 },
    Entrada { mascara: 0x7cf, valor: 0x28a, version: &V28 },
    Entrada { mascara: 0x7cf, valor: 0x28b, version: &V31 },
    Entrada { mascara: 0x7cf, valor: 0x3c9, version: &V23 },
    Entrada { mascara: 0x7cf, valor: 0x3c8, version: &V18 },
    Entrada { mascara: 0x7c8, valor: 0x3c8, version: &V24 },
    Entrada { mascara: 0x7cf, valor: 0x3c0, version: &V19 },
    Entrada { mascara: 0x7cf, valor: 0x3c2, version: &V20 },
    Entrada { mascara: 0x7cf, valor: 0x3c3, version: &V21 },
    Entrada { mascara: 0x7c8, valor: 0x3c0, version: &V22 },
    Entrada { mascara: 0x7c8, valor: 0x380, version: &V17 },
    Entrada { mascara: 0x7c8, valor: 0x448, version: &V39 },
    Entrada { mascara: 0x7c8, valor: 0x440, version: &V37 },
    Entrada { mascara: 0x7cf, valor: 0x409, version: &V29 },
    Entrada { mascara: 0x7c8, valor: 0x408, version: &V30 },
    Entrada { mascara: 0x7cf, valor: 0x349, version: &V08 },
    Entrada { mascara: 0x7cf, valor: 0x249, version: &V08 },
    Entrada { mascara: 0x7cf, valor: 0x348, version: &V07 },
    Entrada { mascara: 0x7cf, valor: 0x248, version: &V07 },
    Entrada { mascara: 0x7cf, valor: 0x240, version: &V14 },
    Entrada { mascara: 0x7c8, valor: 0x348, version: &V09 },
    Entrada { mascara: 0x7c8, valor: 0x248, version: &V09 },
    Entrada { mascara: 0x7c8, valor: 0x340, version: &V10 },
    Entrada { mascara: 0xfc8, valor: 0x980, version: &V06 },
    Entrada { mascara: 0xfc8, valor: 0x180, version: &V05 },
    Entrada { mascara: 0xfc8, valor: 0x100, version: &V04 },
    Entrada { mascara: 0xfc8, valor: 0x040, version: &V03 },
    Entrada { mascara: 0xfc8, valor: 0x008, version: &V02 },
];

/// Los de solo 10/100 (`10ec:8136`), donde dos bits de versión son otro chip.
pub static CIEN_MEGAS: &[Entrada] = &[
    Entrada { mascara: 0x7cf, valor: 0x509, version: &V43 },
    Entrada { mascara: 0x7cf, valor: 0x541, version: &V48 },
    Entrada { mascara: 0x7c8, valor: 0x448, version: &V39 },
    Entrada { mascara: 0x7c8, valor: 0x440, version: &V37 },
    Entrada { mascara: 0x7cf, valor: 0x409, version: &V29 },
    Entrada { mascara: 0x7c8, valor: 0x408, version: &V30 },
    Entrada { mascara: 0x7cf, valor: 0x349, version: &V08 },
    Entrada { mascara: 0x7cf, valor: 0x249, version: &V08 },
    Entrada { mascara: 0x7cf, valor: 0x348, version: &V07 },
    Entrada { mascara: 0x7cf, valor: 0x248, version: &V07 },
    Entrada { mascara: 0x7cf, valor: 0x240, version: &V14 },
    Entrada { mascara: 0x7c8, valor: 0x348, version: &V09 },
    Entrada { mascara: 0x7c8, valor: 0x248, version: &V09 },
    Entrada { mascara: 0x7c8, valor: 0x340, version: &V10 },
];

/// Para mirar un registro de un 8168fp antes de tomarlo.
pub const FP: &Version = &V52;
