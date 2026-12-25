//! Lo que los 8254x hacen distinto: cobre con PHY por MDIC o fibra/SerDes con
//! el PCS del propio MAC, y la EEPROM serie.

use alloc::format;
use alloc::string::String;

use biblioteca::Aparato;
use controlador::familias::red::{Despertar, EstadoEnlace, Negociar, velocidades};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo, espera};
use intel_gbe::anillos::Formato;
use intel_gbe::nvm::{self, Eerd};
use intel_gbe::phy::Phy;
use intel_gbe::regs::{self as r, Regs};
use intel_gbe::semaforo::Cerrojo;
use intel_gbe::{Msix, Rasgos, Variante};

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

pub struct Chip {
    modelo: Modelo,
    /// Fibra o SerDes: el enlace lo lleva el MAC.
    fibra: bool,
    phy: Option<Phy>,
    rasgos: Rasgos,
}

impl Chip {
    pub fn nuevo(modelo: Modelo, regs: &Regs) -> Chip {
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
        };
        Chip { modelo, fibra, phy: None, rasgos }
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
            // Su MDIO se maneja a mano por patillas: se usa lo que el PHY negocia solo.
            Modelo::E82543 => {
                diario.anotar("82543: el PHY queda con su autonegociación de fábrica");
                Ok(())
            }
            Modelo::Ce4100 => Err(Fallo::no_soportado("el PHY del CE4100 (su MDIO está en otro bloque de registros)")),
            _ => {
                let mut phy = Phy::nuevo(1, Cerrojo::Ninguno);
                let id = phy.buscar(regs, &[1, 2, 3, 0])?;
                diario.anotar(format!("PHY {:#010x} en la dirección {}", id, phy.direccion));
                phy.negociar(regs, como, self.rasgos.velocidades)?;
                self.phy = Some(phy);
                Ok(())
            }
        }
    }

    fn cambio(&mut self, regs: &Regs, enlace: EstadoEnlace, _diario: &mut Diario) {
        let atender = enlace.arriba && self.phy.is_some_and(|p| p.atender_pausas(regs));
        regs.cambiar(r::CTRL, r::CTRL_RFCE, if atender { r::CTRL_RFCE } else { 0 });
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

    fn dormir(&mut self, _regs: &Regs, _despertar: Despertar) {}

    fn describir(&self, regs: &Regs) -> String {
        match self.phy {
            Some(p) => format!("cobre; {}\n", p.describir(regs)),
            None if self.fibra => format!("fibra o SerDes; TXCW {:#010x}\n", regs.leer(r::TXCW)),
            None => String::from("cobre, sin acceso al PHY\n"),
        }
    }
}
