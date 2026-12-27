//! El controlador ya armado: arranque, interrupciones, envío y recepción.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::ModoInterrupcion;
use comun_broadcom as comun;
use controlador::familias::red::{
    Contadores, Despertar, Envio, ErrorTx, EstadoEnlace, Filtro, Negociar, Novedades,
};
use controlador::modulo::Diario;
use controlador::pci::{Capacidades, Dma, Vectores, dma};
use controlador::{Avisos, Con, Fallo, Firmware, espera};

use crate::acceso::Acceso;
use crate::anillos::{Anillos, BUFER_GRANDE, BUFER_NORMAL, ColaEnvio, Descriptor, ENVIO_N, Medidas};
use crate::chip::{self, Gestion};
use crate::ident::{Asic, Tso};
use crate::phy::{self, Enlace, Medio};
use crate::regs::*;

pub const MTU_GRANDE: u16 = 9000;
const MAX_TRAMAS: usize = 256;

pub struct Tg3 {
    pub a: Acceso,
    dma: Dma,
    avisos: Avisos,
    firmware: Firmware,
    /// El programa de segmentación de los chips que la hacen por firmware.
    programa_tso: Option<Vec<u8>>,
    /// Los anillos de envío en marcha.
    envios: usize,
    pub diario: Diario,
    pub gestion: Gestion,
    pub medio: Medio,
    phy_id: u32,
    anillos: Option<Anillos>,
    vectores: Option<Vectores>,
    pub mac: [u8; 6],
    pub mtu: u16,
    filtro: Filtro,
    vlan: Option<Vec<u16>>,
    pub negociar: Negociar,
    despertar: Despertar,
    pub enlace: Enlace,
    rx_modo: u32,
    tx_modo: u32,
    pub cuentas: Contadores,
    /// Sumas de los contadores que el chip borra al leer.
    chip_cuentas: [u64; 8],
    pub ausente: bool,
    suspendido: bool,
    /// Segundos seguidos con envíos pendientes sin avanzar.
    atascado: u32,
    pub reinicios: u32,
}

const NOMBRES_CHIP: [&str; 8] = [
    "fragmentos", "errores_fcs", "errores_alineacion", "demasiado_largas", "jabber", "cortas", "colisiones_tardias",
    "colisiones_excesivas",
];
const REGISTROS_CHIP: [usize; 8] = [
    MAC_RX_STATS + 0x08,
    MAC_RX_STATS + 0x18,
    MAC_RX_STATS + 0x1c,
    MAC_RX_STATS + 0x30,
    MAC_RX_STATS + 0x34,
    MAC_RX_STATS + 0x38,
    MAC_TX_STATS + 0x30,
    MAC_TX_STATS + 0x2c,
];

impl Tg3 {
    pub fn nuevo(a: Acceso, dma: Dma, avisos: Avisos, firmware: Firmware, diario: Diario) -> Tg3 {
        Tg3 {
            a,
            dma,
            avisos,
            firmware,
            programa_tso: None,
            envios: 1,
            diario,
            gestion: Gestion::default(),
            medio: Medio::Cobre,
            phy_id: 0,
            anillos: None,
            vectores: None,
            mac: [0; 6],
            mtu: 1500,
            filtro: Filtro { todos_los_grupos: true, ..Filtro::default() },
            vlan: None,
            negociar: Negociar::Todo,
            despertar: Despertar::default(),
            enlace: Enlace::default(),
            rx_modo: 0,
            tx_modo: 0,
            cuentas: Contadores::default(),
            chip_cuentas: [0; 8],
            ausente: false,
            suspendido: false,
            atascado: 0,
            reinicios: 0,
        }
    }

    /// La función, el medio, la MAC y el PHY: lo que no cambia entre reinicios.
    pub fn identificar(&mut self) {
        let c = self.a.chip;
        if c.g5717() {
            let e = self.a.leer(CPMU_STATUS);
            self.a.funcion = if c.asic == Asic::A5717 { e >> 29 & 1 } else { e >> 30 };
        } else if c.asic == Asic::A5704 || c.clase_5780() {
            self.a.funcion = self.a.leer(PCI_DUAL_MAC_CTRL) >> 2 & 1;
        }
        let firmado = self.a.sram_leer(SRAM_DATA_SIG) == FIRMA_FW;
        let cfg = if firmado { self.a.sram_leer(SRAM_DATA_CFG) } else { 0 };
        let mut medio = if cfg & CFG_PHY_MASK == CFG_PHY_FIBRA { Medio::Fibra } else { Medio::Cobre };
        if c.g5717() {
            self.a.phy_dir = self.a.funcion + 1;
            let serdes = if c.rev == 0x0571_7000 {
                self.a.leer(0x3664) & 0x20 != 0
            } else {
                self.a.leer(SG_DIG_STATUS) & 0x100 != 0
            };
            if serdes {
                self.a.phy_dir += 7;
                medio = Medio::SerdesMii;
            }
        }
        self.a.fijar(MAC_MI_MODE, self.a.mi_modo, 80);
        let id = phy::identificar(&self.a);
        // Los «S» de los 5714 y 5780 hablan 1000BASE-X por registros MII.
        if c.clase_5780() && medio == Medio::Fibra {
            medio = Medio::SerdesMii;
        }
        match id {
            Some(id) => self.phy_id = id,
            None if medio == Medio::Cobre => {
                self.diario.avisar("el PHY no contesta por MDIO: se trata como fibra");
                medio = Medio::Fibra;
            }
            None => {}
        }
        self.medio = medio;
        self.mac = self.leer_mac();
    }

