//! Qué chip es: los identificadores PCI de la familia y lo que se deduce de su
//! revisión.

use controlador::Regla;

pub const BROADCOM: u16 = 0x14e4;

macro_rules! reglas {
    ($($f:literal: $($d:literal)+;)*) => {
        &[$($(Regla::pci($f, $d),)+)*]
    };
}

/// Toda la familia BCM5700 a BCM57766 y BCM5720, con las variantes de
/// SysKonnect, Altima y Apple.
pub const IDENTIFICADORES: &[Regla] = reglas! {
    0x14e4: 0x1641 0x1642 0x1643 0x1644 0x1645 0x1646 0x1647 0x1648 0x1649 0x164d 0x1653 0x1654 0x1655 0x1656 0x1657
        0x1659 0x165a 0x165b 0x165d 0x165e 0x165f 0x1665 0x1668 0x1669 0x166a 0x166b 0x166e 0x1672 0x1673 0x1674
        0x1676 0x1677 0x1678 0x1679 0x167a 0x167b 0x167d 0x167e 0x167f 0x1680 0x1681 0x1682 0x1683 0x1684 0x1686
        0x1687 0x1688 0x1689 0x1690 0x1691 0x1692 0x1693 0x1694 0x1696 0x1698 0x1699 0x169a 0x169b 0x169c 0x169d
        0x16a0 0x16a6 0x16a7 0x16a8 0x16b0 0x16b1 0x16b2 0x16b3 0x16b4 0x16b5 0x16b6 0x16b7 0x16c6 0x16c7 0x16dd
        0x16f3 0x16f7 0x16fd 0x16fe 0x170d 0x170e 0x1712 0x1713;
    0x1148: 0x4400 0x4500;
    0x173b: 0x03e8 0x03e9 0x03ea 0x03eb;
    0x106b: 0x1645;
};

/// Familia de silicio.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Asic {
    A5700,
    A5701,
    A5703,
    A5704,
    A5705,
    A5750,
    A5752,
    A5714,
    A5780,
    A5755,
    A5787,
    A5906,
    A5784,
    A5761,
    A5785,
    A57780,
    A57765,
    A57766,
    A5717,
    A5719,
    A5720,
    A5762,
}

/// El chip con su revisión y las clases en que cae.
#[derive(Clone, Copy, Debug)]
pub struct Chip {
    pub asic: Asic,
    pub rev: u32,
}

/// Aparatos cuya revisión está en los registros `PRODID` de configuración.
pub fn registro_prodid(aparato: u16) -> u32 {
    match aparato {
        0x1655 | 0x1665 | 0x1656 | 0x1657 | 0x165f | 0x1683 | 0x1642 | 0x1687 | 0x1643 | 0x16f3 | 0x1641 => {
            crate::regs::PCI_PRODID_GEN2
        }
        0x16b1 | 0x16b5 | 0x16b0 | 0x16b4 | 0x16b2 | 0x16b6 | 0x1682 | 0x1686 | 0x16b7 | 0x16b3 => {
            crate::regs::PCI_PRODID_GEN15
        }
        _ => crate::regs::PCI_PRODID,
    }
}

impl Chip {
    /// De la revisión (`MISC_HOST_CTRL >> 16` o el registro `PRODID`).
    pub fn de(mut rev: u32) -> Option<Chip> {
        // El 5752 A0 de fábrica y el 5717 C0 se comportan como otros.
        if rev == 0x5000 {
            rev = 0x6000;
        }
        if rev == 0x0571_7200 {
            rev = 0x0572_0000;
        }
        let asic = match rev >> 12 {
            0x7 => Asic::A5700,
            0x0 => Asic::A5701,
            0x1 => Asic::A5703,
            0x2 => Asic::A5704,
            0x3 => Asic::A5705,
            0x4 => Asic::A5750,
            0x6 => Asic::A5752,
            0x9 => Asic::A5714,
            0x8 => Asic::A5780,
            0xa => Asic::A5755,
            0xb => Asic::A5787,
            0xc => Asic::A5906,
            0x5784 => Asic::A5784,
            0x5761 => Asic::A5761,
            0x5785 => Asic::A5785,
            0x57780 => Asic::A57780,
            0x57785 => Asic::A57765,
            0x57766 => Asic::A57766,
            0x5717 => Asic::A5717,
            0x5719 => Asic::A5719,
            0x5720 => Asic::A5720,
            0x5762 => Asic::A5762,
            _ => return None,
        };
        Some(Chip { asic, rev })
    }

