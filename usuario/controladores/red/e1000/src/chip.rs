//! Lo que los 8254x hacen distinto: cobre con PHY por MDIC o fibra/SerDes con
//! el PCS del propio MAC, y la EEPROM serie.

use alloc::format;
use alloc::string::String;

use biblioteca::Aparato;
use controlador::familias::red::{EstadoEnlace, Negociar, velocidades};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo, espera};
use intel_gbe::anillos::Formato;
use intel_gbe::nvm::{self, Eerd};
use intel_gbe::phy::Phy;
use intel_gbe::regs::{self as r, Regs};
use intel_gbe::semaforo::Cerrojo;
use intel_gbe::{Msix, Rasgos, Trocear, Variante};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modelo {
    E82542,
    E82543,
    E82544,
    E82540,
    E82545,
    E82546,
    E82541,
    E82547,
    Ce4100,
}

impl Modelo {
    pub fn de(dato: u64) -> Result<Modelo, Fallo> {
        Ok(match dato {
            0 => Modelo::E82542,
            1 => Modelo::E82543,
            2 => Modelo::E82544,
            3 => Modelo::E82540,
            4 => Modelo::E82545,
            5 => Modelo::E82546,
            6 => Modelo::E82541,
            7 => Modelo::E82547,
            8 => Modelo::Ce4100,
            _ => return Err(Fallo::nuevo(Causa::Argumento, format!("regla con un modelo desconocido: {}", dato))),
        })
    }

    fn nombre(self) -> &'static str {
        match self {
            Modelo::E82542 => "Intel 82542 Gigabit",
            Modelo::E82543 => "Intel 82543GC Gigabit",
            Modelo::E82544 => "Intel 82544 Gigabit",
            Modelo::E82540 => "Intel 82540 (PRO/1000 MT)",
            Modelo::E82545 => "Intel 82545 Gigabit",
            Modelo::E82546 => "Intel 82546 Gigabit de dos puertos",
            Modelo::E82541 => "Intel 82541 Gigabit",
            Modelo::E82547 => "Intel 82547 Gigabit",
            Modelo::Ce4100 => "Intel CE4100 Gigabit",
        }
    }
}

const CTRL_LRST: u32 = 1 << 3;
const TXCW_AN: u32 = 1 << 31;
/// Dúplex completo y las dos pausas.
const TXCW_ANUNCIO: u32 = (1 << 5) | (1 << 7) | (1 << 8);

/// Los 82541/82547 llevan un PHY IGP que pide un guion de arranque; los de
/// la primera revisión, otro distinto.
fn primera_revision(id: u16) -> bool {
    matches!(id, 0x1013 | 0x1018 | 0x1014 | 0x1019 | 0x101a)
}

pub struct Chip {
    modelo: Modelo,
    /// Identificador PCI: separa las revisiones de 82541/82547.
    id: u16,
    /// Fibra o SerDes: el enlace lo lleva el MAC.
    fibra: bool,
    phy: Option<Phy>,
    rasgos: Rasgos,
}

impl Chip {
    pub fn nuevo(modelo: Modelo, id: u16, regs: &Regs) -> Chip {
        // STATUS bit 13: el chip está en un bus PCI-X.
        let pcix = regs.leer(r::STATUS) & (1 << 13) != 0;
        let fibra = modelo == Modelo::E82542 || regs.leer(r::STATUS) & r::STATUS_TBIMODE != 0;
        let antiguo = matches!(modelo, Modelo::E82542 | Modelo::E82543);
        let rasgos = Rasgos {
            nombre: modelo.nombre(),
            pcie: false,
            rx: Formato::Clasico,
            tx_avanzado: false,
            colas: 1,
            msix: Msix::Ninguno,
            mtu_maximo: if modelo == Modelo::E82542 { 1500 } else { 9000 },
            rar: 16,
            mta: 128,
            velocidades: if fibra { velocidades::G1 } else { velocidades::M10 | velocidades::M100 | velocidades::G1 },
            tso: !antiguo,
            suma: modelo != Modelo::E82542,
            vlan: true,
            despierta: !antiguo,
            tipg: Some(if modelo == Modelo::E82542 {
                0x00a0_080a
            } else if fibra {
                0x0060_2009
            } else {
                0x0060_2008
            }),
            mrqc: 0,
            reta_bit: 0,
            colas_c000: false,
            sin_aspm: 0,
            vaciar_anillos: false,
            trocear: Trocear { centinela: !antiguo, primero_corto: pcix, fin_de_palabra: pcix && modelo == Modelo::E82544 },
        };
        Chip { modelo, id, fibra, phy: None, rasgos }
    }

