//! El ahorro de energía del enlace (802.3az): cuándo se duerme el puerto, qué
//! se anuncia y qué aceptó el otro extremo. Se anota en la memoria compartida,
//! de donde lo lee el firmware de gestión.

use crate::chip::Chip;
use crate::enlace::Enlace;
use crate::hsi as h;
use crate::phy::Phy;
use crate::regs as r;

const AN: u32 = r::MDIO_AN_DEVAD;

impl Enlace {
    fn anotacion_ahorro(&self, c: &Chip) -> Option<u32> {
        self.sitio.segunda(c, h::shmem2_region__eee_status)
    }

    /// El firmware de gestión sabe de ahorro.
    pub fn hay_ahorro(&self, c: &Chip) -> bool {
        self.anotacion_ahorro(c).is_some()
    }

    fn modo_ahorro(&self, c: &Chip) -> u32 {
        let en = self.sitio.preferencia(h::shmem_region__dev_info__port_feature_config__eee_power_mode);
        (c.leer(en) & r::PORT_FEAT_CFG_EEE_POWER_MODE_MASK) >> r::PORT_FEAT_CFG_EEE_POWER_MODE_SHIFT
    }

    /// Cuánto espera sin tráfico antes de dormirse, en microsegundos; 0 es nunca.
    fn espera_ahorro(&self, c: &Chip) -> u32 {
        match self.modo_ahorro(c) {
            r::PORT_FEAT_CFG_EEE_POWER_MODE_BALANCED => r::EEE_MODE_NVRAM_BALANCED_TIME,
            r::PORT_FEAT_CFG_EEE_POWER_MODE_AGGRESSIVE => r::EEE_MODE_NVRAM_AGGRESSIVE_TIME,
            r::PORT_FEAT_CFG_EEE_POWER_MODE_LOW_LATENCY => r::EEE_MODE_NVRAM_LATENCY_TIME,
            _ => 0,
        }
    }

    /// La placa pide ahorrar.
    pub fn quiere_ahorro(&self, c: &Chip) -> bool {
        self.modo_ahorro(c) != r::PORT_FEAT_CFG_EEE_POWER_MODE_DISABLED && self.espera_ahorro(c) != 0
    }

    /// Apunta que el puerto sabe ahorrar a las velocidades `modos` y prepara el
    /// contador que lo duerme.
    pub fn preparar_ahorro(&mut self, c: &Chip, modos: u32) {
        let pedidos = r::SHMEM_EEE_LPI_REQUESTED_BIT | r::SHMEM_EEE_REQUESTED_BIT;
        let mut v = self.v.ahorro | modos << r::SHMEM_EEE_SUPPORTED_SHIFT;
        v &= !(pedidos | r::SHMEM_EEE_TIMER_MASK | r::SHMEM_EEE_TIME_OUTPUT_BIT);
        if self.modo_ahorro(c) != r::PORT_FEAT_CFG_EEE_POWER_MODE_DISABLED {
            let espera = self.espera_ahorro(c);
            if espera != 0 {
                c.escribir(r::MISC_REG_CPMU_LP_IDLE_THR_P0 + self.sitio.puerto * 4, espera);
            }
            v |= pedidos | espera >> 4 & r::SHMEM_EEE_TIMER_MASK | r::SHMEM_EEE_TIME_OUTPUT_BIT;
        } else {
            v |= r::PORT_FEAT_CFG_EEE_POWER_MODE_DISABLED;
        }
        self.v.ahorro = v;
    }

    pub fn anunciar_ahorro(&mut self, c: &Chip, phy: &Phy, modos: u32) {
        c.escribir(r::MISC_REG_CPMU_LP_MASK_EXT_P0 + self.sitio.puerto * 4, 0xfc20);
        let mut v = 0;
        if modos & r::SHMEM_EEE_10G_ADV != 0 {
            v |= 1 << 3;
        }
        if modos & r::SHMEM_EEE_1G_ADV != 0 {
            v |= 1 << 2;
        }
        phy.escribir(c, AN, r::MDIO_AN_REG_EEE_ADV, v);
        self.v.ahorro &= !r::SHMEM_EEE_ADV_STATUS_MASK;
        self.v.ahorro |= modos << r::SHMEM_EEE_ADV_STATUS_SHIFT;
    }

    pub fn apagar_ahorro(&mut self, c: &Chip, phy: &Phy) {
        c.escribir(r::MISC_REG_CPMU_LP_FW_ENABLE_P0 + self.sitio.puerto * 4, 0);
        phy.escribir(c, AN, r::MDIO_AN_REG_EEE_ADV, 0);
        self.v.ahorro &= !r::SHMEM_EEE_ADV_STATUS_MASK;
    }

    /// Qué anuncia el otro extremo y si a esta velocidad los dos ahorran.
    pub fn resolver_ahorro(&mut self, c: &Chip, phy: &Phy) {
        let mio = phy.leer(c, AN, r::MDIO_AN_REG_EEE_ADV);
        let suyo = phy.leer(c, AN, r::MDIO_AN_REG_LP_EEE_ADV);
        let clases = [
            (0x2, r::SHMEM_EEE_100M_ADV, 100),
            (0x14, r::SHMEM_EEE_1G_ADV, 1000),
            (0x68, r::SHMEM_EEE_10G_ADV, 10_000),
        ];
        let mut anuncia = 0;
        for (bits, modo, velocidad) in clases {
            if suyo & bits != 0 {
                anuncia |= modo;
                if mio & bits != 0 && self.v.velocidad == velocidad {
                    self.v.ahorro |= r::SHMEM_EEE_ACTIVE_BIT;
                }
            }
        }
        self.v.ahorro &= !r::SHMEM_EEE_LP_ADV_STATUS_MASK;
        self.v.ahorro |= anuncia << r::SHMEM_EEE_LP_ADV_STATUS_SHIFT;
    }

    /// Con el enlace arriba, deja que el MAC se duerma si así se acordó.
    pub fn activar_ahorro(&self, c: &Chip) {
        let acordado = r::SHMEM_EEE_ACTIVE_BIT | r::SHMEM_EEE_LPI_REQUESTED_BIT;
        if self.v.ahorro & acordado != acordado {
            return;
        }
        let p = self.sitio.puerto * 4;
        c.escribir(r::MISC_REG_CPMU_LP_FW_ENABLE_P0 + p, 1);
        c.escribir(r::MISC_REG_CPMU_LP_DR_ENABLE, 1);
        c.escribir(r::MISC_REG_CPMU_LP_MASK_ENT_P0 + p, 0xfc20);
    }

    /// El enlace cayó: ni se duerme ni hay nada acordado.
    pub fn soltar_ahorro(&mut self, c: &Chip) {
        let p = self.sitio.puerto * 4;
        c.escribir(r::MISC_REG_CPMU_LP_FW_ENABLE_P0 + p, 0);
        c.escribir(r::MISC_REG_CPMU_LP_MASK_ENT_P0 + p, 0);
        self.olvidar_ahorro(c);
    }

    pub fn olvidar_ahorro(&mut self, c: &Chip) {
        self.v.ahorro &= !(r::SHMEM_EEE_LP_ADV_STATUS_MASK | r::SHMEM_EEE_ACTIVE_BIT);
        self.publicar_ahorro(c);
    }

    pub fn publicar_ahorro(&self, c: &Chip) {
        if let Some(en) = self.anotacion_ahorro(c) {
            c.escribir(en, self.v.ahorro);
        }
    }

    pub fn leer_ahorro(&mut self, c: &Chip) {
        if let Some(en) = self.anotacion_ahorro(c) {
            self.v.ahorro = c.leer(en);
        }
    }
}
