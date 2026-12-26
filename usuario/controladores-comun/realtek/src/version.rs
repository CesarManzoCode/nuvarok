//! Lo que distingue a una versión del chip de otra, y cómo se reconoce por los
//! bits de `TxConfig`.
//!
//! `orden` numera las versiones de la familia según aparecieron (2 el primer
//! 8169S, 80 el 8127A): varias diferencias de comportamiento valen «desde esta
//! en adelante».

use biblioteca::Aparato;

use crate::hw::{self, Hw};
use crate::phy::Phy;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Gen {
    /// 8169/8110 en PCI clásico.
    Pci,
    /// 8168/8111, 810x y 8411 en PCIe.
    Express,
    /// 2,5 Gbit/s y más.
    Multigiga,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mdio {
    /// Por el registro `PHYAR`.
    Phyar,
    /// `PHYAR` con la puerta del 8168dp.
    Dp,
    /// PHY interno en el OCP.
    Ocp,
}

/// Cómo reparte la recepción en varias colas.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FormatoRss {
    /// Descriptores de 32 bytes (8125B); se encienden en `RxConfig`.
    Largo,
    /// Descriptores de 16 bytes con el resumen delante (8125BP en adelante).
    Corto,
}

#[derive(Clone, Copy)]
pub struct Rss {
    pub formato: FormatoRss,
    /// Bit del cambio de enlace en el estado por vectores. El vector con ese
    /// número es el que lo avisa.
    pub bit_enlace: u32,
    /// Bit de «envío terminado» de la primera cola; `None` si sale por el
    /// vector de la recepción 0.
    pub bit_envio: Option<u32>,
}

/// La gestión remota de la placa que comparte el chip.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Gestion {
    No,
    Dp,
    Ep,
    Bp,
}

/// Lo que recibe la secuencia propia de una versión al arrancar.
pub struct Arranque<'a> {
    pub hw: &'a Hw,
    pub aparato: &'a Aparato,
    pub mtu: u16,
}

pub struct Version {
    pub nombre: &'static str,
    pub orden: u8,
    pub generacion: Gen,
    pub mdio: Mdio,
    /// El canal de gestión está desplazado (8168fp).
    pub base_gestion_alta: bool,
    pub sin_irq_al_apagar_phy: bool,
    /// Nombre completo (`rtl_nic/…`) del que pide.
    pub firmware: Option<&'static str>,
    /// Bits de `velocidades` que sabe negociar.
    pub admite: u32,
    /// El MTU mayor que admite (0: solo 1500).
    pub mtu_maximo: u16,
    pub rss: Option<Rss>,
    pub gestion: Gestion,
    /// Los ajustes del MAC y del enlace PCIe propios de la versión.
    pub arranque: fn(&Arranque<'_>),
    /// Los ajustes del PHY.
    pub phy: fn(&mut Phy<'_>),
}

/// Una fila de la tabla: `(xid & mascara) == valor`. Manda la primera.
pub struct Entrada {
    pub mascara: u32,
    pub valor: u32,
    pub version: &'static Version,
}

/// Los bits de versión de `TxConfig`.
pub fn xid(tx_config: u32) -> u32 {
    (tx_config >> 20) & 0xfcf
}

/// Busca el chip en la tabla. `extendidas`: los que no caben en `TxConfig` y se
/// distinguen por un segundo registro. `Err` trae lo que se leyó.
pub fn identificar(
    r: &controlador::pci::Registros,
    tabla: &[Entrada],
    extendidas: &[(u32, &'static Version)],
) -> Result<&'static Version, (u32, u32)> {
    let id = xid(r.leer32(hw::TX_CONFIG));
    if id & 0x7cf == 0x7c8 {
        // Solo los de 2,5 Gbit/s miden lo bastante para tener este registro.
        if r.largo() < hw::TX_CONFIG_V2 + 4 {
            return Err((id, 0));
        }
        let v2 = r.leer32(hw::TX_CONFIG_V2);
        return extendidas.iter().find(|(valor, _)| v2 & 0x7fff_ffff == *valor).map(|&(_, v)| v).ok_or((id, v2));
    }
    tabla.iter().find(|e| id & e.mascara == e.valor).map(|e| e.version).ok_or((id, 0))
}