    /// El PHY IGP01 tiene páginas: la dirección entera va en el registro 31.
    fn igp(phy: &Phy, regs: &Regs, donde: u16, escribir: Option<u16>) -> Result<u16, Fallo> {
        if donde > 0xf {
            phy.escribir(regs, 31, donde)?;
        }
        let registro = (donde & 0x1f) as u8;
        match escribir {
            Some(v) => phy.escribir(regs, registro, v).map(|_| v),
            None => phy.leer(regs, registro),
        }
    }

    /// Guion de arranque del PHY IGP de los 82541/82547.
    fn guion_igp(&self, phy: &Phy, regs: &Regs) -> Result<(), Fallo> {
        let poner = |donde, v| Self::igp(phy, regs, donde, Some(v)).map(drop);
        espera::pausa_ms(20);
        let guardado = Self::igp(phy, regs, 0x2f5b, None)?;
        poner(0x2f5b, 0x0003)?;
        espera::pausa_ms(20);
        poner(0x0000, 0x0140)?;
        espera::pausa_ms(5);
        if primera_revision(self.id) {
            for (donde, v) in [
                (0x1f95, 0x0001),
                (0x1f71, 0xbd21),
                (0x1f79, 0x0018),
                (0x1f30, 0x1600),
                (0x1f31, 0x0014),
                (0x1f32, 0x161c),
                (0x1f94, 0x0003),
                (0x1f96, 0x003f),
                (0x2010, 0x0008),
            ] {
                poner(donde, v)?;
            }
        } else {
            poner(0x1f73, 0x0099)?;
        }
        poner(0x0000, 0x3300)?;
        espera::pausa_ms(20);
        poner(0x2f5b, guardado)?;
        // 82547 de primera revisión sin ajuste de fábrica: se corrige el
        // fusible analógico.
        if self.modelo == Modelo::E82547 && primera_revision(self.id) && Self::igp(phy, regs, 0x20d1, None)? & 0x0100 == 0 {
            let fusible = Self::igp(phy, regs, 0x20d0, None)?;
            let mut fino = fusible & 0x0f80;
            let mut grueso = fusible & 0x0070;
            if grueso > 0x0040 {
                grueso = grueso.wrapping_sub(0x0010);
                fino = fino.wrapping_sub(0x0080);
            } else if grueso == 0x0040 {
                fino = fino.wrapping_sub(0x0500);
            }
            poner(0x20dc, (fusible & 0xf000) | (fino & 0x0f80) | (grueso & 0x0070))?;
            poner(0x20de, 0x0002)?;
        }
        Ok(())
    }

    fn preparar_fibra(&self, regs: &Regs, como: Negociar) -> Result<(), Fallo> {
        let txcw = match como {
            Negociar::Todo => TXCW_AN | TXCW_ANUNCIO,
            Negociar::Solo(v) if v & velocidades::G1 != 0 => TXCW_AN | TXCW_ANUNCIO,
            Negociar::Fijo(1000, true) => TXCW_ANUNCIO,
            _ => return Err(Fallo::no_soportado("en fibra, otra cosa que 1000 Mbit/s con dúplex completo")),
        };
        regs.escribir(r::TXCW, txcw);
        regs.cambiar(r::CTRL, CTRL_LRST | r::CTRL_ILOS, r::CTRL_SLU | r::CTRL_FD);
        regs.asentar();
        Ok(())
    }
}

impl Variante for Chip {
    fn rasgos(&self) -> &Rasgos {
        &self.rasgos
    }

