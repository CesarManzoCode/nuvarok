//! Lo que distingue a los e1000e: quién reparte el PHY con el firmware, el PHY
//! de los PCH (que puede estar dormido en ULP o hablando por SMBus), el ahorro
//! K1 del enlace MAC-PHY y dónde está la NVM.

use alloc::format;
use alloc::string::String;

use biblioteca::Aparato;
use controlador::familias::red::{Despertar, EstadoEnlace, Negociar, velocidades};
use controlador::modulo::Diario;
use controlador::pci::Registros;
use controlador::{Causa, Fallo, espera};
use intel_gbe::anillos::Formato;
use intel_gbe::nvm::{self, Eerd, Flash};
use intel_gbe::phy::Phy;
use intel_gbe::regs::{self as r, Regs};
use intel_gbe::semaforo::{self, Cerrojo};
use intel_gbe::{Msix, Rasgos, Trocear, Variante, reiniciar_mac};

use crate::{pch, viejos};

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
/// `FEXTNVM7` (en 0xE4): no reiniciar SMBus con PERST.
const FEXTNVM7: usize = 0x00e4;
const SIN_PERST_SMBUS: u32 = 1 << 5;

// Registros del PHY de los PCH: (página, registro).
const CV_SMB_CTRL: (u16, u8) = (769, 23);
const ULP_CONFIG1: (u16, u8) = (779, 16);
const ULP_EMPEZAR: u16 = 1 << 0;
/// IND, STICKY, INBAND_EXIT, WOL_HOST, RESET_TO_SMBUS, EN_ULP_LANPHYPC,
/// DIS_CLR_STICKY y DISABLE_SMB_PERST.
const ULP_TODO: u16 = 0x1d74;

pub struct Chip {
    modelo: Modelo,
    /// Los I217 e I218 LM2/V2 no tienen ULP.
    sin_ulp: bool,
    /// Identificador del PHY sin la revisión.
    tipo_phy: u32,
    /// Está puesta la errata de tramas grandes.
    grandes: bool,
    /// SerDes (8257x de placa o cuchilla): sin PHY de cobre.
    serdes: bool,
    funcion: u32,
    phy: Option<Phy>,
    rasgos: Rasgos,
}

impl Chip {
    pub fn nuevo(modelo: Modelo, id: u16, regs: &Regs) -> Chip {
        let serdes = !modelo.ich() && regs.leer(r::CTRL_EXT) & r::CTRL_EXT_MODO_ENLACE != 0;
        let funcion = (regs.leer(r::STATUS) >> 2) & 3;
        let dos_colas = matches!(modelo, Modelo::E82571 | Modelo::E82572 | Modelo::E82574 | Modelo::E80003);
        // 82573 e ICH8 no admiten tramas grandes; el PCH llega a 4096 en el
        // cable y del 82579 en adelante a 9022.
        let mtu_maximo = match modelo {
            Modelo::E82573 | Modelo::Ich8 => 1500,
            Modelo::Pch => 4074,
            _ => 9000,
        };
        let rasgos = Rasgos {
            nombre: modelo.nombre(),
            pcie: true,
            rx: Formato::Extendido,
            tx_avanzado: false,
            colas: if dos_colas { 2 } else { 1 },
            msix: if modelo == Modelo::E82574 { Msix::E82574 } else { Msix::Ninguno },
            mtu_maximo,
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
            despierta: true,
            tipg: Some(0x0070_2008),
            mrqc: 1,
            reta_bit: 7,
            colas_c000: false,
            // Erratas de ASPM: L1 en 82571/2; L0s y L1 en 82573/4 y 82583.
            sin_aspm: match modelo {
                Modelo::E82571 | Modelo::E82572 => 2,
                Modelo::E82573 | Modelo::E82574 | Modelo::E82583 => 3,
                _ => 0,
            },
            vaciar_anillos: modelo == Modelo::Spt,
            trocear: Trocear::default(),
        };
        let sin_ulp = matches!(id, 0x153a | 0x153b | 0x15a0 | 0x15a1);
        Chip { modelo, sin_ulp, tipo_phy: 0, grandes: false, serdes, funcion, phy: None, rasgos }
    }

    fn cerrojo(&self) -> Cerrojo {
        match self.modelo {
            Modelo::E82571 | Modelo::E82572 | Modelo::E82573 => Cerrojo::Swsm,
            Modelo::E80003 => Cerrojo::SwFw(if self.funcion == 0 { 0x2 } else { 0x4 }),
            _ => Cerrojo::Extcnf,
        }
    }

