//! El PHY: cobre (integrado) o SerDes 1000/2500BASE-X de 5706, 5708 y 5709.

use controlador::familias::red::{EstadoEnlace, Negociar, velocidades};
use controlador::{Fallo, espera};

use crate::acceso::Acceso;
use crate::regs::*;

// Registros estándar de IEEE 802.3, cláusula 22.
const BMCR: u32 = 0;
const BMSR: u32 = 1;
const PHYSID1: u32 = 2;
const PHYSID2: u32 = 3;
const ADVERTISE: u32 = 4;
const LPA: u32 = 5;
const CTRL1000: u32 = 9;
const STAT1000: u32 = 10;
const BMCR_RESET: u32 = 0x8000;
const BMCR_LOOPBACK: u32 = 0x4000;
const BMCR_SPEED100: u32 = 0x2000;
const BMCR_ANENABLE: u32 = 0x1000;
const BMCR_ANRESTART: u32 = 0x0200;
const BMCR_FULLDPLX: u32 = 0x0100;
const BMCR_SPEED1000: u32 = 0x0040;
const BMSR_LSTATUS: u32 = 0x0004;

/// Lo que se pidió negociar y lo que dice el PHY.
pub struct Phy {
    pub serdes: bool,
    pub capaz_2g5: bool,
    pub direccion: u32,
    pub id: u32,
    pub como: Negociar,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Enlace {
    pub estado: EstadoEnlace,
    pub pausa_rx: bool,
    pub pausa_tx: bool,
}

impl Phy {
    fn transaccion(&self, a: &Acceso, orden: u32) -> Result<u32, Fallo> {
        a.escribir(EMAC_MDIO_COMM, orden | self.direccion << 21 | MDIO_BUSY | MDIO_DISEXT);
        espera::exigir("el bus MDIO", 2_000, || a.leer(EMAC_MDIO_COMM) & MDIO_BUSY == 0)?;
        espera::pausa_us(5);
        Ok(a.leer(EMAC_MDIO_COMM) & 0xffff)
    }

    fn leer(&self, a: &Acceso, r: u32) -> Result<u32, Fallo> {
        self.transaccion(a, MDIO_READ | r << 16)
    }

    fn escribir(&self, a: &Acceso, r: u32, v: u32) -> Result<(), Fallo> {
        self.transaccion(a, MDIO_WRITE | r << 16 | (v & 0xffff)).map(|_| ())
    }

    fn cambiar(&self, a: &Acceso, r: u32, quitar: u32, poner: u32) -> Result<(), Fallo> {
        let v = self.leer(a, r)?;
        self.escribir(a, r, (v & !quitar) | poner)
    }

    fn serdes_5709(&self, a: &Acceso) -> bool {
        self.serdes && a.es_5709()
    }

    /// En el SerDes del 5709 los registros IEEE van corridos 0x10.
    fn ieee(&self, a: &Acceso, r: u32) -> u32 {
        if self.serdes_5709(a) { r + 0x10 } else { r }
    }

    fn reset(&self, a: &Acceso) -> Result<(), Fallo> {
        let r = self.ieee(a, BMCR);
        self.escribir(a, r, BMCR_RESET)?;
        for _ in 0..100 {
            espera::pausa_us(10);
            if self.leer(a, r)? & BMCR_RESET == 0 {
                return Ok(());
            }
        }
        Err(Fallo::plazo("el reinicio del PHY"))
    }

    pub fn iniciar(&mut self, a: &Acceso, grandes: bool) -> Result<(), Fallo> {
        a.escribir(EMAC_ATTENTION_ENA, EMAC_ATTENTION_LINK);
        self.id = self.leer(a, PHYSID1)? << 16 | self.leer(a, PHYSID2)?;
        match (self.serdes, a.chip()) {
            (false, _) => self.iniciar_cobre(a, grandes)?,
            (true, 0x5706) => self.iniciar_5706s(a, grandes)?,
            (true, 0x5708) => self.iniciar_5708s(a)?,
            (true, _) => self.iniciar_5709s(a)?,
        }
        self.negociar(a)
    }

