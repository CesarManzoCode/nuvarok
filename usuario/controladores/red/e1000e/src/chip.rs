//! Lo que distingue a los e1000e: quién reparte el PHY con el firmware, el PHY
//! de los PCH (que puede estar dormido en ULP o hablando por SMBus), el ahorro
//! K1 del enlace MAC-PHY y dónde está la NVM.

use alloc::format;
use alloc::string::String;

use biblioteca::Aparato;
use controlador::familias::red::{EstadoEnlace, Negociar, velocidades};
use controlador::modulo::Diario;
use controlador::pci::Registros;
use controlador::{Causa, Fallo, espera};
use intel_gbe::anillos::Formato;
use intel_gbe::nvm::{self, Eerd, Flash};
use intel_gbe::phy::Phy;
use intel_gbe::regs::{self as r, Regs};
use intel_gbe::semaforo::{self, Cerrojo};
use intel_gbe::{Msix, Rasgos, Variante, reiniciar_mac};

/// En orden de antigüedad: las comparaciones `>=` cuentan con él.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Modelo {
    E82571,
    E82572,
    E82573,
    E82574,
    E82583,
    E80003,
    Ich8,
    Ich9,
    Ich10,
    Pch,
    Pch2,
    Lpt,
    Spt,
}

impl Modelo {
    pub fn de(dato: u64) -> Result<Modelo, Fallo> {
        const TODOS: [Modelo; 13] = [
            Modelo::E82571,
            Modelo::E82572,
            Modelo::E82573,
            Modelo::E82574,
            Modelo::E82583,
            Modelo::E80003,
            Modelo::Ich8,
            Modelo::Ich9,
            Modelo::Ich10,
            Modelo::Pch,
            Modelo::Pch2,
            Modelo::Lpt,
            Modelo::Spt,
        ];
        usize::try_from(dato)
            .ok()
            .and_then(|n| TODOS.get(n).copied())
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("regla con un modelo desconocido: {}", dato)))
    }

    fn nombre(self) -> &'static str {
        match self {
            Modelo::E82571 => "Intel 82571 Gigabit",
            Modelo::E82572 => "Intel 82572 Gigabit",
            Modelo::E82573 => "Intel 82573 Gigabit",
            Modelo::E82574 => "Intel 82574L Gigabit",
            Modelo::E82583 => "Intel 82583V Gigabit",
            Modelo::E80003 => "Intel 80003ES2LAN Gigabit",
            Modelo::Ich8 => "Intel ICH8 Gigabit (82566/82562)",
            Modelo::Ich9 => "Intel ICH9 Gigabit (82566/82567/82562)",
            Modelo::Ich10 => "Intel ICH10 Gigabit (82567)",
            Modelo::Pch => "Intel 82577/82578 Gigabit (PCH)",
            Modelo::Pch2 => "Intel 82579 Gigabit (PCH2)",
            Modelo::Lpt => "Intel I217/I218 Gigabit",
            Modelo::Spt => "Intel I219 Gigabit",
        }
    }

    /// Integrado en el chipset.
    fn ich(self) -> bool {
        self >= Modelo::Ich8
    }
}

// FWSM y H2ME.
const FWSM_ULP_HECHO: u32 = 1 << 10;
const FWSM_FIRMWARE: u32 = 1 << 15;
const H2ME_ULP: u32 = 1 << 11;
const H2ME_IMPONER: u32 = 1 << 12;
/// `FEXTNVM3`: cuánto espera el chip tras alimentar el PHY (50 ms).
const PHY_CFG: u32 = 3 << 26;
const PHY_CFG_50MS: u32 = 2 << 26;
/// `FEXTNVM11`: apaga las lecturas múltiples que cuelgan el envío del I219.
const SIN_MULR: u32 = 1 << 13;

// Registros del PHY de los PCH: (página, registro).
const CV_SMB_CTRL: (u16, u8) = (769, 23);
const HV_PM_CTRL: (u16, u8) = (770, 17);
const ULP_CONFIG1: (u16, u8) = (779, 16);
const PAGINA: u8 = 31;
const HV_PM_K1: u16 = 1 << 14;
const ULP_EMPEZAR: u16 = 1 << 0;
/// IND, STICKY, INBAND_EXIT, WOL_HOST, RESET_TO_SMBUS, EN_ULP_LANPHYPC,
/// DIS_CLR_STICKY y DISABLE_SMB_PERST.
const ULP_TODO: u16 = 0x1d74;

pub struct Chip {
    modelo: Modelo,
    /// SerDes (8257x de placa o cuchilla): sin PHY de cobre.
    serdes: bool,
    funcion: u32,
    phy: Option<Phy>,
    rasgos: Rasgos,
}