    fn leer_mac(&mut self) -> [u8; 6] {
        let c = self.a.chip;
        let alto = self.a.sram_leer(SRAM_MAC_HIGH);
        // El firmware de arranque la deja marcada con «HK».
        if alto >> 16 == 0x484b {
            let m = comun::mac_de_registros(alto, self.a.sram_leer(SRAM_MAC_LOW));
            if comun::mac_valida(&m) {
                return m;
            }
        }
        let mut en: u32 = 0x7c;
        if c.asic == Asic::A5906 {
            en = 0x10;
        } else if c.g5717() {
            if self.a.funcion & 1 != 0 {
                en = 0xcc;
            }
            if self.a.funcion > 1 {
                en += 0x18c;
            }
        } else if (c.asic == Asic::A5704 || c.clase_5780()) && self.a.funcion != 0 {
            en = 0xcc;
        }
        match (self.a.nvram_leer(en), self.a.nvram_leer(en + 4)) {
            (Ok(h), Ok(l)) => {
                let (h, l) = (h.to_le_bytes(), l.to_le_bytes());
                let m = [h[2], h[3], l[0], l[1], l[2], l[3]];
                if comun::mac_valida(&m) {
                    return m;
                }
            }
            (Err(f), _) | (_, Err(f)) => self.diario.avisar(format!("la MAC de la NVRAM: {}", f)),
        }
        let m = comun::mac_de_registros(self.a.leer(MAC_ADDR_0_HIGH), self.a.leer(MAC_ADDR_0_HIGH + 4));
        if comun::mac_valida(&m) {
            return m;
        }
        let m = comun::mac_al_azar();
        self.diario.avisar(format!("el chip no trae una MAC válida: se usa {} al azar", comun::texto_mac(&m)));
        m
    }

    fn etiquetado(&self) -> bool {
        let c = self.a.chip;
        let es_5788 = c.asic == Asic::A5705 && matches!(self.a.leer(GRC_MISC_CFG) & MISC_BOARD_MASK, 0x1_0000 | 0x1_8000);
        c.asic != Asic::A5700 && !es_5788
    }

    fn anillo_grande(&self) -> bool {
        let c = self.a.chip;
        self.mtu > 1500 && !c.clase_5780()
    }

    /// Deja quieto el chip: sin interrupciones ni DMA.
    pub fn quieto(&mut self) {
        if self.ausente {
            return;
        }
        let _ = self.a.config_escribir(
            PCI_MISC_HOST_CTRL,
            HOST_MASK_INT | HOST_CLEAR_INT | HOST_WORD_SWAP | HOST_INDIRECT | HOST_PCISTATE_RW,
        );
        for v in 0..5 {
            self.a.buzon(MBOX_INT + 8 * v, 1);
        }
        if self.anillos.is_some()
            && let Some(que) = chip::detener(&self.a)
        {
            self.diario.avisar(que);
        }
    }

    /// Pone el chip a andar desde cero.
    pub fn arrancar(&mut self) -> Result<(), Fallo> {
        let c = self.a.chip;
        if c.asic == Asic::A5906 && self.gestion.arranque {
            chip::avisar_antes(&self.a, self.gestion, DRV_START);
        }
        self.quieto();
        self.a.aparato.bus_maestro(false).con("apagar el bus maestro")?;
        self.vectores = None;
        self.anillos = None;

        chip::avisar_antes(&self.a, self.gestion, DRV_START);
        self.gestion = chip::reiniciar(&self.a, self.medio == Medio::Fibra)?;
        if !self.gestion.arranque {
            self.diario.avisar(format!(
                "el firmware de arranque del chip no contestó a la firma (quedó {:#010x})",
                self.a.sram_leer(SRAM_FW_MBOX)
            ));
        }
        if self.gestion.asf {
            self.a.sram_escribir(SRAM_FW_DRV_STATE, DRV_START);
        }
        let _ = self.a.config_escribir(PCI_ORDEN, self.a.config_leer(PCI_ORDEN)? & !(1 << 10));
        let mut host = HOST_MASK_INT | HOST_WORD_SWAP | HOST_INDIRECT | HOST_PCISTATE_RW;
        if self.etiquetado() {
            host |= HOST_TAGGED_STATUS;
        }
        self.a.config_escribir(PCI_MISC_HOST_CTRL, host)?;
        self.a.fijar(MAC_MI_MODE, self.a.mi_modo, 80);
        chip::preparar_bus(&self.a);

        // Vectores: uno para envío y enlace y hasta cuatro de recepción.
        let modos: &[ModoInterrupcion] = if c.g57765() {
            &[ModoInterrupcion::MsiX, ModoInterrupcion::Msi, ModoInterrupcion::Linea]
        } else if c.g5750() {
            &[ModoInterrupcion::Msi, ModoInterrupcion::Linea]
        } else {
            &[ModoInterrupcion::Linea]
        };
        let vectores = Vectores::pedir_de(&self.a.aparato, &self.avisos, 0, 5, 1, modos)?;
        let nv = vectores.cantidad().min(5) as usize;
        let colas = if nv > 1 { nv - 1 } else { 1 };
        // Solo el 5719 y el 5720 reparten el envío en varios anillos.
        let envios = if nv > 1 && matches!(c.asic, Asic::A5719 | Asic::A5720) { colas } else { 1 };
        self.envios = envios;
        self.leer_programa_tso();
        let tso = self.tso();
        let programa = self.programa_tso.as_deref().filter(|_| tso == Some(Tso::Firmware)).and_then(chip::programa_tso);

        let grande = self.anillo_grande();
        let medidas = Medidas {
            normales_posiciones: if c.anillo_largo() { 2048 } else { 512 },
            grandes_posiciones: if c.anillo_largo() { 1024 } else { 256 },
            retorno_n: if c.anillo_largo() {
                4096
            } else if c.grandes() && !c.clase_5780() {
                1024
            } else {
                512
            },
            colas,
            colas_envio: envios,
            tam_normal: if c.clase_5780() && self.mtu > 1500 { BUFER_GRANDE } else { BUFER_NORMAL },
            anillo_grande: grande,
        };
        let anillos = Anillos::nuevos(&self.dma, &medidas)?;
        chip::preparar_memoria(&self.a, self.mtu > 1500, programa.map(|(_, largo)| largo))?;
        self.programar_anillos(&anillos, nv);
        self.programar_mac();
        chip::encender_bloques(&self.a, self.mtu > 1500, c.anillo_largo(), tso, envios > 1);
        self.anillos = Some(anillos);

        if c.rev == 0x0000 {
            // El 5701 A0 necesita un arreglo en sus procesadores.
            let imagen = self.firmware.leer("tigon/tg3.bin")?;
            chip::firmware_5701_a0(&self.a, &imagen)?;
            self.diario.anotar("firmware del 5701 A0 cargado");
        }
        if tso == Some(Tso::Firmware)
            && let Some(imagen) = &self.programa_tso
        {
            chip::firmware_tso(&self.a, imagen)?;
        }
        self.encender_mac(colas);
        self.a.aparato.bus_maestro(true).con("encender el bus maestro")?;

        if !phy::iniciar(&self.a, self.medio, self.phy_id, self.mtu > 1500) {
            self.diario.avisar("el PHY no terminó de reiniciarse");
        }
        phy::negociar(&self.a, self.medio, self.negociar, !self.gigabit());
        self.a.escribir(MAC_MI_STAT, 1);
        self.a.escribir(MAC_EVENT, if c.asic == Asic::A5700 { 0 } else { EVENT_LNKSTATE });
        if self.gestion.asf {
            self.a.sram_escribir(SRAM_FW_DRV_STATE, 0x8000_0001);
        }
        self.a.ape_estado(true);

        // Encender las interrupciones.
        if vectores.modo() == ModoInterrupcion::MsiX {
            let mut v = self.a.leer(MSGINT_MODE) | 0x2;
            if nv > 1 {
                v |= 0x80;
            }
            if !(c.g5755() || c.asic == Asic::A5906) {
                v |= 0x20;
            }
            self.a.escribir(MSGINT_MODE, v);
        }
        self.a.config_escribir(PCI_MISC_HOST_CTRL, host & !HOST_MASK_INT)?;
        for v in 0..nv {
            self.a.buzon(MBOX_INT + 8 * v, 0);
        }
        self.a.poner(HOSTCC_MODE, HOSTCC_NOW);
        self.diario.anotar(format!(
            "en marcha: {} con {} vector(es) y {} cola(s) de recepción, MTU {}",
            vectores.nombre(),
            nv,
            colas,
            self.mtu
        ));
        self.vectores = Some(vectores);
        self.atascado = 0;
        self.enlace = Enlace::default();
        Ok(())
    }