    pub fn clase_57765(&self) -> bool {
        matches!(self.asic, Asic::A57765 | Asic::A57766)
    }

    pub fn g5717(&self) -> bool {
        matches!(self.asic, Asic::A5717 | Asic::A5719 | Asic::A5720)
    }

    pub fn g57765(&self) -> bool {
        self.clase_57765() || self.g5717() || self.asic == Asic::A5762
    }

    pub fn g5755(&self) -> bool {
        matches!(self.asic, Asic::A5755 | Asic::A5787 | Asic::A5784 | Asic::A5761 | Asic::A5785 | Asic::A57780)
            || self.g57765()
    }

    pub fn clase_5780(&self) -> bool {
        matches!(self.asic, Asic::A5780 | Asic::A5714)
    }

    pub fn g5750(&self) -> bool {
        matches!(self.asic, Asic::A5750 | Asic::A5752 | Asic::A5906) || self.g5755() || self.clase_5780()
    }

    pub fn g5705(&self) -> bool {
        self.asic == Asic::A5705 || self.g5750()
    }

    /// Los BCM54xx del 5700 y 5701.
    pub fn viejo(&self) -> bool {
        matches!(self.asic, Asic::A5700 | Asic::A5701)
    }

    /// Procesadores de reloj propio (CPMU).
    pub fn cpmu(&self) -> bool {
        matches!(self.asic, Asic::A5784 | Asic::A5761 | Asic::A5785 | Asic::A57780) || self.g57765()
    }

    /// El que admite anillos de recepción largos.
    pub fn anillo_largo(&self) -> bool {
        self.g5717() || self.asic == Asic::A5762
    }

    /// La segmentación que admite el chip; el 5719 A0 la tiene rota. La de
    /// firmware no convive con la gestión ASF: eso lo mira el controlador.
    pub fn tso(&self) -> Option<Tso> {
        if self.rev == 0x0571_9000 {
            None
        } else if self.g57765() {
            Some(Tso::Tres)
        } else if self.g5755() || self.asic == Asic::A5906 {
            Some(Tso::Dos)
        } else if self.g5750() {
            Some(Tso::Uno)
        } else if !matches!(self.asic, Asic::A5700 | Asic::A5701) && self.rev != 0x3000 {
            Some(Tso::Firmware)
        } else {
            None
        }
    }

    /// Admite tramas grandes.
    pub fn grandes(&self) -> bool {
        !self.g5705() || self.clase_5780() || (self.g57765() && self.rev != 0x0571_9000)
    }

    pub fn nombre(&self) -> &'static str {
        match self.asic {
            Asic::A5700 => "BCM5700",
            Asic::A5701 => "BCM5701",
            Asic::A5703 => "BCM5702/5703",
            Asic::A5704 => "BCM5704",
            Asic::A5705 => "BCM5705/5788/5901",
            Asic::A5750 => "BCM5750/5751",
            Asic::A5752 => "BCM5752",
            Asic::A5714 => "BCM5714/5715",
            Asic::A5780 => "BCM5780",
            Asic::A5755 => "BCM5755",
            Asic::A5787 => "BCM5754/5787",
            Asic::A5906 => "BCM5906",
            Asic::A5784 => "BCM5784/5764",
            Asic::A5761 => "BCM5761",
            Asic::A5785 => "BCM5785",
            Asic::A57780 => "BCM57780/57760/57788/57790",
            Asic::A57765 => "BCM57765/57761/57781/57785/57791/57795",
            Asic::A57766 => "BCM57766/57762/57782/57786",
            Asic::A5717 => "BCM5717/5718",
            Asic::A5719 => "BCM5719",
            Asic::A5720 => "BCM5720",
            Asic::A5762 => "BCM5762/5725/5727",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tso {
    /// La hace un programa en un procesador del chip (5703, 5704 y 5705).
    Firmware,
    /// Las opciones se cuentan en el MSS (5750, 5752 y 5714).
    Uno,
    /// Largo de cabeceras en los bits altos del MSS.
    Dos,
    /// Repartido entre el MSS y las banderas.
    Tres,
}