impl Chip {
    pub fn nuevo(modelo: Modelo, regs: &Regs) -> Chip {
        let serdes = !modelo.ich() && regs.leer(r::CTRL_EXT) & r::CTRL_EXT_MODO_ENLACE != 0;
        let funcion = (regs.leer(r::STATUS) >> 2) & 3;
        let dos_colas = matches!(modelo, Modelo::E82571 | Modelo::E82572 | Modelo::E82574 | Modelo::E80003);
        let grande = matches!(
            modelo,
            Modelo::E82571 | Modelo::E82572 | Modelo::E82574 | Modelo::E80003 | Modelo::Ich9 | Modelo::Ich10
        );
        let rasgos = Rasgos {
            nombre: modelo.nombre(),
            pcie: true,
            rx: Formato::Extendido,
            tx_avanzado: false,
            colas: if dos_colas { 2 } else { 1 },
            msix: if modelo == Modelo::E82574 { Msix::E82574 } else { Msix::Ninguno },
            mtu_maximo: if grande { 9000 } else { 1500 },
            // En los PCH nuevos las demás entradas las guarda el firmware.
            rar: match modelo {
                Modelo::Pch2 | Modelo::Lpt | Modelo::Spt => 1,
                m if m.ich() => 7,
                _ => 15,
            },
            mta: if modelo.ich() { 32 } else { 128 },
            velocidades: if serdes { velocidades::G1 } else { velocidades::M10 | velocidades::M100 | velocidades::G1 },
            tso: true,
            suma: true,
            vlan: true,
            // Desde el 82577 quien despierta es el PHY, que no se programa.
            despierta: modelo < Modelo::Pch,
            tipg: Some(0x0070_2008),
            mrqc: 1,
            reta_bit: 7,
        };
        Chip { modelo, serdes, funcion, phy: None, rasgos }
    }

    fn cerrojo(&self) -> Cerrojo {
        match self.modelo {
            Modelo::E82571 | Modelo::E82572 | Modelo::E82573 => Cerrojo::Swsm,
            Modelo::E80003 => Cerrojo::SwFw(if self.funcion == 0 { 0x2 } else { 0x4 }),
            _ => Cerrojo::Extcnf,
        }
    }

    /// Un registro paginado del PHY de los PCH (páginas desde la 768, en la
    /// dirección 1). Deja la página 0.
    fn paginado(&self, regs: &Regs, (pagina, registro): (u16, u8), quitar: u16, poner: u16) -> Result<(), Fallo> {
        let phy = Phy::nuevo(1, self.cerrojo());
        let _c = semaforo::tomar(regs, phy.cerrojo)?;
        phy.transaccion(regs, PAGINA, Some(pagina << 5))?;
        let v = phy.transaccion(regs, registro, None);
        let hecho = v.and_then(|v| phy.transaccion(regs, registro, Some(v & !quitar | poner)));
        phy.transaccion(regs, PAGINA, Some(0))?;
        hecho.map(|_| ())
    }

    fn buscar_phy(&self, regs: &Regs) -> Result<(Phy, u32), Fallo> {
        let mut phy = Phy::nuevo(1, self.cerrojo());
        let direcciones: &[u8] = if self.modelo >= Modelo::Pch { &[2, 1] } else { &[1, 2] };
        let id = phy.buscar(regs, direcciones)?;
        Ok((phy, id))
    }

    /// Apaga y enciende la alimentación del PHY desde el MAC (`LANPHYPC`).
    fn reiniciar_alimentacion_phy(&self, regs: &Regs) {
        regs.cambiar(r::FEXTNVM3, PHY_CFG, PHY_CFG_50MS);
        regs.cambiar(r::CTRL, r::CTRL_LANPHYPC_VALOR, r::CTRL_LANPHYPC_MANDAR);
        regs.asentar();
        espera::pausa_us(1000);
        regs.cambiar(r::CTRL, r::CTRL_LANPHYPC_MANDAR, 0);
        regs.asentar();
        if self.modelo >= Modelo::Lpt {
            espera::hasta(100_000, || regs.leer(r::CTRL_EXT) & r::CTRL_EXT_LPCD != 0);
            espera::pausa_ms(30);
        } else {
            espera::pausa_ms(50);
        }
    }

    /// Saca al PHY de I217 en adelante de ULP (bajo consumo sin enlace) y de SMBus.
    fn salir_de_ulp(&self, regs: &Regs, diario: &mut Diario) {
        if regs.leer(r::FWSM) & FWSM_FIRMWARE != 0 {
            // Con Management Engine se le pide a él.
            regs.cambiar(r::H2ME, H2ME_ULP, H2ME_IMPONER);
            if !espera::hasta(2_500_000, || regs.leer(r::FWSM) & FWSM_ULP_HECHO == 0) {
                diario.avisar(format!("el firmware no sacó al PHY de ULP (FWSM {:#010x})", regs.leer(r::FWSM)));
            }
            regs.cambiar(r::H2ME, H2ME_IMPONER, 0);
        } else {
            self.reiniciar_alimentacion_phy(regs);
        }
        regs.cambiar(r::CTRL_EXT, r::CTRL_EXT_FORZAR_SMBUS, 0);
        let pasos = self
            .paginado(regs, CV_SMB_CTRL, 1, 0)
            .and_then(|_| self.paginado(regs, ULP_CONFIG1, ULP_TODO, 0))
            .and_then(|_| self.paginado(regs, ULP_CONFIG1, 0, ULP_EMPEZAR));
        if let Err(f) = pasos {
            diario.anotar(format!("salida de ULP: {}", f));
        }
    }