    /// El bloque de control de un anillo, en la memoria interna.
    fn rcb(&self, en: u32, bus: u64, medida: u32, nic: u32) {
        self.a.sram_escribir(en, (bus >> 32) as u32);
        self.a.sram_escribir(en + 4, bus as u32);
        self.a.sram_escribir(en + 8, medida);
        if !self.a.chip.g5705() {
            self.a.sram_escribir(en + 12, nic);
        }
    }

    fn direccion(&self, r: usize, bus: u64) {
        self.a.escribir(r, (bus >> 32) as u32);
        self.a.escribir(r + 4, bus as u32);
    }

    fn programar_anillos(&self, an: &Anillos, nv: usize) {
        let c = self.a.chip;
        // Umbrales de reposición de los anillos de producción.
        let cache: u32 = if !c.g5750() || c.clase_5780() || matches!(c.asic, Asic::A5750 | Asic::A5752) || c.g57765() {
            128
        } else if matches!(c.asic, Asic::A5755 | Asic::A5787) {
            64
        } else {
            32
        };
        self.a.escribir(RCVBDI_STD_THRESH, (cache / 2).min((crate::anillos::NORMALES / 8) as u32));
        if c.g57765() {
            self.a.escribir(STD_REPLENISH_LWM, cache);
        }
        if c.grandes() && !c.clase_5780() {
            self.a.escribir(RCVBDI_JUMBO_THRESH, (crate::anillos::GRANDES / 8) as u32);
            if c.g57765() {
                self.a.escribir(JMB_REPLENISH_LWM, 64);
            }
        }

        // Anillo de producción normal.
        self.direccion(RCVDBDI_STD_BD, an.normal.anillo.bus());
        if !c.g5717() {
            self.a.escribir(RCVDBDI_STD_BD + 0xc, SRAM_RX_STD_DESC);
        }
        if !c.g5705() {
            self.a.escribir(RCVDBDI_MINI_BD + 8, 2);
        }
        let con_grande = c.rev == 0x0571_9000 || c.grandes() && !c.clase_5780();
        let medida = if con_grande {
            match &an.grande {
                Some(g) => {
                    self.direccion(RCVDBDI_JUMBO_BD, g.anillo.bus());
                    // Con la marca de anillo extendido.
                    self.a.escribir(RCVDBDI_JUMBO_BD + 8, (g.posiciones as u32) << 16 | 1);
                    if !c.g57765() || c.clase_57765() || c.asic == Asic::A5762 || c.rev == 0x0571_9000 {
                        self.a.escribir(RCVDBDI_JUMBO_BD + 0xc, SRAM_RX_JMB_DESC);
                    }
                }
                None => self.a.escribir(RCVDBDI_JUMBO_BD + 8, 2),
            }
            if c.g57765() {
                (an.normal.posiciones as u32) << 16 | (BUFER_NORMAL as u32) << 2
            } else {
                (BUFER_NORMAL as u32) << 16
            }
        } else {
            512 << 16
        };
        self.a.escribir(RCVDBDI_STD_BD + 8, medida);
        self.a.buzon(MBOX_STD_PROD, an.normal.prod as u32);
        self.a.buzon(MBOX_JMB_PROD, an.grande.as_ref().map_or(0, |g| g.prod as u32));

        // Los anillos que no se usan quedan cerrados.
        let envios = if !c.g5705() {
            16
        } else if c.g5717() {
            4
        } else if c.clase_57765() || c.asic == Asic::A5762 {
            2
        } else {
            1
        };
        for i in an.envios.len() as u32..envios {
            self.a.sram_escribir(SRAM_SEND_RCB + 16 * i + 8, 2);
        }
        let retornos = if c.g5717() {
            17
        } else if !c.g5705() {
            16
        } else if matches!(c.asic, Asic::A5755 | Asic::A5762) || c.clase_57765() {
            4
        } else {
            1
        };
        for i in 1..retornos {
            self.a.sram_escribir(SRAM_RET_RCB + 16 * i + 8, 2);
        }
        for v in 0..nv {
            self.a.buzon(MBOX_INT + 8 * v, 1);
            self.a.buzon(MBOX_RET_CONS + 8 * v, 0);
        }
        for i in 0..an.envios.len() {
            self.a.buzon(buzon_de_envio(an.envios.len(), i), 0);
        }
        if !c.g5705() {
            for i in 0..16 {
                self.a.buzon(MBOX_TX_NIC + 8 * i, 0);
            }
        }
        self.direccion(HOSTCC_STATUS_HOST, an.estado_bus(0));
        for v in 1..nv {
            self.direccion(HOSTCC_STATUS_RING1 + 8 * (v - 1), an.estado_bus(v));
        }
        for (i, q) in an.envios.iter().enumerate() {
            self.rcb(SRAM_SEND_RCB + 16 * i as u32, q.anillo.bus(), (ENVIO_N as u32) << 16, SRAM_TX_DESC);
        }
        // Con varias colas, los retornos son de los vectores 1 en adelante.
        for (i, r) in an.retorno.iter().enumerate() {
            self.rcb(SRAM_RET_RCB + 16 * i as u32, r.bus(), (an.retorno_n as u32) << 16, 0);
        }

        // Agrupado de interrupciones.
        self.a.escribir(HOSTCC_MODE, 0);
        espera::hasta(20_000, || self.a.leer(HOSTCC_MODE) & HOSTCC_ENABLE == 0);
        let varias = nv > 1;
        let (rt, rf, tt, tf) = (0x32, 5, 0x96, 0x35);
        // Con varios anillos de envío cada vector agrupa el suyo.
        let reparte = an.envios.len() > 1;
        self.a.escribir(HOSTCC_TXCOL_TICKS, if reparte { 0 } else { tt });
        self.a.escribir(HOSTCC_TXMAX_FRAMES, if reparte { 0 } else { tf });
        self.a.escribir(HOSTCC_TXCOL_MAXF_INT, if reparte { 0 } else { 5 });
        self.a.escribir(HOSTCC_RXCOL_TICKS, if varias { 0 } else { rt });
        self.a.escribir(HOSTCC_RXMAX_FRAMES, if varias { 0 } else { rf });
        self.a.escribir(HOSTCC_RXCOL_MAXF_INT, if varias { 0 } else { 5 });
        if c.g57765() {
            for i in 0..4 {
                let r = HOSTCC_RXCOL_VEC1 + i * 0x18;
                let usa = i + 1 < nv;
                let envia = i < an.envios.len() && reparte;
                for (d, v) in [(0, rt), (8, rf), (0x10, 5)] {
                    self.a.escribir(r + d, if usa { v } else { 0 });
                }
                for (d, v) in [(4, tt), (0xc, tf), (0x14, 5)] {
                    self.a.escribir(r + d, if envia { v } else { 0 });
                }
            }
        }
        if !c.g5705() {
            self.a.escribir(HOSTCC_RXCOL_TICK_INT, 0x19);
            self.a.escribir(HOSTCC_TXCOL_TICK_INT, 0x19);
            self.a.escribir(HOSTCC_STAT_TICKS, 1_000_000);
            self.direccion(HOSTCC_STATS_HOST, an.estadisticas.bus());
            self.a.escribir(HOSTCC_STATS_NIC, SRAM_STATS);
            self.a.escribir(HOSTCC_STATUS_NIC, SRAM_STATUS);
            for d in (SRAM_STATS..SRAM_STATUS + 0x50).step_by(4) {
                self.a.sram_escribir(d, 0);
            }
        }
        self.a.escribir(HOSTCC_MODE, HOSTCC_ENABLE);
    }