    fn paginado(&self, regs: &Regs, donde: (u16, u8), quitar: u16, poner: u16) -> Result<(), Fallo> {
        pch::paginado(regs, self.cerrojo(), donde, quitar, poner).map(drop)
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

    /// Saca al PHY de I218 en adelante de ULP (bajo consumo sin enlace).
    fn salir_de_ulp(&self, regs: &Regs, diario: &mut Diario) {
        if regs.leer(r::FWSM) & FWSM_FIRMWARE != 0 {
            // Con Management Engine se le pide a él.
            regs.cambiar(r::H2ME, H2ME_ULP, H2ME_IMPONER);
            if !espera::hasta(2_500_000, || regs.leer(r::FWSM) & FWSM_ULP_HECHO == 0) {
                diario.avisar(format!("el firmware no sacó al PHY de ULP (FWSM {:#010x})", regs.leer(r::FWSM)));
            }
            regs.cambiar(r::H2ME, H2ME_IMPONER, 0);
            return;
        }
        self.reiniciar_alimentacion_phy(regs);
        // El PHY pudo quedar hablando por SMBus: se le lee así si por PCIe no.
        if self.paginado(regs, CV_SMB_CTRL, 0, 0).is_err() {
            regs.cambiar(r::CTRL_EXT, 0, r::CTRL_EXT_FORZAR_SMBUS);
            espera::pausa_ms(50);
        }
        let primero = self.paginado(regs, CV_SMB_CTRL, 1, 0);
        regs.cambiar(r::CTRL_EXT, r::CTRL_EXT_FORZAR_SMBUS, 0);
        let pasos = primero
            // K1 lo apagó el hardware al entrar en ULP.
            .and_then(|_| self.paginado(regs, pch::HV_PM_CTRL, 0, 1 << 14))
            .and_then(|_| self.paginado(regs, ULP_CONFIG1, ULP_TODO, 0))
            .and_then(|_| self.paginado(regs, ULP_CONFIG1, 0, ULP_EMPEZAR));
        regs.cambiar(FEXTNVM7, SIN_PERST_SMBUS, 0);
        if let Err(f) = pasos {
            diario.anotar(format!("salida de ULP: {}", f));
        }
        self.reiniciar_phy(regs);
    }

    /// Reinicio del PHY desde el MAC, salvo que el firmware lo prohíba
    /// (`FWSM.RSPCIPHY`, bit 6, a cero).
    fn reiniciar_phy(&self, regs: &Regs) {
        if self.modelo >= Modelo::Ich8 && regs.leer(r::FWSM) & (1 << 6) == 0 {
            return;
        }
        let _c = semaforo::tomar(regs, self.cerrojo()).ok();
        regs.cambiar(r::CTRL, 0, 1 << 31);
        regs.asentar();
        espera::pausa_us(150);
        regs.cambiar(r::CTRL, 1 << 31, 0);
        regs.asentar();
        espera::pausa_ms(20);
    }

    fn preparar_phy(&mut self, regs: &Regs, como: Negociar, diario: &mut Diario) -> Result<(), Fallo> {
        if self.modelo >= Modelo::Pch && self.buscar_phy(regs).is_err() {
            diario.anotar("el PHY no contesta: se reinicia su alimentación");
            self.reiniciar_alimentacion_phy(regs);
            self.reiniciar_phy(regs);
        }
        if self.modelo >= Modelo::Lpt && !self.sin_ulp {
            self.salir_de_ulp(regs, diario);
        }
        let (phy, id) = self.buscar_phy(regs)?;
        diario.anotar(format!("PHY {:#010x} en la dirección {}", id, phy.direccion));
        self.tipo_phy = id & !0xf;
        let ajuste = match self.tipo_phy {
            // GG82563 e IFE.
            0x0141_0ca0 => viejos::preparar_gg82563(regs, phy),
            0x02a8_0330 | 0x02a8_0320 | 0x02a8_0310 => viejos::preparar_ife(regs, phy),
            _ => Ok(()),
        };
        if let Err(f) = ajuste {
            diario.anotar(format!("ajustes del PHY: {}", f));
        }
        phy.negociar(regs, como, self.rasgos.velocidades)?;
        if self.modelo >= Modelo::Pch
            && let Err(f) = pch::apagar_k1(regs, self.cerrojo(), self.modelo == Modelo::Pch)
        {
            diario.anotar(format!("apagar K1: {}", f));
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
        viejos::erratas_del_mac(regs, self.modelo);
        // Un reinicio del chip deshace la errata de tramas grandes.
        self.grandes = false;
        if self.modelo == Modelo::E82574 {
            // Errata de MSI-X del 82574: sin avisos por los ACK (RFCTL bit 12).
            regs.cambiar(r::RFCTL, 0, 1 << 12);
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

    fn cambio(&mut self, regs: &Regs, enlace: EstadoEnlace, diario: &mut Diario) {
        let Some(phy) = self.phy else { return };
        if !enlace.arriba {
            return;
        }
        let hecho = match self.modelo {
            Modelo::E80003 => viejos::enlace_80003(regs, phy, enlace.velocidad, enlace.duplex == 2),
            // IGP3 sobre ICH8.
            Modelo::Ich8 if self.tipo_phy == 0x02a8_0390 => viejos::perdida_de_sincronismo(regs, self.cerrojo()),
            // EEE en 82579 (PHY 0x0154009x) e I217 en adelante (0x015400ax).
            Modelo::Pch2 | Modelo::Lpt | Modelo::Spt => match self.tipo_phy {
                0x0154_0090 => pch::eee(regs, phy, self.cerrojo(), false),
                0x0154_00a0 => pch::eee(regs, phy, self.cerrojo(), true),
                _ => Ok(()),
            },
            _ => Ok(()),
        };
        if let Err(f) = hecho {
            diario.anotar(format!("ajustes al subir el enlace: {}", f));
        }
    }

    fn pausas(&mut self, regs: &Regs) -> (bool, bool) {
        self.phy.map_or((false, false), |p| p.pausas(regs))
    }

    /// En los PCH las marcas son fijas (salvo con tramas grandes, que salen de
    /// `PBA`) y además hay que dar el refresco al MAC y la pausa al PHY.
    fn umbrales(&mut self, regs: &Regs, marco: u32) -> (u32, u32, u16) {
        let grande = marco > 1522;
        let (alto, bajo, pausa) = match self.modelo {
            Modelo::Pch if grande => (0x3500, 0x1500, 0x0680),
            Modelo::Pch => (0x5000, 0x3000, 0x0680),
            Modelo::Pch2 | Modelo::Lpt | Modelo::Spt if !grande => (0x5c20, 0x5048, 0xffff),
            _ => {
                let bufer = (regs.leer(r::PBA) & 0xffff) * 1024;
                let alto = (bufer / 10 * 9).min(bufer.saturating_sub(marco)) & !7;
                let pausa = if self.modelo >= Modelo::Pch2 || self.modelo == Modelo::E80003 { 0xffff } else { 0x0680 };
                (alto, alto.saturating_sub(8), pausa)
            }
        };
        if self.modelo >= Modelo::Pch {
            // FCRTV_PCH y el registro 27 de la página 769 del PHY.
            regs.escribir(0x5f40, if self.modelo == Modelo::Pch { 0x1000 } else { 0xffff });
            let _ = self.paginado(regs, (769, 27), u16::MAX, pausa);
        }
        (alto, bajo, pausa)
    }

    fn marco(&mut self, regs: &Regs, mtu: u16) -> Result<(), Fallo> {
        let grande = mtu > 1500;
        // Puesta, se vuelve a aplicar: la dirección propia pudo cambiar.
        if self.modelo >= Modelo::Pch2 && (grande || self.grandes) {
            pch::tramas_grandes(regs, self.cerrojo(), grande)?;
            self.grandes = grande;
        }
        if grande
            && self.modelo == Modelo::Pch
            && self.tipo_phy == 0x0154_0050
            && let Some(phy) = self.phy
        {
            pch::tramas_grandes_82577(regs, self.cerrojo(), phy)?;
        }
        Ok(())
    }

    fn dormir(&mut self, regs: &Regs, despertar: Despertar) -> Result<(), Fallo> {
        if self.modelo < Modelo::Pch || !(despertar.magico || despertar.enlace) {
            return Ok(());
        }
        let wufc = regs.leer(r::WUFC);
        pch::armar_despertar(regs, self.cerrojo(), self.rasgos.rar, self.rasgos.mta, wufc)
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