    fn iniciar_cobre(&self, a: &Acceso, grandes: bool) -> Result<(), Fallo> {
        self.reset(a)?;
        // Corrección de CRC de 5706 y 5708.
        if !a.es_5709() {
            for (r, v) in [
                (0x18, 0x0c00),
                (0x17, 0x000a),
                (0x15, 0x310b),
                (0x17, 0x201f),
                (0x15, 0x9506),
                (0x17, 0x401f),
                (0x15, 0x14e2),
                (0x18, 0x0400),
            ] {
                self.escribir(a, r, v)?;
            }
        } else if a.rev() < 2 {
            // 5709 A y B: sin DAC temprano.
            self.escribir(a, 0x17, 0x0f08)?;
            self.cambiar(a, 0x15, 1 << 8, 0)?;
        }
        // Tramas grandes en el PHY.
        self.escribir(a, 0x18, 0x7)?;
        if grandes {
            self.cambiar(a, 0x18, 0, 0x4000)?;
            self.cambiar(a, 0x10, 0, 1)?;
        } else {
            self.cambiar(a, 0x18, 0x4007, 0)?;
            self.cambiar(a, 0x10, 1, 0)?;
        }
        self.escribir(a, 0x18, 0x7007)?;
        let auto_mdix = if a.es_5709() { 1 << 9 } else { 0 };
        self.cambiar(a, 0x18, 0, 1 << 15 | 1 << 4 | auto_mdix)
    }

    fn iniciar_5706s(&self, a: &Acceso, grandes: bool) -> Result<(), Fallo> {
        self.reset(a)?;
        a.escribir(GP_HW_CTL0, 0x300);
        self.escribir(a, 0x18, 0x7)?;
        let v = self.leer(a, 0x18)?;
        self.escribir(a, 0x18, if grandes { (v & 0xfff8) | 0x4000 } else { v & !0x4007 })?;
        self.escribir(a, 0x1c, 0x6c00)?;
        let v = self.leer(a, 0x1c)?;
        self.escribir(a, 0x1c, if grandes { (v & 0x3ff) | 0xec02 } else { (v & 0x3fd) | 0xec00 })
    }

    fn iniciar_5708s(&self, a: &Acceso) -> Result<(), Fallo> {
        self.reset(a)?;
        // Registro 0x1f: elige el bloque.
        self.escribir(a, 0x1f, 0x0002)?;
        self.escribir(a, 0x10, 0x0001)?;
        self.escribir(a, 0x1f, 0x0000)?;
        self.cambiar(a, 0x10, 0, 0x0010 | 0x0001)?;
        self.cambiar(a, 0x11, 0, 0x0001)?;
        if self.capaz_2g5 {
            self.cambiar(a, 0x0b, 0, 0x1)?;
        }
        self.escribir(a, 0x1f, 0x0005)?;
        self.cambiar(a, 0x15, 0x30, 0)?;
        self.escribir(a, 0x1f, 0x0000)
    }

    fn iniciar_5709s(&self, a: &Acceso) -> Result<(), Fallo> {
        self.escribir(a, 0x1f, 0xffd0)?;
        self.escribir(a, 0x1e, 0x3800)?;
        self.escribir(a, 0x1f, 0xffe0)?;
        self.reset(a)?;
        self.escribir(a, 0x1f, 0x8300)?;
        self.cambiar(a, 0x10, 0x10, 0x01)?;
        self.escribir(a, 0x1f, 0x8320)?;
        let g = u32::from(self.capaz_2g5);
        self.cambiar(a, 0x19, 0x1, g)?;
        self.escribir(a, 0x1f, 0x8350)?;
        self.cambiar(a, 0x10, 0, 0x2 | 0x1)?;
        self.escribir(a, 0x1f, 0x8370)?;
        self.escribir(a, 0x12, 0x8000 | 0x4000 | 0x2000)?;
        self.escribir(a, 0x1f, 0xffe0)
    }