    fn una_direccion(&self, ranura: usize, m: &[u8; 6]) {
        let (h, l) = comun::mac_a_registros(m);
        self.a.escribir(MAC_ADDR_0_HIGH + 8 * ranura, h);
        self.a.escribir(MAC_ADDR_0_HIGH + 8 * ranura + 4, l);
    }

    fn programar_mac(&self) {
        let c = self.a.chip;
        for i in 0..4 {
            self.una_direccion(i, &self.mac);
        }
        // Los 5703 y 5704 tienen doce comparadores más.
        if matches!(c.asic, Asic::A5703 | Asic::A5704) {
            let (h, l) = comun::mac_a_registros(&self.mac);
            for i in 0..12 {
                self.a.escribir(0x530 + 8 * i, h);
                self.a.escribir(0x534 + 8 * i, l);
            }
        }
        let semilla: u32 = self.mac.iter().map(|b| u32::from(*b)).sum();
        self.a.escribir(MAC_TX_BACKOFF_SEED, semilla & 0x3ff);
        self.a.escribir(MAC_RX_MTU, u32::from(self.mtu) + 14 + 4 + 4);
        let mut largos = 2 << 12 | 6 << 8 | 32;
        if matches!(c.asic, Asic::A5720 | Asic::A5762) {
            largos |= self.a.leer(MAC_TX_LENGTHS) & 0xffff_0000;
        }
        self.a.escribir(MAC_TX_LENGTHS, largos);
        self.a.escribir(MAC_RCV_RULE_CFG, 0x0008);
        self.a.escribir(RCVLPC_CONFIG, 0x0181);
    }

