//! Lo que distingue a los igb: el modo del enlace (cobre, 1000BASE-KX, SGMII o
//! SerDes), dónde está el PHY, el ahorro EEE y la NVM por puerto.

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
use intel_gbe::{Msix, Rasgos, Trocear, Variante, estado_de_status};

/// En orden de antigüedad: las comparaciones `>=` cuentan con él.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Modelo {
    E82575,
    E82576,
    E82580,
    I350,
    I354,
    I210,
    I211,
}

impl Modelo {
    pub fn de(dato: u64) -> Result<Modelo, Fallo> {
        Ok(match dato {
            0 => Modelo::E82575,
            1 => Modelo::E82576,
            2 => Modelo::E82580,
            3 => Modelo::I350,
            4 => Modelo::I354,
            5 => Modelo::I210,
            6 => Modelo::I211,
            _ => return Err(Fallo::nuevo(Causa::Argumento, format!("regla con un modelo desconocido: {}", dato))),
        })
    }

    fn nombre(self) -> &'static str {
        match self {
            Modelo::E82575 => "Intel 82575 Gigabit",
            Modelo::E82576 => "Intel 82576 Gigabit",
            Modelo::E82580 => "Intel 82580/DH89xxCC Gigabit",
            Modelo::I350 => "Intel I350 Gigabit",
            Modelo::I354 => "Intel I354 (Atom C2000)",
            Modelo::I210 => "Intel I210 Gigabit",
            Modelo::I211 => "Intel I211 Gigabit",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Medio {
    Cobre,
    Kx,
    Sgmii,
    Serdes,
}

const CTRL_EXT_SDP3: u32 = 1 << 7;
const CTRL_EXT_I2C: u32 = 1 << 25;
const MDICNFG_EXTERNO: u32 = 1 << 31;
const PCS_EN: u32 = 1 << 3;
const PCS_ENLACE_ARRIBA: u32 = 1 << 0;
const PCS_FORZAR_ENLACE: u32 = 1 << 5;
const PCS_FORZAR_PAUSAS: u32 = 1 << 7;
const PCS_AN_PLAZO: u32 = 1 << 18;
const PCS_1000: u32 = 1 << 2;
const PCS_COMPLETO: u32 = 1 << 3;
const PCS_FORZAR: u32 = 1 << 4;
const PCS_AN: u32 = 1 << 16;
const PCS_REINICIAR_AN: u32 = 1 << 17;
const IPCNFG_EEE: u32 = (1 << 2) | (1 << 3);
const EEER_LPI: u32 = (1 << 16) | (1 << 17) | (1 << 18);

pub struct Chip {
    modelo: Modelo,
    medio: Medio,
    /// El modo de enlace que pone la placa, antes de mirar el módulo SFP.
    de_placa: Medio,
    funcion: u32,
    phy: Option<Phy>,
    rasgos: Rasgos,
}

impl Chip {
    pub fn nuevo(modelo: Modelo, regs: &Regs) -> Chip {
        let medio = match (regs.leer(r::CTRL_EXT) & r::CTRL_EXT_MODO_ENLACE) >> 22 {
            0 => Medio::Cobre,
            1 => Medio::Kx,
            2 => Medio::Sgmii,
            _ => Medio::Serdes,
        };
        let funcion = (regs.leer(r::STATUS) >> 2) & 3;
        let rasgos = Rasgos {
            nombre: modelo.nombre(),
            pcie: true,
            rx: Formato::Avanzado,
            tx_avanzado: true,
            colas: if modelo == Modelo::I211 { 2 } else { 4 },
            msix: match modelo {
                Modelo::E82575 => Msix::E82575,
                Modelo::E82576 => Msix::E82576,
                _ => Msix::Moderno,
            },
            mtu_maximo: 9216,
            rar: 16,
            mta: 128,
            velocidades: match medio {
                Medio::Cobre | Medio::Sgmii => velocidades::M10 | velocidades::M100 | velocidades::G1,
                Medio::Kx | Medio::Serdes => velocidades::G1,
            },
            tso: true,
            suma: true,
            vlan: true,
            despierta: true,
            tipg: None,
            mrqc: 2,
            reta_bit: if modelo == Modelo::E82575 { 6 } else { 0 },
            colas_c000: false,
            sin_aspm: 0,
            vaciar_anillos: false,
            trocear: Trocear::default(),
        };
        Chip { modelo, medio, de_placa: medio, funcion, phy: None, rasgos }
    }

    fn cerrojo(&self) -> Cerrojo {
        Cerrojo::SwFw(match self.funcion {
            0 => 0x02,
            1 => 0x04,
            2 => 0x20,
            _ => 0x40,
        })
    }

    /// El PCS del MAC, para SerDes, KX y SGMII.
    fn preparar_pcs(&self, regs: &Regs) {
        regs.cambiar(r::CTRL_EXT, CTRL_EXT_SDP3, CTRL_EXT_I2C);
        regs.cambiar(r::CTRL, 0, r::CTRL_SLU);
        if matches!(self.modelo, Modelo::E82575 | Modelo::E82576) {
            // SWDPIN0 y 1, y que CONNSW avise de señal en el SerDes.
            regs.cambiar(r::CTRL, 0, (1 << 18) | (1 << 19));
            regs.cambiar(r::CONNSW, 0, 1 << 2);
        }
        regs.cambiar(r::PCS_CFG0, 0, PCS_EN);
        let mut lctl = regs.leer(r::PCS_LCTL) & !(PCS_AN | PCS_ENLACE_ARRIBA | PCS_FORZAR | PCS_FORZAR_ENLACE);
        if self.medio == Medio::Sgmii {
            regs.cambiar(r::CTRL, r::CTRL_FRCSPD | r::CTRL_FRCDPLX, 0);
            lctl &= !PCS_AN_PLAZO;
            lctl |= PCS_AN | PCS_REINICIAR_AN;
        } else {
            // SerDes y KX van siempre a 1000 dúplex completo; KX sin autonegociar.
            regs.cambiar(r::CTRL, r::CTRL_VELOCIDAD, (2 << 8) | r::CTRL_FRCSPD | r::CTRL_FRCDPLX | r::CTRL_FD);
            lctl |= PCS_1000 | PCS_COMPLETO;
            if self.medio == Medio::Kx {
                lctl |= PCS_FORZAR | PCS_FORZAR_PAUSAS;
            } else {
                lctl = lctl & !PCS_FORZAR_PAUSAS | PCS_AN | PCS_REINICIAR_AN;
            }
        }
        regs.escribir(r::PCS_LCTL, lctl);
        regs.asentar();
    }

    /// Un byte de la EEPROM del módulo SFP, por el I²C del chip.
    fn byte_sfp(regs: &Regs, donde: u16) -> Result<u8, Fallo> {
        // Orden de lectura (bit 27), dirección en los bits 16 y siguientes;
        // listo en el 29 y error en el 31.
        regs.escribir(r::I2CCMD, (u32::from(donde) << 16) | (1 << 27));
        let v = regs.esperar("leer la EEPROM del módulo SFP", 20_000, r::I2CCMD, 1 << 29, 1 << 29)?;
        if v & (1 << 31) != 0 {
            return Err(Fallo::protocolo("el módulo SFP no contesta por I²C"));
        }
        Ok(v as u8)
    }

    /// Qué hay en la jaula SFP: decide entre SerDes (1000BASE-X) y SGMII
    /// (100BASE-FX o 1000BASE-T). Sin módulo queda lo que dice la placa.
    fn mirar_sfp(&mut self, regs: &Regs, diario: &mut Diario) {
        regs.cambiar(r::CTRL_EXT, CTRL_EXT_SDP3, CTRL_EXT_I2C);
        espera::pausa_ms(20);
        let leido = Self::byte_sfp(regs, 0).and_then(|tipo| Self::byte_sfp(regs, 6).map(|clases| (tipo, clases)));
        match leido {
            // Tipo 2 (SFF) o 3 (SFP). Clases: bit 0 SX, 1 LX, 3 T, 4 100LX, 5 FX.
            Ok((2 | 3, clases)) => {
                if clases & 0x03 != 0 {
                    self.medio = Medio::Serdes;
                } else if clases & 0x38 != 0 {
                    self.medio = Medio::Sgmii;
                }
                diario.anotar(format!("módulo SFP de clases {:#04x}: {:?}", clases, self.medio));
            }
            Ok((tipo, _)) => diario.anotar(format!("módulo de tipo {:#04x}, no es SFP", tipo)),
            Err(f) => diario.anotar(format!("sin módulo SFP legible: {}", f)),
        }
        self.rasgos.velocidades = match self.medio {
            Medio::Cobre | Medio::Sgmii => velocidades::M10 | velocidades::M100 | velocidades::G1,
            Medio::Kx | Medio::Serdes => velocidades::G1,
        };
    }

    /// La MAC de la iNVM del I211: registros desde 0x12120, cada uno con el
    /// tipo (bits 2:0), la palabra (15:9) y el dato (31:16).
    fn mac_invm(regs: &Regs) -> Result<[u8; 6], Fallo> {
        let mut palabras: [Option<u16>; 3] = [None; 3];
        let mut n = 0usize;
        while n < 64 {
            let v = regs.leer(0x12120 + 4 * n);
            match v & 7 {
                0 => break,
                // Palabra autocargada.
                1 => {
                    if let Some(p) = palabras.get_mut(((v >> 9) & 0x7f) as usize)
                        && p.is_none()
                    {
                        *p = Some((v >> 16) as u16);
                    }
                }
                // Un registro autocargado ocupa uno más; una firma, ocho.
                2 => n += 1,
                4 => n += 8,
                _ => {}
            }
            n += 1;
        }
        nvm::mac_de_palabras(|p| {
            palabras.get(usize::from(p)).copied().flatten().ok_or_else(|| Fallo::protocolo("la iNVM del I211 no trae la MAC"))
        })
    }

    fn preparar_phy(&mut self, regs: &Regs, como: Negociar, diario: &mut Diario) -> Result<(), Fallo> {
        let mut phy = Phy::nuevo(1, self.cerrojo());
        let configurada = if self.modelo >= Modelo::E82580 { ((regs.leer(r::MDICNFG) >> 21) & 0x1f) as u8 } else { 1 };
        if self.medio == Medio::Sgmii && !(self.modelo >= Modelo::E82580 && regs.leer(r::MDICNFG) & MDICNFG_EXTERNO != 0) {
            // El PHY de fuera cuelga del I²C del chip.
            phy.i2c = true;
            regs.cambiar(r::CTRL_EXT, 0, CTRL_EXT_I2C);
            espera::pausa_ms(20);
        }
        let id = if phy.i2c { phy.buscar(regs, &[1, 2, 3, 4, 5, 6, 7, 0]) } else { phy.buscar(regs, &[configurada, 1, 0]) }?;
        diario.anotar(format!("PHY {:#010x} en la dirección {}{}", id, phy.direccion, if phy.i2c { " por I²C" } else { "" }));
        phy.negociar(regs, como, self.rasgos.velocidades)?;
        self.phy = Some(phy);
        Ok(())
    }
}

impl Variante for Chip {
    fn rasgos(&self) -> &Rasgos {
        &self.rasgos
    }

    fn preparar(&mut self, _aparato: &Aparato, regs: &Regs, como: Negociar, diario: &mut Diario) -> Result<(), Fallo> {
        // Con jaula SFP (SerDes, o SGMII sin MDIO externo) manda el módulo.
        let externo = self.modelo >= Modelo::E82580 && regs.leer(r::MDICNFG) & MDICNFG_EXTERNO != 0;
        if self.de_placa == Medio::Serdes || (self.de_placa == Medio::Sgmii && !externo) {
            self.medio = self.de_placa;
            self.mirar_sfp(regs, diario);
        }
        match self.medio {
            Medio::Cobre => {
                regs.cambiar(r::CTRL, r::CTRL_FRCSPD | r::CTRL_FRCDPLX, r::CTRL_SLU);
                self.preparar_phy(regs, como, diario)?;
            }
            Medio::Sgmii => {
                self.preparar_pcs(regs);
                self.preparar_phy(regs, como, diario)?;
            }
            Medio::Kx | Medio::Serdes => {
                if !matches!(como, Negociar::Todo) {
                    diario.anotar("en SerDes y KX la velocidad es siempre 1000: no hay qué elegir");
                }
                self.preparar_pcs(regs);
            }
        }
        // Energy Efficient Ethernet: el MAC pide reposo si los dos lados lo anuncian.
        if self.modelo >= Modelo::I350 && self.medio == Medio::Cobre {
            regs.cambiar(r::IPCNFG, 0, IPCNFG_EEE);
            regs.cambiar(r::EEER, 0, EEER_LPI);
        }
        Ok(())
    }

    fn enlace(&mut self, regs: &Regs) -> EstadoEnlace {
        match self.medio {
            Medio::Cobre | Medio::Sgmii => {
                let mut e = estado_de_status(regs.leer(r::STATUS));
                // I354 de 2,5 G en el fondo de placa: SKU sin anular.
                if self.modelo == Modelo::I354 && e.arriba && regs.leer(r::STATUS) & (3 << 12) == (1 << 12) {
                    e.velocidad = 2500;
                }
                e
            }
            Medio::Kx | Medio::Serdes => {
                let s = regs.leer(r::PCS_LSTAT);
                if s == u32::MAX || s & 0x11 != 0x11 {
                    return EstadoEnlace::default();
                }
                let velocidad = if s & 0x4 != 0 { 1000 } else if s & 0x2 != 0 { 100 } else { 10 };
                EstadoEnlace { arriba: true, velocidad, duplex: if s & 0x8 != 0 { 2 } else { 1 } }
            }
        }
    }

    fn pausas(&mut self, regs: &Regs) -> (bool, bool) {
        self.phy.map_or((false, false), |p| p.pausas(regs))
    }

    /// El búfer de recepción lo dice `RXPBS` (82576 en adelante); las marcas
    /// dejan sitio a la trama y a la más larga posible (0x2600).
    fn umbrales(&mut self, regs: &Regs, marco: u32) -> (u32, u32, u16) {
        const TABLA: [u32; 11] = [36, 72, 144, 1, 2, 4, 8, 16, 35, 70, 140];
        let rxpbs = regs.leer(r::RXPBS);
        let kib = match self.modelo {
            Modelo::E82576 => rxpbs & 0x7f,
            Modelo::E82580 | Modelo::I350 | Modelo::I354 => TABLA.get((rxpbs & 0xf) as usize).copied().unwrap_or(0),
            Modelo::E82575 | Modelo::I210 | Modelo::I211 => 34,
        };
        let alto = (kib * 1024).saturating_sub(marco + 0x2600) & !15;
        (alto, alto.saturating_sub(16), 0xffff)
    }

    fn negociar(&mut self, regs: &Regs, como: Negociar) -> Result<(), Fallo> {
        match self.phy {
            Some(p) => p.negociar(regs, como, self.rasgos.velocidades),
            None => Err(Fallo::no_soportado("elegir la velocidad en SerDes o KX")),
        }
    }

    fn mac_nvm(&mut self, _aparato: &Aparato, regs: &Regs) -> Result<[u8; 6], Fallo> {
        if self.modelo == Modelo::I211 {
            return Self::mac_invm(regs);
        }
        // Desde el 82580 cada puerto tiene su bloque; antes, el segundo suma uno.
        let base = if self.modelo >= Modelo::E82580 && self.funcion != 0 { 0x40 + 0x40 * self.funcion as u16 } else { 0 };
        let mut mac = nvm::mac_de_palabras(|p| nvm::leer_eerd(regs, Eerd::Pcie, base + p))?;
        if self.modelo < Modelo::E82580 && self.funcion != 0 {
            mac[5] ^= 1;
        }
        Ok(mac)
    }

    fn describir(&self, regs: &Regs) -> String {
        let phy = self.phy.map(|p| p.describir(regs)).unwrap_or_default();
        format!(
            "medio {:?}; {}\nPCS_LSTAT {:#010x}, EEER {:#010x}, SW_FW_SYNC {:#010x}\n",
            self.medio,
            phy,
            regs.leer(r::PCS_LSTAT),
            regs.leer(r::EEER),
            regs.leer(r::SW_FW_SYNC)
        )
    }
}