    /// Anuncia o fuerza lo que dice `como`.
    pub fn negociar(&self, a: &Acceso) -> Result<(), Fallo> {
        let bmcr = self.ieee(a, BMCR);
        let anuncio = self.ieee(a, ADVERTISE);
        if let Negociar::Fijo(mbit, completo) = self.como {
            let duplex = if completo { BMCR_FULLDPLX } else { 0 };
            let v = match (self.serdes, mbit) {
                (false, 10) => duplex,
                (false, 100) => BMCR_SPEED100 | duplex,
                (true, 1000) => BMCR_SPEED1000 | duplex,
                _ => return Err(Fallo::no_soportado("esa velocidad fija con este PHY")),
            };
            // Soltar el enlace para que el otro lado note el cambio.
            self.escribir(a, bmcr, BMCR_LOOPBACK)?;
            espera::pausa_ms(50);
            return self.escribir(a, bmcr, v);
        }
        let bits = match self.como {
            Negociar::Solo(b) => b,
            _ => u32::MAX,
        };
        // Pausa simétrica y asimétrica.
        if self.serdes {
            let v = if bits & (velocidades::G1 | velocidades::G2_5) != 0 { 0x20 | 0x180 } else { 0 };
            self.escribir(a, anuncio, v)?;
        } else {
            let mut v = 0x0001 | 0x0c00;
            if bits & velocidades::M10 != 0 {
                v |= 0x0020 | 0x0040;
            }
            if bits & velocidades::M100 != 0 {
                v |= 0x0080 | 0x0100;
            }
            self.escribir(a, anuncio, v)?;
            self.escribir(a, CTRL1000, if bits & velocidades::G1 != 0 { 0x0200 | 0x0100 } else { 0 })?;
        }
        self.escribir(a, bmcr, BMCR_ANENABLE | BMCR_ANRESTART)
    }

    pub fn enlace(&self, a: &Acceso) -> Result<Enlace, Fallo> {
        let mut e = Enlace::default();
        let arriba = if self.serdes_5709(a) {
            self.escribir(a, 0x1f, 0x8120)?;
            self.leer(a, 0x1b)?;
            let v = self.leer(a, 0x1b);
            self.escribir(a, 0x1f, 0xffe0)?;
            v? & BMSR_LSTATUS != 0
        } else {
            // El bit se queda abajo hasta leerlo: dos veces.
            self.leer(a, BMSR)?;
            let mut arriba = self.leer(a, BMSR)? & BMSR_LSTATUS != 0;
            if self.serdes && a.chip() == 0x5706 {
                self.escribir(a, 0x1c, 0x6800)?;
                self.leer(a, 0x1c)?;
                let sin_sincronia = self.leer(a, 0x1c)? & 0x2 != 0;
                arriba = a.leer(EMAC_STATUS) & EMAC_STATUS_LINK != 0 && !sin_sincronia;
            }
            arriba
        };
        if !arriba {
            return Ok(e);
        }
        let (mbit, completo) = match (self.serdes, a.chip()) {
            (false, _) => self.resuelto_cobre(a)?,
            (true, 0x5708) => {
                let v = self.leer(a, 0x14)?;
                let mbit = match v & 0x18 {
                    0x00 => 10,
                    0x08 => 100,
                    0x10 => 1000,
                    _ => 2500,
                };
                e.pausa_tx = v & 0x20 != 0;
                e.pausa_rx = v & 0x40 != 0;
                (mbit, v & 0x4 != 0)
            }
            (true, 0x5709) => {
                self.escribir(a, 0x1f, 0x8120)?;
                let v = self.leer(a, 0x1b);
                self.escribir(a, 0x1f, 0xffe0)?;
                let v = v?;
                let mbit = match v & 0x3f00 {
                    0x0000 => 10,
                    0x0100 => 100,
                    0x0300 => 2500,
                    _ => 1000,
                };
                match self.como {
                    Negociar::Fijo(m, c) => (m, c),
                    _ => (mbit, v & 0x8 != 0),
                }
            }
            _ => (1000, self.leer(a, BMCR)? & BMCR_FULLDPLX != 0),
        };
        e.estado = EstadoEnlace { arriba: mbit != 0, velocidad: mbit, duplex: if completo { 2 } else { 1 } };
        // Pausa según 802.3 anexo 28B; el 5708S ya la dio resuelta.
        if completo && !(self.serdes && a.chip() == 0x5708) {
            let local = self.leer(a, self.ieee(a, ADVERTISE))?;
            let otro = self.leer(a, self.ieee(a, LPA))?;
            let (sim, asim) = if self.serdes { (0x80, 0x100) } else { (0x400, 0x800) };
            if local & sim != 0 && otro & sim != 0 {
                (e.pausa_rx, e.pausa_tx) = (true, true);
            } else if local & asim != 0 && otro & asim != 0 {
                e.pausa_rx = local & sim != 0;
                e.pausa_tx = otro & sim != 0;
            }
        }
        Ok(e)
    }