    /// Enciende MAC de envío y recepción, el reparto entre colas y los filtros.
    fn encender_mac(&mut self, colas: usize) {
        let c = self.a.chip;
        let mut modo = self.a.leer(MAC_MODE) | MODE_TXSTAT_ENABLE | MODE_RXSTAT_ENABLE | MODE_TDE | MODE_RDE | MODE_FHDE;
        if self.a.ape.is_some() {
            modo |= MODE_APE_TX | MODE_APE_RX;
        }
        if !c.g5705() && self.medio != Medio::Fibra && c.asic != Asic::A5700 {
            modo |= MODE_LINK_POLARITY;
        }
        self.a.fijar(MAC_MODE, modo | MODE_RXSTAT_CLEAR | MODE_TXSTAT_CLEAR, 40);
        self.a.fijar(GRC_LOCAL_CTRL, self.a.leer(GRC_LOCAL_CTRL), 100);

        let mut tx = TX_MODE_ENABLE;
        if c.g5755() || c.asic == Asic::A5906 {
            tx |= TX_MODE_MBUF_LOCKUP_FIX;
        }
        if matches!(c.asic, Asic::A5720 | Asic::A5762) {
            tx |= self.a.leer(MAC_TX_MODE) & TX_MODE_JMB_CNT;
        }
        self.tx_modo = tx;
        self.a.fijar(MAC_TX_MODE, tx, 100);

        let mut rx = RX_MODE_ENABLE;
        if c.g5755() {
            rx |= RX_MODE_IPV6_CSUM;
        }
        if c.asic == Asic::A5762 {
            rx |= RX_MODE_IPV4_FRAG_FIX;
        }
        if colas > 1 {
            // 128 entradas de 4 bits, ocho por registro, la primera arriba.
            for r in 0..16 {
                let v = (0..8).fold(0u32, |v, i| v << 4 | ((r * 8 + i) % colas) as u32);
                self.a.escribir(MAC_RSS_INDIR + 4 * r, v);
            }
            let mut llave = [0u8; 40];
            if biblioteca::llamada::azar_obtener(&mut llave).is_err() {
                for (i, b) in llave.iter_mut().enumerate() {
                    *b = (i as u8).wrapping_mul(0x6d).wrapping_add(0x5a);
                }
            }
            for (i, t) in llave.chunks_exact(4).enumerate() {
                self.a.escribir(MAC_RSS_KEY + 4 * i, t.try_into().map(u32::from_be_bytes).unwrap_or(0));
            }
            rx |= RX_MODE_RSS;
        }
        self.rx_modo = rx;
        self.a.escribir(MAC_LED_CTRL, self.a.leer(MAC_LED_CTRL));
        if self.medio == Medio::Fibra {
            self.a.fijar(MAC_RX_MODE, RX_MODE_RESET, 10);
        }
        self.a.fijar(MAC_RX_MODE, rx, 10);
        self.a.fijar(MAC_LOW_WMARK, if c.clase_57765() { 1 } else { 2 }, 0);
        self.programar_filtro();
        // Reglas de recepción: las dos primeras quedan apagadas y las libres en
        // cero; las últimas son de la gestión si la hay.
        self.a.escribir(MAC_RCV_RULE_0, 0x4200_0000);
        self.a.escribir(MAC_RCV_RULE_0 + 4, 0x7fff_ffff);
        self.a.escribir(MAC_RCV_RULE_0 + 8, 0x0600_0004);
        self.a.escribir(MAC_RCV_RULE_0 + 12, 0x7fff_ffff);
        let mut limite = if c.g5705() && !c.clase_5780() { 8 } else { 16 };
        if self.gestion.asf {
            limite -= 4;
        }
        for i in 4..limite {
            self.a.escribir(MAC_RCV_RULE_0 + 8 * i, 0);
            self.a.escribir(MAC_RCV_RULE_0 + 8 * i + 4, 0);
        }
    }

    fn programar_filtro(&mut self) {
        let mut rx = self.rx_modo & !(RX_MODE_PROMISC | RX_MODE_KEEP_VLAN);
        if self.vlan.is_none() {
            rx |= RX_MODE_KEEP_VLAN;
        }
        // Direcciones propias de más: ranuras 1 a 3 (la 1 es de la gestión).
        let primera = if self.gestion.asf { 2 } else { 1 };
        let libres = 4 - primera;
        if self.filtro.promiscuo || self.filtro.direcciones.len() > libres {
            rx |= RX_MODE_PROMISC;
        }
        for (i, m) in self.filtro.direcciones.iter().take(libres).enumerate() {
            self.una_direccion(primera + i, m);
        }
        for i in self.filtro.direcciones.len().min(libres)..libres {
            self.una_direccion(primera + i, &self.mac);
        }
        let mut tabla = [0u32; 4];
        if self.filtro.todos_los_grupos {
            tabla = [u32::MAX; 4];
        } else {
            for g in &self.filtro.grupos {
                let bit = comun::crc32(g) & 0x7f;
                tabla[(bit >> 5) as usize & 3] |= 1 << (bit & 31);
            }
        }
        for (i, v) in tabla.into_iter().enumerate() {
            self.a.escribir(MAC_HASH_0 + 4 * i, v);
        }
        self.rx_modo = rx;
        self.a.fijar(MAC_RX_MODE, rx, 10);
    }

    pub fn filtrar(&mut self, f: &Filtro) {
        self.filtro = f.clone();
        self.programar_filtro();
    }

    pub fn filtrar_vlan(&mut self, v: Option<&[u16]>) {
        self.vlan = v.map(Vec::from);
        self.programar_filtro();
    }

    pub fn fijar_mac(&mut self, m: [u8; 6]) {
        self.mac = m;
        self.programar_mac();
        self.programar_filtro();
    }

