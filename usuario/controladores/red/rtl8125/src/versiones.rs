//! La tabla de las versiones de 2,5 a 10 Gbit/s.

use controlador::familias::red::velocidades::{G1, G2_5, G5, G10, M10, M100};
use realtek::version::{Entrada, FormatoRss, Gen, Gestion, Mdio, Rss, Version};

use crate::{mac, phys};

const HASTA_2G: u32 = M10 | M100 | G1 | G2_5;
const HASTA_5G: u32 = HASTA_2G | G5;
const HASTA_10G: u32 = HASTA_5G | G10;

const BASE: Version = Version {
    nombre: "",
    orden: 0,
    generacion: Gen::Multigiga,
    mdio: Mdio::Ocp,
    base_gestion_alta: false,
    sin_irq_al_apagar_phy: false,
    firmware: None,
    admite: HASTA_2G,
    // Con sus 22 bytes de envoltura cabe en el búfer mayor (0x3ff8).
    mtu_maximo: 16 * 1024 - 30,
    rss: None,
    gestion: Gestion::No,
    arranque: mac::comun,
    phy: phys::nada,
};

static V61: Version = Version {
    nombre: "RTL8125A",
    orden: 61,
    firmware: Some("rtl_nic/rtl8125a-3.fw"),
    arranque: mac::a_8125a,
    phy: phys::a_8125a,
    ..BASE
};

static V63: Version = Version {
    nombre: "RTL8125B",
    orden: 63,
    firmware: Some("rtl_nic/rtl8125b-2.fw"),
    rss: Some(Rss { formato: FormatoRss::Largo, bit_enlace: 21, bit_envio: Some(16) }),
    arranque: mac::a_8125b,
    phy: phys::a_8125b,
    ..BASE
};

static V64A: Version = Version {
    nombre: "RTL8125D",
    orden: 64,
    firmware: Some("rtl_nic/rtl8125d-1.fw"),
    rss: Some(Rss { formato: FormatoRss::Corto, bit_enlace: 18, bit_envio: Some(16) }),
    phy: phys::a_8125d,
    ..BASE
};

static V64B: Version = Version {
    nombre: "RTL8125D (XID 689)",
    orden: 64,
    firmware: Some("rtl_nic/rtl8125d-2.fw"),
    rss: Some(Rss { formato: FormatoRss::Corto, bit_enlace: 18, bit_envio: Some(16) }),
    phy: phys::a_8125d,
    ..BASE
};

static V64K: Version = Version {
    nombre: "RTL8125K",
    orden: 64,
    firmware: Some("rtl_nic/rtl8125k-1.fw"),
    rss: Some(Rss { formato: FormatoRss::Corto, bit_enlace: 18, bit_envio: Some(16) }),
    phy: phys::a_8125d,
    ..BASE
};

static V64N: Version = Version {
    nombre: "RTL9151A",
    orden: 64,
    firmware: Some("rtl_nic/rtl9151a-1.fw"),
    rss: Some(Rss { formato: FormatoRss::Corto, bit_enlace: 18, bit_envio: Some(16) }),
    phy: phys::a_8125d,
    ..BASE
};

static V64S: Version = Version {
    nombre: "RTL9151AS",
    orden: 64,
    firmware: Some("rtl_nic/rtl9151a-1.fw"),
    phy: phys::a_8125d,
    ..BASE
};

static V65: Version = Version {
    nombre: "RTL8125CP",
    orden: 65,
    firmware: Some("rtl_nic/rtl8125cp-1.fw"),
    rss: Some(Rss { formato: FormatoRss::Corto, bit_enlace: 29, bit_envio: Some(27) }),
    phy: phys::a_8125cp,
    ..BASE
};

static V66: Version = Version {
    nombre: "RTL8125BP",
    orden: 66,
    firmware: Some("rtl_nic/rtl8125bp-2.fw"),
    rss: Some(Rss { formato: FormatoRss::Corto, bit_enlace: 29, bit_envio: None }),
    gestion: Gestion::Bp,
    phy: phys::a_8125bp,
    ..BASE
};

static V70A: Version = Version {
    nombre: "RTL8126A (XID 649)",
    orden: 70,
    firmware: Some("rtl_nic/rtl8126a-2.fw"),
    admite: HASTA_5G,
    arranque: mac::a_8126a,
    phy: phys::a_8126a,
    ..BASE
};

static V70B: Version = Version {
    nombre: "RTL8126A",
    orden: 70,
    firmware: Some("rtl_nic/rtl8126a-3.fw"),
    admite: HASTA_5G,
    arranque: mac::a_8126a,
    phy: phys::a_8126a,
    ..BASE
};

pub static V80: Version = Version {
    nombre: "RTL8127A",
    orden: 80,
    firmware: Some("rtl_nic/rtl8127a-1.fw"),
    admite: HASTA_10G,
    rss: Some(Rss { formato: FormatoRss::Corto, bit_enlace: 29, bit_envio: Some(8) }),
    phy: phys::a_8127a,
    ..BASE
};

pub static TABLA: &[Entrada] = &[
    Entrada { mascara: 0x7cf, valor: 0x6c9, version: &V80 },
    Entrada { mascara: 0x7cf, valor: 0x64a, version: &V70B },
    Entrada { mascara: 0x7cf, valor: 0x649, version: &V70A },
    Entrada { mascara: 0x7cf, valor: 0x681, version: &V66 },
    Entrada { mascara: 0x7cf, valor: 0x708, version: &V65 },
    Entrada { mascara: 0x7cf, valor: 0x68b, version: &V64N },
    Entrada { mascara: 0x7cf, valor: 0x68a, version: &V64K },
    Entrada { mascara: 0x7cf, valor: 0x689, version: &V64B },
    Entrada { mascara: 0x7cf, valor: 0x688, version: &V64A },
    Entrada { mascara: 0x7cf, valor: 0x641, version: &V63 },
    Entrada { mascara: 0x7cf, valor: 0x609, version: &V61 },
];

/// Los que se distinguen por el segundo registro de versión.
pub static EXTENDIDAS: &[(u32, &Version)] = &[(0x0000_0000, &V64S)];