    fn resuelto_cobre(&self, a: &Acceso) -> Result<(u32, bool), Fallo> {
        let bmcr = self.leer(a, BMCR)?;
        if bmcr & BMCR_ANENABLE == 0 {
            return Ok((if bmcr & BMCR_SPEED100 != 0 { 100 } else { 10 }, bmcr & BMCR_FULLDPLX != 0));
        }
        let giga = self.leer(a, CTRL1000)? & (self.leer(a, STAT1000)? >> 2);
        if giga & 0x200 != 0 {
            return Ok((1000, true));
        }
        if giga & 0x100 != 0 {
            return Ok((1000, false));
        }
        let comun = self.leer(a, ADVERTISE)? & self.leer(a, LPA)?;
        Ok(match comun {
            c if c & 0x100 != 0 => (100, true),
            c if c & 0x80 != 0 => (100, false),
            c if c & 0x40 != 0 => (10, true),
            c if c & 0x20 != 0 => (10, false),
            _ => (0, false),
        })
    }

    /// Pone el MAC como quedó el enlace.
    pub fn aplicar(&self, a: &Acceso, e: Enlace, rx_modo: &mut u32) {
        let v = e.estado;
        let medio = v.arriba && v.duplex == 1;
        a.escribir(EMAC_TX_LENGTHS, if medio && v.velocidad == 1000 { 0x26ff } else { 0x2620 });
        let mut modo = a.leer(EMAC_MODE)
            & !(EMAC_MODE_PORT | EMAC_MODE_HALF | EMAC_MODE_MAC_LOOP | EMAC_MODE_FORCE_LINK | EMAC_MODE_25G);
        modo |= match (v.arriba, v.velocidad) {
            (true, 10) if a.chip() != 0x5706 => EMAC_MODE_MII_10M,
            (true, 10 | 100) => EMAC_MODE_MII,
            (true, 2500) => EMAC_MODE_GMII | EMAC_MODE_25G,
            _ => EMAC_MODE_GMII,
        };
        if medio {
            modo |= EMAC_MODE_HALF;
        }
        a.escribir(EMAC_MODE, modo);
        *rx_modo = (*rx_modo & !RX_MODE_FLOW) | if e.pausa_rx { RX_MODE_FLOW } else { 0 };
        a.escribir(EMAC_RX_MODE, *rx_modo);
        let tx = a.leer(EMAC_TX_MODE) & !EMAC_TX_MODE_FLOW;
        a.escribir(EMAC_TX_MODE, tx | if e.pausa_tx { EMAC_TX_MODE_FLOW } else { 0 });
        a.escribir(EMAC_STATUS, EMAC_STATUS_LINK_CHANGE);
    }
}
