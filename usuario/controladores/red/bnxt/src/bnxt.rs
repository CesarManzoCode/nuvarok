//! La función PCI: reconocerla por HWRM y prepararla.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun_broadcom as comun;
use controlador::familias::red::{Despertar, Filtro};
use controlador::modulo::Diario;
use controlador::pci::dma::Coherente;
use controlador::pci::{Dma, Registros, Vectores};
use controlador::{Avisos, Con, Fallo};

use crate::colas::Cola;
use crate::fisico::Puerto;
use crate::hwrm::{Hwrm, Peticion};
use crate::regs::*;
use crate::respaldo::Respaldo;

/// Direcciones propias además de la principal y grupos que se filtran uno a uno.
pub const OTRAS: usize = 4;
pub const GRUPOS: usize = 16;
pub const MTU_GRANDE: u16 = 9500;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Fase {
    P4,
    P5,
    P7,
}

pub struct Bnxt {
    pub aparato: biblioteca::Aparato,
    pub dma: Dma,
    pub avisos: Avisos,
    pub diario: Diario,
    pub hwrm: Hwrm,
    pub timbres: Registros,
    pub vf: bool,
    pub fase: Fase,
    pub chip_num: u16,
    pub chip_rev: u8,
    pub base_timbres: usize,
    // Lo que la función admite.
    pub max_cq: u16,
    pub max_tx: u16,
    pub max_rx: u16,
    pub max_stat: u32,
    pub max_grupos: u32,
    pub puerto_id: u16,
    pub cola_tx: u16,
    pub max_colas_puerto: u32,
    largo_maximo_hwrm: usize,
    banderas_func: u32,
    respaldo: Option<Respaldo>,
    pub vectores: Option<Vectores>,
    pub colas: Vec<Cola>,
    // El VNIC y lo que cuelga de él.
    pub vnic: Option<u16>,
    pub rss: Option<u16>,
    pub filtros: Vec<u64>,
    pub tabla_rss: Coherente,
    pub clave_rss: Coherente,
    pub tabla_grupos: Coherente,
    pub mac: [u8; 6],
    pub mtu: u16,
    pub filtro: Filtro,
    pub vlan: Option<Vec<u16>>,
    pub puerto: Puerto,
    pub despertar: Despertar,
    pub filtro_wol: Option<u8>,
    pub ausente: bool,
    pub suspendido: bool,
    /// El firmware avisó que se reinicia o la cola quedó trabada.
    pub reinicio_pedido: bool,
    /// Llegó un aviso de cambio de enlace.
    pub enlace_cambio: bool,
    pub reinicios: u64,
    pub interrupciones: u64,
    pub errores_rx: u64,
    pub errores_tx: u64,
    /// Lo que contó el chip en colas ya liberadas.
    pub anteriores: [u64; 16],
}

impl Bnxt {
    pub fn nuevo(
        aparato: biblioteca::Aparato,
        dma: Dma,
        avisos: Avisos,
        diario: Diario,
        regs: Registros,
        timbres: Registros,
        vf: bool,
    ) -> Result<Bnxt, Fallo> {
        let hwrm = Hwrm::nuevo(regs, &dma)?;
        let tabla_rss = dma.coherente(4096).con("la tabla de reparto")?;
        let clave_rss = dma.coherente(4096).con("la clave de reparto")?;
        let tabla_grupos = dma.coherente(4096).con("la tabla de grupos")?;
        Ok(Bnxt {
            aparato,
            dma,
            avisos,
            diario,
            hwrm,
            timbres,
            vf,
            fase: Fase::P4,
            chip_num: 0,
            chip_rev: 0,
            base_timbres: 0,
            max_cq: 0,
            max_tx: 0,
            max_rx: 0,
            max_stat: 0,
            max_grupos: 0,
            puerto_id: 0,
            cola_tx: 0,
            max_colas_puerto: 1,
            largo_maximo_hwrm: CANAL_LARGO,
            banderas_func: 0,
            respaldo: None,
            vectores: None,
            colas: Vec::new(),
            vnic: None,
            rss: None,
            filtros: Vec::new(),
            tabla_rss,
            clave_rss,
            tabla_grupos,
            mac: [0; 6],
            mtu: 1500,
            filtro: Filtro { grupos: Vec::new(), todos_los_grupos: true, direcciones: Vec::new(), promiscuo: false },
            vlan: None,
            puerto: Puerto::default(),
            despertar: Despertar { magico: false, enlace: false },
            filtro_wol: None,
            ausente: false,
            suspendido: false,
            reinicio_pedido: false,
            enlace_cambio: false,
            reinicios: 0,
            interrupciones: 0,
            errores_rx: 0,
            errores_tx: 0,
            anteriores: [0; 16],
        })
    }

    pub fn puede_despertar(&self) -> bool {
        !self.vf && self.banderas_func & 0x20 != 0
    }