    pub fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        let maximo = if self.a.chip.grandes() { MTU_GRANDE } else { 1500 };
        if !(68..=maximo).contains(&mtu) {
            return Err(Fallo::no_soportado(&format!("un MTU de {} (este chip llega a {})", mtu, maximo)));
        }
        if mtu != self.mtu {
            self.mtu = mtu;
            self.arrancar().con("volver a arrancar con otro MTU")?;
        }
        Ok(())
    }

    /// Anuncia o fija la velocidad.
    pub fn elegir(&mut self, como: Negociar) -> Result<(), Fallo> {
        if let Negociar::Fijo(v, _) = como
            && (self.medio == Medio::Cobre && !matches!(v, 10 | 100) || self.medio != Medio::Cobre && v != 1000)
        {
            return Err(Fallo::no_soportado(&format!("fijar {} Mbit/s en este medio", v)));
        }
        self.negociar = como;
        phy::negociar(&self.a, self.medio, como, !self.gigabit());
        Ok(())
    }

    pub fn gigabit(&self) -> bool {
        // El 5906 y las variantes «F», 5901 y 5779x son de 10/100.
        self.a.chip.asic != Asic::A5906
            && self.a.config_leer(0).is_ok_and(|v| !matches!(v >> 16, 0x16a0 | 0x170d | 0x170e | 0x166e | 0x167e | 0x16fe | 0x167f | 0x1694 | 0x16b2 | 0x16b6))
    }

    pub fn velocidades(&self) -> u32 {
        use controlador::familias::red::velocidades::{G1, M10, M100};
        match self.medio {
            Medio::Cobre if self.gigabit() => M10 | M100 | G1,
            Medio::Cobre => M10 | M100,
            _ => G1,
        }
    }

    /// La segmentación que de verdad se puede usar: la de firmware pide su
    /// programa y el procesador que la gestión ASF tiene ocupado.
    pub fn tso(&self) -> Option<Tso> {
        match self.a.chip.tso() {
            Some(Tso::Firmware) if self.gestion.asf || self.programa_tso.is_none() => None,
            t => t,
        }
    }

    pub fn colas_envio(&self) -> u16 {
        self.envios as u16
    }

    /// Lee el programa de segmentación si el chip lo necesita. Sin él se sigue
    /// sin segmentación, y queda dicho.
    fn leer_programa_tso(&mut self) {
        let c = self.a.chip;
        if c.tso() != Some(Tso::Firmware) || self.gestion.asf || self.programa_tso.is_some() {
            return;
        }
        let nombre = if c.asic == Asic::A5705 { "tigon/tg3_tso5.bin" } else { "tigon/tg3_tso.bin" };
        match self.firmware.leer(nombre) {
            Ok(i) if chip::programa_tso(&i).is_some() => self.programa_tso = Some(i),
            Ok(i) => self.diario.avisar(format!("{}: {} bytes que no cuadran con su cabecera", nombre, i.len())),
            Err(f) => self.diario.avisar(format!("sin segmentación: {}", f)),
        }
    }

    pub fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if self.ausente || self.suspendido {
            return None;
        }
        if self.a.regs.ausente(MAC_MODE) && self.a.config_leer(0).is_ok_and(|v| v == u32::MAX) {
            self.ausente = true;
            self.enlace = Enlace::default();
            return Some(EstadoEnlace::default());
        }
        self.a.ape_latido();
        if self.gestion.asf && self.a.ape.is_none() {
            // Para que la gestión sepa que el controlador sigue.
            chip::aviso_fw(&self.a, 0xe, Some(5));
        }
        self.acumular();
        // Envíos parados: con enlace, cinco segundos sin avanzar es un cuelgue.
        let (pendientes, avanzo) = match &mut self.anillos {
            Some(an) => {
                let n: usize = (0..an.envios.len()).map(|q| an.enviado(q)).sum();
                (an.en_vuelo(), n != 0)
            }
            None => (0, false),
        };
        self.atascado = if pendientes != 0 && !avanzo && self.enlace.estado.arriba { self.atascado + 1 } else { 0 };
        if self.atascado >= 5 {
            self.reinicios += 1;
            self.cuentas.tx_errores += pendientes as u64;
            self.diario.avisar(format!(
                "envío colgado con {} descriptores (estado {:#x}, DMA {:#x}/{:#x}): se reinicia el chip",
                pendientes,
                self.a.leer(MAC_STATUS),
                self.a.leer(0x4804),
                self.a.leer(0x4c04)
            ));
            if let Err(f) = self.arrancar() {
                self.diario.avisar(format!("no se pudo reiniciar: {}", f));
                self.ausente = true;
            }
            return Some(self.enlace.estado);
        }
        let ahora = phy::leer(&self.a, self.medio);
        let antes = self.enlace;
        if ahora.estado == antes.estado && ahora.pausa_rx == antes.pausa_rx && ahora.pausa_tx == antes.pausa_tx {
            return None;
        }
        self.enlace = ahora;
        phy::aplicar(&self.a, self.medio, ahora, &mut self.rx_modo, &mut self.tx_modo);
        (ahora.estado != antes.estado).then_some(ahora.estado)
    }

    fn acumular(&mut self) {
        // Antes del 5705 los contadores van en el bloque de estadísticas.
        if !self.a.chip.g5705() {
            return;
        }
        for (suma, r) in self.chip_cuentas.iter_mut().zip(REGISTROS_CHIP) {
            *suma = suma.saturating_add(u64::from(self.a.leer(r)));
        }
    }

    pub fn atender(&mut self, numero: u32) -> Novedades {
        let mut novedades = Novedades::default();
        let Some(vectores) = &self.vectores else { return novedades };
        let v = numero as usize;
        if self.ausente || self.suspendido || v >= vectores.cantidad() as usize {
            return novedades;
        }
        self.cuentas.interrupciones += 1;
        let varias = vectores.cantidad() > 1;
        let etiquetado = self.etiquetado();
        // Callar el vector mientras se atiende.
        self.a.buzon(MBOX_INT + 8 * v, 1);
        let Some(an) = &mut self.anillos else { return novedades };
        let marca = an.marca(v);
        let estado = an.estado(v);
        an.visto(v);
        dma::barrera();
        let mut mas = false;
        if an.envios.len() == 1 {
            if v == 0 {
                an.enviado(0);
            }
        } else if let Some(q) = v.checked_sub(1) {
            an.enviado(q);
        }
        let cola = if varias { v.checked_sub(1) } else { Some(0) };
        if let Some(cola) = cola {
            let r = an.recoger(cola, v, MAX_TRAMAS, &mut novedades.tramas);
            mas = an.pendiente(cola, v);
            self.cuentas.rx_bytes += r.bytes;
            self.cuentas.rx_errores += r.errores;
            self.cuentas.rx_tramas += novedades.tramas.len() as u64;
            dma::publicar();
            if r.normales {
                self.a.buzon(MBOX_STD_PROD, an.normal.prod as u32);
            }
            if r.grandes
                && let Some(g) = &an.grande
            {
                self.a.buzon(MBOX_JMB_PROD, g.prod as u32);
            }
            if let Some(c) = an.consumidor.get(cola) {
                self.a.buzon(MBOX_RET_CONS + 8 * v, *c as u32);
            }
        }
        if let Some(permitidas) = &self.vlan {
            novedades.tramas.retain(|t| t.vlan.is_none_or(|e| permitidas.contains(&(e & 0xfff))));
        }
        self.a.buzon(MBOX_INT + 8 * v, if etiquetado { marca << 24 } else { 0 });
        if let Some(vectores) = &self.vectores
            && let Err(f) = vectores.confirmar(numero)
        {
            self.diario.avisar(format!("{}", f));
        }
        if mas {
            let _ = self.avisos.avisar(numero, [0; 4]);
        }
        if estado & 2 != 0 {
            novedades.enlace = self.revisar_enlace();
        }
        novedades
    }

    pub fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        if self.suspendido {
            return Err(ErrorTx::Suspendido);
        }
        let c = self.a.chip;
        let largo = envio.datos.len();
        let etiqueta = envio.vlan.is_none() && envio.datos.get(12..14) == Some(&[0x81, 0]);
        let tope = usize::from(self.mtu) + 14 + if etiqueta { 4 } else { 0 };
        let cola = usize::from(envio.cola);
        if cola >= self.envios {
            return Err(ErrorTx::NoSoportado);
        }
        let tso = self.tso();
        if largo < 14 || (envio.segmentar.is_none() && largo > tope) || largo > 0xffff {
            return Err(ErrorTx::Medida);
        }
        let mut d = Descriptor { banderas: 0, mss: 0, vlan: 0 };
        if let Some(v) = envio.vlan {
            d.banderas |= 0x0040;
            d.vlan = v;
        }
        let mut copia: Option<Vec<u8>> = None;
        if let Some(mss) = envio.segmentar {
            let (Some(tso), Some(suma)) = (tso, envio.suma) else { return Err(ErrorTx::NoSoportado) };
            let t = comun::Tcp::leer(envio.datos, &suma).ok_or(ErrorTx::NoSoportado)?;
            let cab = t.cabeceras();
            if mss == 0 || mss > 0x3fff || cab % 4 != 0 {
                return Err(ErrorTx::NoSoportado);
            }
            // El campo del largo de cabeceras llega hasta aquí en cada formato.
            // Los que cuentan opciones solo hacen IPv4, y salvo el 5750 desde
            // el C2 se cuelgan con cabeceras de más de 80 bytes.
            let cabe = match tso {
                Tso::Dos => cab <= 124,
                Tso::Tres => cab <= 0x3fc,
                Tso::Uno | Tso::Firmware => {
                    let sin_fallo = c.asic == Asic::A5750 && c.rev >= 0x4202;
                    !suma.ipv6
                        && (40..=100).contains(&cab)
                        && (sin_fallo || comun::Tcp::ETHERNET + cab <= 80)
                        && (c.asic != Asic::A5705 && tso == Tso::Firmware || mss <= 0x7ff)
                }
            };
            if !cabe {
                return Err(ErrorTx::NoSoportado);
            }
            let mut trama = envio.datos.to_vec();
            // El firmware parte de la suma de la seudocabecera sin el largo.
            let sin_largo = if tso == Tso::Firmware { seudocabecera(&trama) } else { 0 };
            t.preparar(&mut trama, mss, sin_largo);
            copia = Some(trama);
            d.banderas |= 0x0100 | 0x0200;
            let cab = cab as u32;
            // Las palabras de opciones de IPv4 y TCP sobre las cabeceras fijas.
            let opciones = (cab.saturating_sub(40) / 4) as u16;
            d.mss = match tso {
                Tso::Firmware => {
                    d.banderas |= 0x0001;
                    if c.asic == Asic::A5705 {
                        mss | opciones << 11
                    } else {
                        d.banderas |= u32::from(opciones) << 12;
                        mss
                    }
                }
                Tso::Uno => mss | opciones << 11,
                Tso::Dos => mss | (cab << 9) as u16,
                Tso::Tres => {
                    d.banderas |= cab & 0x10 | (cab & 0x3e0) << 5;
                    mss | ((cab & 0xc) << 12) as u16
                }
            };
        } else if let Some(s) = envio.suma {
            // El chip busca solo las cabeceras; la seudocabecera ya viene.
            if c.asic == Asic::A5700 || s.ipv6 && !c.g5755() {
                return Err(ErrorTx::NoSoportado);
            }
            d.banderas |= 0x0001;
        }
        // Marca de trama grande.
        if c.g57765() && c.rev != 0x0571_9000 && envio.segmentar.is_none() && largo > 1518 {
            d.banderas |= 0x0008;
        }
        let datos = copia.as_deref().unwrap_or(envio.datos);
        let Some(an) = &mut self.anillos else { return Err(ErrorTx::Suspendido) };
        let hacen_falta = Anillos::descriptores(datos.len());
        if an.envios.get(cola).is_none_or(|q| q.indices.libres() < hacen_falta) {
            an.enviado(cola);
        }
        let varias = an.envios.len();
        let Some(q) = an.envios.get_mut(cola) else { return Err(ErrorTx::NoSoportado) };
        if q.indices.libres() < hacen_falta {
            return Err(ErrorTx::ColaLlena);
        }
        ColaEnvio::poner(q, datos, &d);
        dma::publicar();
        self.a.buzon(buzon_de_envio(varias, cola), q.indices.cabeza() as u32);
        self.cuentas.tx_tramas += 1;
        self.cuentas.tx_bytes += datos.len() as u64;
        Ok(())
    }

    pub fn contadores(&self) -> Contadores {
        let mut c = self.cuentas.clone();
        c.otros = NOMBRES_CHIP.iter().zip(self.chip_cuentas).map(|(n, v)| (String::from(*n), v)).collect();
        c.otros.push((String::from("reinicios"), u64::from(self.reinicios)));
        c.rx_errores = c.rx_errores.saturating_add(self.chip_cuentas[1]).saturating_add(self.chip_cuentas[2]);
        // Tramas que no encontraron búfer (contador de descartes del chip).
        c.rx_perdidas = u64::from(self.a.leer(0x2250));
        c
    }

    pub fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        if self.medio != Medio::Cobre || que.enlace {
            return Err(Fallo::no_soportado("despertar así con este chip"));
        }
        if que.magico && Capacidades::de(&self.a.aparato).buscar(0x01)?.is_none() {
            return Err(Fallo::no_soportado("despertar al equipo sin la capacidad de energía PCI"));
        }
        self.despertar = que;
        Ok(())
    }

    /// Prepara el PHY y el MAC para reconocer el paquete mágico.
    fn armar_despertar(&mut self) -> Result<(), Fallo> {
        phy::negociar(
            &self.a,
            self.medio,
            Negociar::Solo(controlador::familias::red::velocidades::M10 | controlador::familias::red::velocidades::M100),
            false,
        );
        self.a.sram_escribir(SRAM_WOL, WOL_MAGICO);
        self.a.fijar(MAC_MODE, MODE_PORT_MII | MODE_MAGIC_PKT | MODE_ACPI | MODE_LINK_POLARITY, 100);
        self.a.fijar(MAC_RX_MODE, RX_MODE_ENABLE, 10);
        let caps = Capacidades::de(&self.a.aparato);
        if let Some(c) = caps.buscar(0x01)? {
            // PME permitido y su estado borrado.
            caps.escribir16(c + 4, caps.leer16(c + 4)? | 0x8100)?;
        }
        Ok(())
    }

    pub fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if self.ausente {
            return notas;
        }
        chip::avisar_antes(&self.a, self.gestion, DRV_SUSPEND);
        self.quieto();
        self.suspendido = true;
        let _ = self.a.aparato.bus_maestro(false);
        notas.push(String::from("interrupciones y DMA apagados"));
        if self.despertar.magico {
            match self.armar_despertar() {
                Ok(()) => notas.push(String::from("preparado para despertar con el paquete mágico")),
                Err(f) => notas.push(format!("sin despertar por red: {}", f)),
            }
        }
        notas
    }

    pub fn reanudar(&mut self) -> Result<usize, Fallo> {
        if self.a.config_leer(0)? == u32::MAX {
            self.ausente = true;
            return Err(Fallo::ausente("reanudar"));
        }
        Capacidades::de(&self.a.aparato).despertar()?;
        let perdidas = self.anillos.as_ref().map_or(0, |a| a.en_vuelo());
        self.suspendido = false;
        self.arrancar()?;
        Ok(perdidas)
    }

    /// Al soltar el controlador.
    pub fn apagar(&mut self) {
        if self.ausente {
            let _ = self.a.aparato.bus_maestro(false);
            return;
        }
        chip::avisar_antes(&self.a, self.gestion, DRV_UNLOAD);
        self.quieto();
        if let Err(f) = chip::reiniciar(&self.a, self.medio == Medio::Fibra) {
            self.diario.avisar(format!("al soltarlo: {}", f));
        }
        if self.gestion.asf {
            self.a.sram_escribir(SRAM_FW_DRV_STATE, 0x8000_0002);
        }
        self.a.ape_estado(false);
        let _ = self.a.aparato.bus_maestro(false);
    }

    pub fn describir(&self) -> String {
        let c = self.a.chip;
        let mut s = format!(
            "{} rev {:#x}, función {}, {}\n{}\n",
            c.nombre(),
            c.rev,
            self.a.funcion,
            match self.medio {
                Medio::Cobre => format!("cobre (PHY {:#010x} en {})", self.phy_id, self.a.phy_dir),
                Medio::SerdesMii => format!("SerDes 1000BASE-X en {}", self.a.phy_dir),
                Medio::Fibra => String::from("fibra TBI"),
            },
            self.enlace.estado.texto()
        );
        s.push_str(&format!(
            "gestión: ASF {}, APE {}; firmware de arranque {}\n",
            self.gestion.asf,
            self.a.ape_presente(),
            if self.gestion.arranque { "contestó" } else { "no contestó" }
        ));
        if !self.ausente && !self.suspendido {
            s.push_str(&format!(
                "MAC_MODE {:#010x} MAC_STATUS {:#010x} RDMAC {:#010x} WDMAC {:#010x} HOSTCC {:#010x}\n",
                self.a.leer(MAC_MODE),
                self.a.leer(MAC_STATUS),
                self.a.leer(RDMAC_MODE),
                self.a.leer(WDMAC_MODE),
                self.a.leer(HOSTCC_MODE)
            ));
        }
        if let Some(v) = &self.vectores {
            s.push_str(&format!("interrupción {} ({} vectores)\n", v.nombre(), v.cantidad()));
        }
        s
    }
}

/// El buzón del productor de cada anillo de envío. Con varios, el chip los
/// intercala en las dos mitades de cada par de 64 bits.
fn buzon_de_envio(anillos: usize, cola: usize) -> usize {
    if anillos > 1 { [MBOX_TX_PROD, 0x2fc, 0x308, 0x304].get(cola).copied().unwrap_or(MBOX_TX_PROD) } else { MBOX_TX_PROD }
}

/// La suma en complemento a uno de direcciones y protocolo TCP de una trama
/// IPv4 sin etiqueta.
fn seudocabecera(trama: &[u8]) -> u16 {
    let desde = comun::Tcp::ETHERNET + 12;
    let mut s: u32 = 6;
    for p in trama.get(desde..desde + 8).unwrap_or(&[]).chunks_exact(2) {
        s += u32::from(u16::from_be_bytes([p[0], p[1]]));
    }
    s = (s & 0xffff) + (s >> 16);
    ((s & 0xffff) + (s >> 16)) as u16
}