    fn preparar(&mut self, _aparato: &Aparato, regs: &Regs, como: Negociar, diario: &mut Diario) -> Result<(), Fallo> {
        if self.fibra {
            return self.preparar_fibra(regs, como);
        }
        // El MAC toma velocidad y dúplex de lo que le dice el PHY.
        regs.cambiar(r::CTRL, r::CTRL_FRCSPD | r::CTRL_FRCDPLX | r::CTRL_ILOS | CTRL_LRST, r::CTRL_SLU | r::CTRL_ASDE);
        match self.modelo {
            Modelo::Ce4100 => Err(Fallo::no_soportado("el PHY del CE4100 (su MDIO está en otro bloque de registros)")),
            _ => {
                let mut phy = Phy::nuevo(1, Cerrojo::Ninguno);
                if self.modelo == Modelo::E82543 {
                    // Su PHY se reinicia por SDP4 y se le habla por patillas.
                    phy.patillas = true;
                    regs.cambiar(r::CTRL_EXT, 1 << 4, 1 << 8);
                    regs.asentar();
                    espera::pausa_ms(10);
                    regs.cambiar(r::CTRL_EXT, 0, 1 << 4);
                    regs.asentar();
                    espera::pausa_ms(20);
                }
                phy.solo_completo = self.modelo == Modelo::E82547;
                let id = phy.buscar(regs, &[1, 2, 3, 0])?;
                diario.anotar(format!("PHY {:#010x} en la dirección {}", id, phy.direccion));
                if matches!(self.modelo, Modelo::E82541 | Modelo::E82547) {
                    self.guion_igp(&phy, regs)?;
                }
                phy.negociar(regs, como, self.rasgos.velocidades)?;
                self.phy = Some(phy);
                Ok(())
            }
        }
    }

    fn cambio(&mut self, regs: &Regs, enlace: EstadoEnlace, diario: &mut Diario) {
        // El 82543 no toma velocidad y dúplex del PHY: se le fuerzan.
        if self.modelo != Modelo::E82543 || !enlace.arriba {
            return;
        }
        let Some(phy) = self.phy else { return };
        // M88: registro 17, bits 15:14 la velocidad y 13 el dúplex.
        match phy.leer(regs, 17) {
            Ok(s) => {
                let velocidad = u32::from(s >> 14).min(2);
                let duplex = if s & 0x2000 != 0 { r::CTRL_FD } else { 0 };
                regs.cambiar(r::CTRL, r::CTRL_ASDE | r::CTRL_VELOCIDAD | r::CTRL_FD, (velocidad << 8) | duplex | r::CTRL_FRCSPD | r::CTRL_FRCDPLX);
            }
            Err(f) => diario.anotar(format!("leer del PHY la velocidad acordada: {}", f)),
        }
    }

    fn pausas(&mut self, regs: &Regs) -> (bool, bool) {
        self.phy.map_or((false, false), |p| p.pausas(regs))
    }

    fn negociar(&mut self, regs: &Regs, como: Negociar) -> Result<(), Fallo> {
        if self.fibra {
            return self.preparar_fibra(regs, como);
        }
        match self.phy {
            Some(p) => p.negociar(regs, como, self.rasgos.velocidades),
            None => Err(Fallo::no_soportado("elegir la velocidad sin acceso al PHY")),
        }
    }

    fn mac_nvm(&mut self, _aparato: &Aparato, regs: &Regs) -> Result<[u8; 6], Fallo> {
        let modelo = self.modelo;
        let mut mac = match modelo {
            Modelo::E82540 | Modelo::E82545 | Modelo::E82546 => nvm::mac_de_palabras(|p| nvm::leer_eerd(regs, Eerd::Pci, p))?,
            Modelo::Ce4100 => return Err(Fallo::no_soportado("la flash SPI del CE4100")),
            _ => {
                let permiso = matches!(modelo, Modelo::E82541 | Modelo::E82547);
                espera::pausa_ms(1);
                nvm::mac_de_palabras(|p| nvm::leer_bits(regs, permiso, p))?
            }
        };
        // El segundo puerto de un chip doble lleva la MAC siguiente.
        if modelo == Modelo::E82546 && regs.leer(r::STATUS) & (3 << 2) != 0 {
            mac[5] ^= 1;
        }
        Ok(mac)
    }

    fn describir(&self, regs: &Regs) -> String {
        match self.phy {
            Some(p) => format!("cobre; {}\n", p.describir(regs)),
            None if self.fibra => format!("fibra o SerDes; TXCW {:#010x}\n", regs.leer(r::TXCW)),
            None => String::from("cobre, sin acceso al PHY\n"),
        }
    }
}