    /// Saluda al firmware, reinicia la función y lee lo que admite.
    pub fn identificar(&mut self) -> Result<(), Fallo> {
        self.saludar()?;
        self.reiniciar_funcion()?;
        let mut p = Peticion::nueva(FUNC_QCAPS, 24);
        p.u16(16, 0xffff);
        let r = self.hwrm.enviar(p)?;
        self.puerto_id = r.u16(10);
        self.banderas_func = r.u32(12);
        self.max_cq = r.u16(24);
        self.max_tx = r.u16(26);
        self.max_rx = r.u16(28);
        self.max_stat = r.u32(38);
        self.max_grupos = r.u32(72);
        let extendidas = r.u32(80);
        for (i, b) in self.mac.iter_mut().enumerate() {
            *b = r.u8(16 + i);
        }
        if !comun::mac_valida(&self.mac) {
            self.diario.avisar(if self.vf {
                "la función virtual no trae dirección: se le pone una local al azar"
            } else {
                "la tarjeta no trae dirección válida: se usa una local al azar"
            });
            self.mac = comun::mac_al_azar();
        }
        let mut p = Peticion::nueva(FUNC_QCFG, 24);
        p.u16(16, 0xffff);
        let r = self.hwrm.enviar(p)?;
        self.base_timbres = match self.fase {
            Fase::P4 => 0,
            Fase::P5 => {
                if self.vf { DB_VF_P5 } else { DB_PF_P5 }
            }
            Fase::P7 => usize::from(r.u16(84)) * 1024,
        };
        if self.base_timbres.saturating_add(8) > self.timbres.largo() {
            return Err(Fallo::protocolo(format!("los timbres caen fuera de su ventana: {:#x}", self.base_timbres)));
        }
        let mut p = Peticion::nueva(QUEUE_QPORTCFG, 24);
        p.u16(20, self.puerto_id);
        let r = self.hwrm.enviar(p)?;
        self.max_colas_puerto = u32::from(r.u8(8)).max(1);
        self.cola_tx = u16::from(r.u8(15));
        // El contexto en memoria del equipo lo entrega la función física.
        if self.fase != Fase::P4 && !self.vf {
            let v2 = extendidas & 0x400_0000 != 0;
            self.respaldo = Some(Respaldo::preparar(&mut self.hwrm, &self.dma, v2, self.max_colas_puerto)?);
        }
        self.entregar_respaldo()?;
        self.registrar()
    }

    fn saludar(&mut self) -> Result<(), Fallo> {
        let mut p = Peticion::nueva(VER_GET, 24);
        p.u8(16, 1).u8(17, 10).u8(18, 0);
        let r = self.hwrm.enviar(p)?;
        let capacidades = r.u32(24);
        self.hwrm.siempre_corta = capacidades & 0x4 != 0 && capacidades & 0x8 != 0;
        self.chip_num = r.u16(112);
        self.chip_rev = r.u8(114);
        self.fase = match self.chip_num {
            0x1750..=0x1752 => Fase::P5,
            0x1760 => Fase::P7,
            _ => Fase::P4,
        };
        self.largo_maximo_hwrm = usize::from(r.u16(168)).max(CANAL_LARGO);
        self.hwrm.plazo_ms = u32::from(r.u16(122)).max(5000);
        self.diario.anotar(format!(
            "chip {:#06x} rev {}, firmware {}.{}.{}.{}, HWRM {}.{}.{}",
            self.chip_num,
            self.chip_rev,
            r.u16(136),
            r.u16(138),
            r.u16(140),
            r.u16(142),
            r.u8(8),
            r.u8(9),
            r.u8(10)
        ));
        Ok(())
    }

    pub fn reiniciar_funcion(&mut self) -> Result<(), Fallo> {
        self.hwrm.enviar(Peticion::nueva(FUNC_RESET, 24))?;
        Ok(())
    }

    fn entregar_respaldo(&mut self) -> Result<(), Fallo> {
        match &self.respaldo {
            Some(r) => r.entregar(&mut self.hwrm, self.largo_maximo_hwrm),
            None => Ok(()),
        }
    }

    fn registrar(&mut self) -> Result<(), Fallo> {
        let mut p = Peticion::nueva(FUNC_DRV_RGTR, 112);
        // Versión de 16 bits; sistema «otro»; avisos de enlace y reinicio.
        p.u32(16, 4).u32(20, 1 | 2 | 0x10).u16(24, 1).u8(26, 1).u16(104, 1);
        p.u32(72, 1 << EV_ENLACE | 1 << EV_VELOCIDAD | 1 << EV_VELOCIDAD_CFG | 1 << EV_PHY_CFG | 1 << EV_REINICIO);
        self.hwrm.enviar(p)?;
        Ok(())
    }

    pub fn desregistrar(&mut self) {
        if let Err(f) = self.hwrm.enviar(Peticion::nueva(FUNC_DRV_UNRGTR, 24)) {
            self.diario.avisar(format!("al soltar la función: {}", f));
        }
    }

    /// Tras un sueño o un cuelgue: todo lo que sabía el firmware de la función.
    pub fn volver_a_tomar(&mut self) -> Result<(), Fallo> {
        self.hwrm.mudo = false;
        self.saludar()?;
        self.reiniciar_funcion()?;
        self.entregar_respaldo()?;
        self.registrar()?;
        self.levantar()
    }

    pub fn describir(&self) -> String {
        format!(
            "Broadcom NetXtreme-C/E {:#06x}{}, {} colas",
            self.chip_num,
            if self.vf { ", función virtual" } else { "" },
            self.colas.len()
        )
    }
}
