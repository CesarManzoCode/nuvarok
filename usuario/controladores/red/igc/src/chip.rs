//! Lo que distingue a los I225/I226: reinicio del aparato entero, PHY interno
//! de 2,5 Gbit/s y EEE.

use alloc::format;
use alloc::string::String;

use biblioteca::Aparato;
use controlador::familias::red::{EstadoEnlace, Negociar, velocidades};
use controlador::modulo::Diario;
use controlador::{Fallo, espera};
use intel_gbe::anillos::Formato;
use intel_gbe::nvm;
use intel_gbe::phy::Phy;
use intel_gbe::regs::{self as r, Regs};
use intel_gbe::semaforo::Cerrojo;
use intel_gbe::{Msix, Rasgos, Trocear, Variante, estado_de_status};

const CTRL_REINICIAR_APARATO: u32 = 1 << 29;
const IPCNFG_EEE: u32 = (1 << 2) | (1 << 3) | (1 << 4);
const EEER_LPI: u32 = (1 << 16) | (1 << 17) | (1 << 18);

pub struct Chip {
    phy: Option<Phy>,
    rasgos: Rasgos,
}

impl Chip {
    pub fn nuevo() -> Chip {
        let rasgos = Rasgos {
            nombre: "Intel I225/I226 2,5 Gigabit",
            pcie: true,
            rx: Formato::Avanzado,
            tx_avanzado: true,
            colas: 4,
            msix: Msix::Moderno,
            mtu_maximo: 9216,
            rar: 16,
            mta: 128,
            velocidades: velocidades::M10 | velocidades::M100 | velocidades::G1 | velocidades::G2_5,
            tso: true,
            suma: true,
            vlan: true,
            despierta: true,
            tipg: None,
            mrqc: 2,
            reta_bit: 0,
            colas_c000: true,
            sin_aspm: 0,
            vaciar_anillos: false,
            trocear: Trocear::default(),
        };
        Chip { phy: None, rasgos }
    }
}

impl Variante for Chip {
    fn rasgos(&self) -> &Rasgos {
        &self.rasgos
    }

    fn reiniciar(&mut self, _aparato: &Aparato, regs: &Regs, diario: &mut Diario) -> Result<(), Fallo> {
        regs.escribir(r::IMC, u32::MAX);
        regs.escribir(r::RCTL, 0);
        regs.escribir(r::TCTL, r::TCTL_PSP);
        regs.cambiar(r::CTRL, 0, r::CTRL_GIO_MAESTRO_APAGAR);
        if let Err(f) = regs.esperar("que el chip deje de usar el bus", 100_000, r::STATUS, r::STATUS_GIO_MAESTRO, 0) {
            diario.anotar(format!("se reinicia igual: {}", f));
        }
        regs.cambiar(r::CTRL, 0, CTRL_REINICIAR_APARATO);
        espera::pausa_ms(20);
        regs.esperar("que el chip lea su NVM (EECD.AUTO_RD)", 200_000, r::EECD, r::EECD_AUTO_RD, r::EECD_AUTO_RD)?;
        regs.escribir(r::IMC, u32::MAX);
        let _ = regs.leer(r::ICR);
        Ok(())
    }

    fn preparar(&mut self, _aparato: &Aparato, regs: &Regs, como: Negociar, diario: &mut Diario) -> Result<(), Fallo> {
        regs.cambiar(r::CTRL, r::CTRL_FRCSPD | r::CTRL_FRCDPLX, r::CTRL_SLU);
        // PHY interno: el campo de dirección de MDIC no importa.
        let mut phy = Phy::nuevo(0, Cerrojo::SwFw(0x02));
        let id = phy.buscar(regs, &[0, 1])?;
        diario.anotar(format!("PHY {:#010x}", id));
        phy.negociar(regs, como, self.rasgos.velocidades)?;
        self.phy = Some(phy);
        regs.cambiar(r::IPCNFG, 0, IPCNFG_EEE);
        regs.cambiar(r::EEER, 0, EEER_LPI);
        Ok(())
    }

    fn enlace(&mut self, regs: &Regs) -> EstadoEnlace {
        let s = regs.leer(r::STATUS);
        let mut e = estado_de_status(s);
        if e.arriba && e.velocidad == 1000 && s & r::STATUS_2500 != 0 {
            e.velocidad = 2500;
        }
        e
    }

    fn pausas(&mut self, regs: &Regs) -> (bool, bool) {
        self.phy.map_or((false, false), |p| p.pausas(regs))
    }

    /// 34 KiB de búfer de recepción; sitio para la trama y la más larga (0x2600).
    fn umbrales(&mut self, _regs: &Regs, marco: u32) -> (u32, u32, u16) {
        let alto = (34 * 1024u32).saturating_sub(marco + 0x2600) & !15;
        (alto, alto.saturating_sub(16), 0xffff)
    }

    fn negociar(&mut self, regs: &Regs, como: Negociar) -> Result<(), Fallo> {
        match self.phy {
            Some(p) => p.negociar(regs, como, self.rasgos.velocidades),
            None => Err(Fallo::no_soportado("elegir la velocidad sin PHY")),
        }
    }

    fn mac_nvm(&mut self, _aparato: &Aparato, regs: &Regs) -> Result<[u8; 6], Fallo> {
        nvm::mac_de_palabras(|p| nvm::leer_eerd_i225(regs, p))
    }

    fn describir(&self, regs: &Regs) -> String {
        let phy = self.phy.map(|p| p.describir(regs)).unwrap_or_default();
        format!("{}\nEEER {:#010x}, SW_FW_SYNC {:#010x}\n", phy, regs.leer(r::EEER), regs.leer(r::SW_FW_SYNC))
    }
}