    fn preparar_phy(&mut self, regs: &Regs, como: Negociar, diario: &mut Diario) -> Result<(), Fallo> {
        if self.modelo >= Modelo::Pch && self.buscar_phy(regs).is_err() {
            diario.anotar("el PHY no contesta: se reinicia su alimentación");
            self.reiniciar_alimentacion_phy(regs);
        }
        if self.modelo >= Modelo::Lpt {
            self.salir_de_ulp(regs, diario);
        }
        let (phy, id) = self.buscar_phy(regs)?;
        diario.anotar(format!("PHY {:#010x} en la dirección {}", id, phy.direccion));
        phy.negociar(regs, como, self.rasgos.velocidades)?;
        if self.modelo >= Modelo::Lpt {
            // K1 ahorra en el enlace MAC-PHY pero pierde tramas: apagado.
            if let Err(f) = self.paginado(regs, HV_PM_CTRL, HV_PM_K1, 0) {
                diario.anotar(format!("apagar K1: {}", f));
            }
        }
        self.phy = Some(phy);
        Ok(())
    }
}

impl Variante for Chip {
    fn rasgos(&self) -> &Rasgos {
        &self.rasgos
    }

    fn reiniciar(&mut self, _aparato: &Aparato, regs: &Regs, diario: &mut Diario) -> Result<(), Fallo> {
        // Que el firmware no esté a media operación del MDIO.
        let cerrojo = if self.modelo.ich() { semaforo::tomar(regs, Cerrojo::Extcnf).ok() } else { None };
        let hecho = reiniciar_mac(regs, true, diario);
        drop(cerrojo);
        if self.modelo.ich() {
            espera::pausa_ms(20);
        }
        hecho
    }

    fn preparar(&mut self, _aparato: &Aparato, regs: &Regs, como: Negociar, diario: &mut Diario) -> Result<(), Fallo> {
        if self.modelo == Modelo::Spt {
            regs.cambiar(r::FEXTNVM11, 0, SIN_MULR);
        }
        if self.serdes {
            // El PCS del MAC negocia solo (TXCW: autonegociar, dúplex y pausas).
            regs.escribir(r::TXCW, (1 << 31) | (1 << 5) | (1 << 7) | (1 << 8));
            regs.cambiar(r::CTRL, 1 << 3, r::CTRL_SLU);
            return Ok(());
        }
        regs.cambiar(r::CTRL, r::CTRL_FRCSPD | r::CTRL_FRCDPLX, r::CTRL_SLU);
        self.preparar_phy(regs, como, diario)
    }

    fn cambio(&mut self, regs: &Regs, enlace: EstadoEnlace, _diario: &mut Diario) {
        let atender = enlace.arriba && self.phy.is_some_and(|p| p.atender_pausas(regs));
        regs.cambiar(r::CTRL, r::CTRL_RFCE, if atender { r::CTRL_RFCE } else { 0 });
    }

    fn negociar(&mut self, regs: &Regs, como: Negociar) -> Result<(), Fallo> {
        match self.phy {
            Some(p) => p.negociar(regs, como, self.rasgos.velocidades),
            None => Err(Fallo::no_soportado("elegir la velocidad en un enlace SerDes")),
        }
    }

    fn mac_nvm(&mut self, aparato: &Aparato, regs: &Regs) -> Result<[u8; 6], Fallo> {
        if self.modelo == Modelo::Spt {
            return Flash::Spt(regs).mac();
        }
        if self.modelo.ich() {
            let flash = Registros::bar(aparato, 1, 0x100)?;
            return Flash::Bar1(&flash).mac();
        }
        let mut mac = nvm::mac_de_palabras(|p| nvm::leer_eerd(regs, Eerd::Pcie, p))?;
        if self.funcion != 0 {
            mac[5] ^= 1;
        }
        Ok(mac)
    }

    fn describir(&self, regs: &Regs) -> String {
        let fw = regs.leer(r::FWSM);
        let enlace = match self.phy {
            Some(p) => p.describir(regs),
            None => format!("SerDes; TXCW {:#010x}", regs.leer(r::TXCW)),
        };
        format!("{}\nFWSM {:#010x}, EXTCNF_CTRL {:#010x}\n", enlace, fw, regs.leer(r::EXTCNF_CTRL))
    }
}
