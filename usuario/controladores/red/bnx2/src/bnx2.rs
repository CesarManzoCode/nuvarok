//! El chip: arranque, anillos, envío y recepción, enlace, sueño y despertar.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::ModoInterrupcion;
use comun_broadcom as comun;
use controlador::familias::red::{
    Contadores, Despertar, Envio, ErrorTx, EstadoEnlace, Filtro, Negociar, Novedades, velocidades,
};
use controlador::pci::dma::{self, Coherente};
use controlador::pci::{Capacidades, Dma, Vectores};
use controlador::modulo::Diario;
use controlador::{Avisos, Con, Fallo, espera};

use crate::acceso::Acceso;
use crate::anillos::{Envios, Recepcion, UTILES, corregido};
use crate::carga::Microcodigo;
use crate::phy::{Enlace, Phy};
use crate::regs::*;

pub const MTU_GRANDE: u16 = 9000;
/// Posiciones de direcciones propias además de la principal: la 4 a la 7.
const OTRAS: usize = 4;
const MAX_COLAS: u32 = 4;
/// Tamaño del bloque de estado: nueve vectores de 128 bytes.
const ESTADO: usize = 9 * 128;

pub struct Bnx2 {
    pub a: Acceso,
    dma: Dma,
    avisos: Avisos,
    pub diario: Diario,
    microcodigo: Microcodigo,
    pub phy: Phy,
    vectores: Option<Vectores>,
    estado: Coherente,
    estadisticas: Coherente,
    /// Las páginas de contexto que el 5709 guarda en memoria del equipo.
    contextos: Vec<Coherente>,
    recepcion: Vec<Recepcion>,
    envios: Option<Envios>,
    pub mac: [u8; 6],
    pub mtu: u16,
    pub enlace: Enlace,
    rx_modo: u32,
    orden_hc: u32,
    filtro: Filtro,
    vlan: Option<Vec<u16>>,
    despertar: Despertar,
    pub puede_despertar: bool,
    pub ausente: bool,
    suspendido: bool,
    atascado: u32,
    reinicios: u64,
    cuentas: Contadores,
    /// Lo que contó el chip antes del último reinicio.
    anteriores: [u64; 8],
}

impl Bnx2 {
    pub fn nuevo(a: Acceso, dma: Dma, avisos: Avisos, diario: Diario, microcodigo: Microcodigo, phy: Phy) -> Result<Bnx2, Fallo> {
        let estado = dma.coherente(ESTADO).con("el bloque de estado")?;
        let estadisticas = dma.coherente(4096).con("el bloque de estadísticas")?;
        let mut contextos = Vec::new();
        if a.es_5709() {
            for _ in 0..2 {
                contextos.push(dma.coherente(4096).con("las páginas de contexto")?);
            }
        }
        Ok(Bnx2 {
            a,
            dma,
            avisos,
            diario,
            microcodigo,
            phy,
            vectores: None,
            estado,
            estadisticas,
            contextos,
            recepcion: Vec::new(),
            envios: None,
            mac: [0; 6],
            mtu: 1500,
            enlace: Enlace::default(),
            rx_modo: RX_MODE_SORT,
            orden_hc: 0,
            filtro: Filtro { grupos: Vec::new(), todos_los_grupos: true, direcciones: Vec::new(), promiscuo: false },
            vlan: None,
            despertar: Despertar { magico: false, enlace: false },
            puede_despertar: false,
            ausente: false,
            suspendido: false,
            atascado: 0,
            reinicios: 0,
            cuentas: Contadores::default(),
            anteriores: [0; 8],
        })
    }

    /// Lo que se lee una vez de la memoria compartida.
    pub fn identificar(&mut self) -> Result<(), Fallo> {
        let firma = self.a.ind_leer(SHM_HDR_SIGNATURE);
        self.a.funcion = self.a.ind_leer(MCP_TOE_ID) >> 31;
        self.a.shmem = if firma & 0xffff_0000 == 0x5353_0000 {
            self.a.ind_leer(SHM_HDR_SIGNATURE + 4 + self.a.funcion * 4)
        } else {
            SHMEM_FIJA
        };
        let info = self.a.shm_leer(DEV_INFO_SIGNATURE);
        if info & 0xffff_ff00 != 0x4456_4900 {
            return Err(Fallo::protocolo(format!(
                "sin la información de la tarjeta en la memoria del firmware: {:#010x} en {:#x}",
                info, self.a.shmem
            )));
        }
        let bc = self.a.shm_leer(DEV_INFO_BC_REV);
        self.diario.anotar(format!("firmware de arranque {}.{}.{}", bc >> 24, (bc >> 16) & 0xff, (bc >> 8) & 0xff));
        let mac = comun::mac_de_registros(self.a.shm_leer(MAC_UPPER), self.a.shm_leer(MAC_LOWER));
        self.mac = if comun::mac_valida(&mac) {
            mac
        } else {
            self.diario.avisar("la tarjeta no trae dirección válida: se usa una local al azar");
            comun::mac_al_azar()
        };
        // El SerDes del 5709 se sabe por el encapsulado o sus resistencias.
        if self.a.es_5709() {
            let v = self.a.leer(DUAL_MEDIA_CTRL);
            let cinta = if v & (1 << 25) != 0 { (v >> 21) & 7 } else { (v >> 8) & 7 };
            self.phy.serdes = match v & 0xff {
                3 => false,
                12 => true,
                _ if self.a.funcion == 0 => matches!(cinta, 4..=6),
                _ => matches!(cinta, 1 | 2 | 4),
            };
        } else {
            self.phy.serdes = self.a.id & 1 != 0;
        }
        let hw = self.a.shm_leer(SHARED_HW_CFG);
        self.phy.direccion = 1;
        if self.phy.serdes && self.a.chip() != 0x5706 {
            self.phy.direccion = 2;
            self.phy.capaz_2g5 = hw & HW_CFG_PHY_2_5G != 0;
        }
        let capacidad = self.a.shm_leer(FW_CAP_MB);
        if self.phy.serdes && capacidad & 0xffff_0000 == 0xaa55_0000 && capacidad & 1 != 0 {
            self.diario.avisar("este equipo tiene el PHY remoto, que maneja el firmware: no está soportado");
        }
        // Despertar: el 5708 no puede; hace falta corriente auxiliar.
        self.puede_despertar = self.a.chip() != 0x5708
            && self.a.leer(PCI_CONFIG_3) & (1 << 30) != 0
            && (!self.phy.serdes || hw & HW_CFG_LINK_ON_VAUX != 0);
        self.despertar.magico = self.puede_despertar && self.a.shm_leer(PORT_FEATURE) & FEATURE_WOL != 0;
        Ok(())
    }

    fn msix(&self) -> bool {
        self.vectores.as_ref().is_some_and(|v| v.modo() == ModoInterrupcion::MsiX)
    }

    /// El vector se calla solo al avisar y se abre al confirmar el índice.
    fn un_disparo(&self) -> bool {
        self.msix() || self.a.es_5709() && self.vectores.as_ref().is_some_and(|v| v.modo() == ModoInterrupcion::Msi)
    }

    fn pedir_vectores(&mut self) -> Result<(), Fallo> {
        if self.vectores.is_some() {
            return Ok(());
        }
        let con_msix = self.a.es_5709() && self.a.rev() != 0;
        if con_msix {
            // La tabla de MSI-X vive en el chip y hay que abrirle ventanas.
            self.a.escribir(PCI_MSIX_CONTROL, 9 - 1);
            self.a.escribir(PCI_MSIX_TBL_OFF_BIR, 0xc000);
            self.a.escribir(PCI_MSIX_PBA_OFF_BIT, 0xe000);
            self.a.leer(PCI_MSIX_CONTROL);
            self.ventanas_msix();
        }
        let modos: &[ModoInterrupcion] = if con_msix {
            &[ModoInterrupcion::MsiX, ModoInterrupcion::Msi, ModoInterrupcion::Linea]
        } else if self.a.id_rev() == 0x5706_0010 {
            &[ModoInterrupcion::Linea]
        } else {
            &[ModoInterrupcion::Msi, ModoInterrupcion::Linea]
        };
        let quiere = if con_msix { MAX_COLAS } else { 1 };
        self.vectores = Some(Vectores::pedir_de(&self.a.aparato, &self.avisos, 0, quiere, 1, modos)?);
        Ok(())
    }

    fn ventanas_msix(&self) {
        self.a.escribir(PCI_GRC_WINDOW_ADDR, 1 << 31);
        self.a.escribir(PCI_GRC_WINDOW2_ADDR, 0x31_8000);
        self.a.escribir(PCI_GRC_WINDOW3_ADDR, 0x31_c000);
    }

    fn colas(&self) -> usize {
        match &self.vectores {
            Some(v) if v.modo() == ModoInterrupcion::MsiX => (v.cantidad().clamp(1, MAX_COLAS)) as usize,
            _ => 1,
        }
    }

    pub fn colas_recepcion(&self) -> u16 {
        self.colas() as u16
    }

    fn callar(&self) {
        for v in 0..self.colas() as u32 {
            self.a.escribir(INT_ACK_CMD, v << 24 | INT_ACK_MASK);
        }
    }

    fn reiniciar_chip(&mut self, codigo: u32) -> Result<(), Fallo> {
        // Que no quede DMA en vuelo.
        if self.a.es_5709() {
            let v = self.a.leer(NEW_CORE_CTL);
            self.a.escribir(NEW_CORE_CTL, v & !NEW_CORE_CTL_DMA);
            if !espera::hasta(100_000, || self.a.leer(DEVICE_CONTROL) & DEVICE_STATUS_PENDIENTE == 0) {
                self.diario.avisar("quedan transacciones PCIe pendientes antes del reinicio");
            }
        } else {
            self.a.escribir(ENABLE_CLR, ENABLE_TX_DMA | ENABLE_DMA_ENGINE | ENABLE_RX_DMA | ENABLE_HOST_COALESCE);
            self.a.leer(ENABLE_CLR);
            espera::pausa_us(5);
        }
        self.a.avisar_firmware(MSG_WAIT0 | codigo)?;
        self.a.shm_escribir(DRV_RESET_SIGNATURE, DRV_RESET_MAGIC);
        let base = MISC_CONFIG_WINDOW | MISC_CONFIG_WORD_SWAP;
        if self.a.es_5709() {
            self.a.escribir(MISC_COMMAND, MISC_COMMAND_SW_RESET);
            self.a.leer(MISC_COMMAND);
            espera::pausa_us(5);
            self.a.escribir(MISC_CONFIG, base);
        } else {
            self.a.escribir(MISC_CONFIG, base | MISC_CONFIG_RST_REQ);
            if matches!(self.a.id_rev(), 0x5706_0000 | 0x5706_0010) {
                espera::pausa_ms(20);
            }
            espera::exigir("el reinicio del núcleo", 200, || {
                self.a.leer(MISC_CONFIG) & (MISC_CONFIG_RST_REQ | MISC_CONFIG_RST_BSY) == 0
            })?;
        }
        let orden = self.a.leer(PCI_SWAP_DIAG0);
        if orden != 0x0102_0304 {
            return Err(Fallo::protocolo(format!("el chip no quedó en el orden de bytes esperado: {:#010x}", orden)));
        }
        self.a.avisar_firmware(MSG_WAIT1 | codigo)?;
        let capacidad = self.a.shm_leer(FW_CAP_MB);
        if capacidad & 0xffff_0000 == 0xaa55_0000 && capacidad & 8 != 0 {
            self.a.shm_escribir(DRV_ACK_CAP_MB, 0x3545_0000 | 8);
        }
        if self.msix() {
            self.ventanas_msix();
            self.a.escribir(ECO_HW_CTL, 1);
        }
        Ok(())
    }

    fn iniciar_contextos(&mut self) -> Result<(), Fallo> {
        if self.a.es_5709() {
            self.a.escribir(CTX_COMMAND, 1 | 1 << 13 | 1 << 12 | (12 - 8) << 16);
            espera::exigir("la memoria de contexto", 100, || self.a.leer(CTX_COMMAND) & (1 << 13) == 0)?;
            for (i, p) in self.contextos.iter().enumerate() {
                p.poner_cero(0, 4096);
                self.a.escribir(CTX_HOST_PAGE_DATA0, p.bus() as u32 | 1);
                self.a.escribir(CTX_HOST_PAGE_DATA1, (p.bus() >> 32) as u32);
                self.a.escribir(CTX_HOST_PAGE_CTRL, i as u32 | ESCRIBIENDO);
                espera::exigir("una página de contexto", 100, || self.a.leer(CTX_HOST_PAGE_CTRL) & ESCRIBIENDO == 0)?;
            }
        } else {
            for cid in (0..96u32).rev() {
                for i in 0..2u32 {
                    let dir = (cid << 7) + i * 64;
                    self.a.escribir(CTX_VIRT_ADDR, dir);
                    self.a.escribir(CTX_PAGE_TBL, dir);
                    for d in (0..64).step_by(4) {
                        self.a.escribir(CTX_DATA_ADR, dir + d);
                        self.a.escribir(CTX_DATA, 0);
                    }
                }
            }
        }
        Ok(())
    }

    fn programar_mac(&self, posicion: usize, mac: &[u8; 6]) {
        let (alto, bajo) = comun::mac_a_registros(mac);
        self.a.escribir(EMAC_MAC_MATCH0 + posicion * 8, alto);
        self.a.escribir(EMAC_MAC_MATCH0 + posicion * 8 + 4, bajo);
    }

    fn iniciar_chip(&mut self) -> Result<(), Fallo> {
        self.callar();
        // Intercambios de bytes, cinco canales de lectura y tres de escritura.
        let mut dmac = 1 | 1 << 1 | 1 << 5 | 1 << 11 | 5 << 12 | 3 << 16 | 2 << 20;
        let pcix = !self.a.es_5709() && self.a.leer(MISC_STATUS) & MISC_STATUS_PCIX != 0;
        if self.a.chip() == 0x5706 && !pcix {
            dmac |= 1 << 10;
        }
        self.a.escribir(DMA_CONFIG, dmac);
        if pcix {
            let caps = Capacidades::de(&self.a.aparato);
            if let Some(c) = caps.buscar(0x07)? {
                // Sin orden relajado.
                caps.escribir16(c + 2, caps.leer16(c + 2)? & !0x2)?;
            }
        }
        self.a.escribir(ENABLE_SET, ENABLE_HOST_COALESCE | ENABLE_RX_V2P | ENABLE_CONTEXT);
        self.iniciar_contextos()?;
        self.microcodigo.cargar(&self.a)?;
        self.programar_mac(0, &self.mac);
        // Bloque de 256 bytes en la ventana del núcleo.
        let mut mq = self.a.leer(MQ_CONFIG) & !MQ_CONFIG_BYP_BLK;
        if self.a.es_5709() {
            mq |= MQ_CONFIG_BIN_MODE;
            if self.a.rev() == 0 {
                mq |= MQ_CONFIG_HALT_DIS;
            }
        }
        self.a.escribir(MQ_CONFIG, mq);
        let ventana = 0x10000 + 0x4000 * 256;
        self.a.escribir(MQ_KNL_BYP_WIND_START, ventana);
        self.a.escribir(MQ_KNL_WIND_END, ventana);
        self.a.escribir(RV2P_CONFIG, (12 - 8) << 24);
        let tbdr = self.a.leer(TBDR_CONFIG) & !(0xf << 24);
        self.a.escribir(TBDR_CONFIG, tbdr | (12 - 8) << 24 | 0x40);
        let m = &self.mac;
        let semilla = u32::from(m[0]) + (u32::from(m[1]) << 8) + (u32::from(m[2]) << 16) + u32::from(m[3])
            + (u32::from(m[4]) << 8) + (u32::from(m[5]) << 16);
        self.a.escribir(EMAC_BACKOFF_SEED, semilla);
        let largo = u32::from(self.mtu) + 18;
        self.a.escribir(EMAC_RX_MTU_SIZE, if largo > 1518 { largo | EMAC_RX_MTU_JUMBO } else { largo });
        // Umbrales de los búferes internos según el MTU.
        let e = u32::from(self.mtu.max(1500)) - 1500;
        self.a.ind_escribir(RBUF_CONFIG, (e * 31 / 1000 + 54) | (e * 39 / 1000 + 66) << 16);
        self.a.ind_escribir(RBUF_CONFIG2, (e * 4 / 1000 + 5) | (e * 2 / 100 + 30) << 16);
        self.a.ind_escribir(RBUF_CONFIG3, (e * 12 / 1000 + 18) | (e * 2 / 100 + 30) << 16);
        self.estado.poner_cero(0, ESTADO);
        self.estadisticas.poner_cero(0, 4096);
        self.a.escribir(EMAC_ATTENTION_ENA, EMAC_ATTENTION_LINK);
        self.a.escribir(HC_STATUS_ADDR_L, self.estado.bus() as u32);
        self.a.escribir(HC_STATUS_ADDR_H, (self.estado.bus() >> 32) as u32);
        self.a.escribir(HC_STATS_ADDR_L, self.estadisticas.bus() as u32);
        self.a.escribir(HC_STATS_ADDR_H, (self.estadisticas.bus() >> 32) as u32);
        // Agrupado de interrupciones: tramas y microsegundos.
        self.a.escribir(HC_TX_TRIP, 2 << 16 | 20);
        self.a.escribir(HC_RX_TRIP, 2 << 16 | 12);
        self.a.escribir(HC_COMP_TRIP, 0);
        self.a.escribir(HC_TX_TICKS, 18 << 16 | 80);
        self.a.escribir(HC_RX_TICKS, 18 << 16 | 18);
        self.a.escribir(HC_COM_TICKS, 0);
        self.a.escribir(HC_CMD_TICKS, 0);
        // En PCI-X las estadísticas se piden a mano cada segundo.
        self.a.escribir(HC_STATS_TICKS, if self.a.es_5709() { 1_000_000 & 0x00ff_ff00 } else { 0 });
        self.a.escribir(HC_STAT_COLLECT_TICKS, 0xbb8);
        let mut hc = HC_CFG_COLLECT;
        if self.a.id_rev() != 0x5706_0010 {
            hc |= HC_CFG_RX_TMR | HC_CFG_TX_TMR;
        }
        if self.msix() {
            self.a.escribir(HC_MSIX_BIT_VECTOR, 0x1ff);
            hc |= HC_CFG_SB_128;
        }
        if self.un_disparo() {
            hc |= HC_CFG_ONE_SHOT | HC_CFG_INT_PARAM;
        }
        self.a.escribir(HC_CONFIG, hc);
        self.a.ind_escribir(FW_RX_LOW_LATENCY, 1);
        for i in 1..self.colas() {
            let base = HC_SB_CONFIG_1 + (i - 1) * HC_SB_PASO;
            // Modos de temporizador y disparo único.
            self.a.escribir(base, 1 << 2 | 1 << 1 | 1 << 17);
            self.a.escribir(base + HC_SB_TX_TRIP, 2 << 16 | 20);
            self.a.escribir(base + HC_SB_TX_TICKS, 18 << 16 | 80);
            self.a.escribir(base + HC_SB_RX_TRIP, 2 << 16 | 12);
            self.a.escribir(base + HC_SB_RX_TICKS, 18 << 16 | 18);
        }
        self.a.escribir(HC_COMMAND, HC_CLR_STAT);
        self.a.escribir(HC_ATTN_BITS_ENABLE, ATTN_LINK | ATTN_TIMER);
        self.rx_modo = RX_MODE_SORT;
        self.programar_filtro();
        if self.a.es_5709() {
            let v = self.a.leer(NEW_CORE_CTL);
            self.a.escribir(NEW_CORE_CTL, v | NEW_CORE_CTL_DMA);
        }
        self.a.avisar_firmware(MSG_WAIT2 | MSG_RESET)?;
        self.a.escribir(ENABLE_SET, ENABLE_DEFAULT);
        self.a.leer(ENABLE_SET);
        espera::pausa_us(20);
        self.orden_hc = self.a.leer(HC_COMMAND);
        Ok(())
    }

    fn buzon(cid: u32) -> usize {
        0x10000 + cid as usize * 256
    }

    fn cid_recepcion(cola: usize) -> u32 {
        if cola == 0 { CID_RX } else { CID_RSS + cola as u32 - 1 }
    }

    fn tipo_recepcion(&self, cid: u32) {
        let flujo = if self.enlace.pausa_tx { 0xff } else { 0 };
        self.a.ctx_escribir(cid, L2CTX_TYPE, 1 << 28 | 1 << 16 | 0x02 << 8 | flujo);
    }

    fn avisar_recepcion(&self, cola: usize) {
        let Some(r) = self.recepcion.get(cola) else { return };
        let b = Self::buzon(Self::cid_recepcion(cola));
        dma::publicar();
        self.a.regs.escribir16(b + L2CTX_HOST_BDIDX, r.productor);
        self.a.regs.escribir32(b + L2CTX_HOST_BSEQ, r.bytes);
    }

    fn programar_anillos(&mut self) -> Result<(), Fallo> {
        self.envios = None;
        self.recepcion.clear();
        let envios = Envios::nuevos(&self.dma)?;
        self.a.escribir(TSCH_TSS_CFG, 0);
        let base = envios.descriptores.bus();
        let (tipo, orden, alto) = if self.a.es_5709() {
            (L2CTX_TYPE_XI, L2CTX_CMD_TYPE_XI, L2CTX_TBDR_HI_XI)
        } else {
            (L2CTX_TYPE, L2CTX_CMD_TYPE, L2CTX_TBDR_HI)
        };
        self.a.ctx_escribir(CID_TX, tipo, 1 << 28 | 6 << 16);
        self.a.ctx_escribir(CID_TX, orden, 8 << 16);
        self.a.ctx_escribir(CID_TX, alto, (base >> 32) as u32);
        self.a.ctx_escribir(CID_TX, alto + 4, base as u32);
        self.envios = Some(envios);
        self.a.escribir(RLUP_RSS_CONFIG, 0);
        self.a.ind_escribir(RSS_TBL_SZ, 0);
        let colas = self.colas();
        for cola in 0..colas {
            let r = Recepcion::nueva(&self.dma, self.mtu)?;
            let cid = Self::cid_recepcion(cola);
            self.tipo_recepcion(cid);
            if self.a.es_5709() {
                let v = self.a.leer(MQ_MAP_L2_5);
                self.a.escribir(MQ_MAP_L2_5, v | MQ_MAP_L2_5_ARM);
            }
            self.a.ctx_escribir(cid, L2CTX_PG_BUF_SIZE, 0);
            let base = r.descriptores.bus();
            self.a.ctx_escribir(cid, L2CTX_NX_BD_HI, (base >> 32) as u32);
            self.a.ctx_escribir(cid, L2CTX_NX_BD_LO, base as u32);
            self.recepcion.push(r);
            self.avisar_recepcion(cola);
        }
        if colas > 1 {
            // La cola 0 recibe lo que no se reparte; las demás, por el hash.
            let mut tabla = 0u32;
            for i in 0..128u32 {
                tabla |= (i % (colas as u32 - 1)) << ((i % 8) * 4);
                if i % 8 == 7 {
                    self.a.escribir(RLUP_RSS_DATA, tabla);
                    self.a.escribir(
                        RLUP_RSS_COMMAND,
                        (i >> 3) | RSS_COMMAND_WRITE_MASK | RSS_COMMAND_WRITE | RSS_COMMAND_HASH_MASK,
                    );
                    tabla = 0;
                }
            }
            self.a.escribir(RLUP_RSS_CONFIG, RSS_CONFIG_IP);
        }
        Ok(())
    }

    fn acumular(&mut self) {
        let e = &self.estadisticas;
        let par = |i: usize| u64::from(e.leer32(i * 4)) << 32 | u64::from(e.leer32(i * 4 + 4));
        let una = |i: usize| u64::from(e.leer32(i * 4));
        // FCS y alineación; colisiones de sobra; descartes por falta de sitio.
        let v = [
            una(22) + una(23),
            una(57) + una(58),
            una(27) + una(28),
            una(29),
            par(8) + par(10) + par(12),
            par(14) + par(16) + par(18),
            una(48) + una(49),
            una(55) + una(56),
        ];
        for (a, n) in self.anteriores.iter_mut().zip(v) {
            *a = a.saturating_add(n);
        }
    }

    pub fn arrancar(&mut self) -> Result<(), Fallo> {
        let _ = self.a.aparato.bus_maestro(false);
        self.a.escribir(MISC_CONFIG, MISC_CONFIG_WINDOW | MISC_CONFIG_WORD_SWAP);
        self.pedir_vectores()?;
        if self.envios.is_some() {
            self.acumular();
        }
        self.callar();
        self.reiniciar_chip(MSG_RESET).con("el reinicio")?;
        self.a.aparato.bus_maestro(true).map_err(|e| Fallo::sistema("activar el bus maestro", e))?;
        self.iniciar_chip().con("la preparación del chip")?;
        self.enlace = Enlace::default();
        self.programar_anillos()?;
        self.atascado = 0;
        self.phy.iniciar(&self.a, self.mtu > 1500).con("el PHY")?;
        self.phy.aplicar(&self.a, self.enlace, &mut self.rx_modo);
        for v in 0..self.colas() as u32 {
            self.a.escribir(INT_ACK_CMD, v << 24 | INT_ACK_INDEX_VALID | INT_ACK_MASK);
            self.a.escribir(INT_ACK_CMD, v << 24 | INT_ACK_INDEX_VALID);
        }
        self.a.escribir(HC_COMMAND, self.orden_hc | HC_COAL_NOW);
        self.a.latido();
        Ok(())
    }

    fn programar_filtro(&mut self) {
        let f = &self.filtro;
        let mut modo = self.rx_modo & !RX_MODE_PROMISCUO;
        // La posición 0 y la difusión.
        let mut orden = 1 | SORT_BC;
        let promiscuo = f.promiscuo || f.direcciones.len() > OTRAS;
        let mut hash = [0u32; 8];
        if promiscuo {
            modo |= RX_MODE_PROMISCUO;
            orden |= SORT_PROMISCUO | SORT_PROMISCUO_VLAN;
        } else {
            if f.todos_los_grupos {
                hash = [u32::MAX; 8];
                orden |= SORT_MC;
            } else {
                for g in &f.grupos {
                    let bit = comun::crc32(g) & 0xff;
                    if let Some(h) = hash.get_mut((bit >> 5) as usize) {
                        *h |= 1 << (bit & 0x1f);
                    }
                }
                orden |= SORT_MC_HASH;
            }
            for (i, m) in f.direcciones.iter().take(OTRAS).enumerate() {
                self.programar_mac(4 + i, m);
                orden |= 1 << (4 + i);
            }
        }
        for (i, h) in hash.iter().enumerate() {
            self.a.escribir(EMAC_MC_HASH0 + i * 4, *h);
        }
        self.rx_modo = modo;
        self.a.escribir(EMAC_RX_MODE, modo);
        self.a.escribir(RPM_SORT_USER0, 0);
        self.a.escribir(RPM_SORT_USER0, orden);
        self.a.escribir(RPM_SORT_USER0, orden | SORT_ENA);
    }

    fn activo(&self) -> bool {
        !self.ausente && !self.suspendido
    }

    pub fn filtrar(&mut self, filtro: &Filtro) {
        self.filtro = filtro.clone();
        if self.activo() {
            self.programar_filtro();
        }
    }

    pub fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) {
        self.vlan = vlan.map(<[u16]>::to_vec);
    }

    pub fn fijar_mac(&mut self, mac: [u8; 6]) {
        self.mac = mac;
        if self.activo() {
            self.programar_mac(0, &mac);
        }
    }

    pub fn mtu_maximo(&self) -> u16 {
        // En el 5709 A las tramas grandes no sirven.
        if self.a.es_5709() && self.a.rev() == 0 { 1500 } else { MTU_GRANDE }
    }

    pub fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        if mtu > self.mtu_maximo() || mtu < 68 {
            return Err(Fallo::no_soportado(&format!("un MTU de {} con este chip", mtu)));
        }
        self.mtu = mtu;
        if self.activo() {
            self.arrancar()?;
        }
        Ok(())
    }

    pub fn velocidades(&self) -> u32 {
        if self.phy.serdes {
            velocidades::G1 | if self.phy.capaz_2g5 { velocidades::G2_5 } else { 0 }
        } else {
            velocidades::M10 | velocidades::M100 | velocidades::G1
        }
    }

    pub fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        let antes = self.phy.como;
        self.phy.como = como;
        if !self.activo() {
            return Ok(());
        }
        self.phy.negociar(&self.a).inspect_err(|_| self.phy.como = antes)
    }

    pub fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        if que.enlace || que.magico && !self.puede_despertar {
            return Err(Fallo::no_soportado("ese modo de despertar con este chip o esta tarjeta"));
        }
        self.despertar = que;
        Ok(())
    }

    pub fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if !self.activo() {
            return None;
        }
        if self.a.leer(MISC_ID) == u32::MAX {
            self.ausente = true;
            self.enlace = Enlace::default();
            return Some(EstadoEnlace::default());
        }
        self.a.latido();
        if !self.a.es_5709() {
            self.a.escribir(HC_COMMAND, self.orden_hc | HC_STATS_NOW);
        }
        // Envíos parados: con enlace, cinco segundos sin avanzar es un cuelgue.
        let hasta = corregido((self.estado.leer32(8) >> 16) as u16);
        let (pendientes, avanzo) = match &mut self.envios {
            Some(e) => {
                let n = e.liberar(hasta);
                (e.en_uso, n != 0)
            }
            None => (0, false),
        };
        self.atascado = if pendientes != 0 && !avanzo && self.enlace.estado.arriba { self.atascado + 1 } else { 0 };
        if self.atascado >= 5 {
            self.reinicios += 1;
            self.cuentas.tx_errores += pendientes as u64;
            self.diario.avisar(format!(
                "envío colgado con {} descriptores (EMAC {:#010x}, HC {:#010x}): se reinicia el chip",
                pendientes,
                self.a.leer(EMAC_STATUS),
                self.a.leer(HC_COMMAND)
            ));
            if let Err(f) = self.arrancar() {
                self.diario.avisar(format!("no se pudo reiniciar: {}", f));
                self.ausente = true;
            }
            return Some(self.enlace.estado);
        }
        let ahora = match self.phy.enlace(&self.a) {
            Ok(e) => e,
            Err(f) => {
                self.diario.avisar(format!("leyendo el enlace: {}", f));
                return None;
            }
        };
        if ahora == self.enlace {
            return None;
        }
        let antes = self.enlace.estado;
        self.enlace = ahora;
        self.phy.aplicar(&self.a, ahora, &mut self.rx_modo);
        for cola in 0..self.recepcion.len() {
            self.tipo_recepcion(Self::cid_recepcion(cola));
        }
        (ahora.estado != antes).then_some(ahora.estado)
    }

    pub fn atender(&mut self, numero: u32) -> Novedades {
        let mut novedades = Novedades::default();
        let v = numero as usize;
        if !self.activo() || v >= self.colas() {
            return novedades;
        }
        let Some(linea) = self.vectores.as_ref().map(|x| x.es_linea()) else { return novedades };
        self.cuentas.interrupciones += 1;
        let num = if self.msix() { numero << 24 } else { 0 };
        let un_disparo = self.un_disparo();
        if !un_disparo {
            self.a.escribir(INT_ACK_CMD, num | INT_ACK_USE_HC_PARAM | INT_ACK_MASK);
        }
        // El primer vector usa el bloque completo; los demás, uno corto.
        let indice = (self.estado.leer32(if v == 0 { 52 } else { v * 128 + 12 }) >> 16) as u16;
        dma::recoger();
        let atencion = if v == 0 {
            let (ahora, visto) = (self.estado.leer32(0), self.estado.leer32(4));
            if (ahora ^ visto) & ATTN_LINK != 0 {
                let r = if ahora & ATTN_LINK != 0 { STATUS_BIT_SET } else { STATUS_BIT_CLEAR };
                self.a.escribir(r, ATTN_LINK);
                true
            } else {
                false
            }
        } else {
            false
        };
        if v == 0 {
            let hasta = corregido((self.estado.leer32(8) >> 16) as u16);
            if let Some(e) = &mut self.envios {
                e.liberar(hasta);
            }
        }
        let crudo = if v == 0 { (self.estado.leer32(16) >> 16) as u16 } else { self.estado.leer32(v * 128) as u16 };
        if let Some(r) = self.recepcion.get_mut(v) {
            let errores = r.recoger(corregido(crudo), v as u16, &mut novedades.tramas);
            self.cuentas.rx_errores += errores;
            self.cuentas.rx_tramas += novedades.tramas.len() as u64;
            self.cuentas.rx_bytes += novedades.tramas.iter().map(|t| t.datos.len() as u64).sum::<u64>();
        }
        self.avisar_recepcion(v);
        if let Some(permitidas) = &self.vlan {
            novedades.tramas.retain(|t| t.vlan.is_none_or(|e| permitidas.contains(&(e & 0xfff))));
        }
        let ack = num | INT_ACK_INDEX_VALID | u32::from(indice);
        if linea && !un_disparo {
            self.a.escribir(INT_ACK_CMD, ack | INT_ACK_MASK);
        }
        self.a.escribir(INT_ACK_CMD, ack);
        if let Some(vectores) = &self.vectores
            && let Err(f) = vectores.confirmar(numero)
        {
            self.diario.avisar(format!("{}", f));
        }
        if atencion {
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
        let largo = envio.datos.len();
        let etiqueta = envio.vlan.is_none() && envio.datos.get(12..14) == Some(&[0x81, 0]);
        let tope = usize::from(self.mtu) + 14 + if etiqueta { 4 } else { 0 };
        if envio.cola != 0 {
            return Err(ErrorTx::NoSoportado);
        }
        if largo < 14 || (envio.segmentar.is_none() && largo > tope) || largo > 0xffff {
            return Err(ErrorTx::Medida);
        }
        let mut banderas = 0u32;
        let mut mss = 0u16;
        if let Some(v) = envio.vlan {
            banderas |= 1 << 3 | u32::from(v) << 16;
        }
        let mut copia: Option<Vec<u8>> = None;
        if let Some(m) = envio.segmentar {
            let Some(suma) = envio.suma else { return Err(ErrorTx::NoSoportado) };
            let t = comun::Tcp::leer(envio.datos, &suma).ok_or(ErrorTx::NoSoportado)?;
            // Las opciones se dicen en palabras de 32 bits, en cinco bits.
            let opciones = (t.ip.saturating_sub(if t.ipv6 { 40 } else { 20 }) + t.tcp - 20) / 4;
            if m == 0 || m > 0x3fff || opciones > 0x1f || t.ipv6 && t.ip != 40 {
                return Err(ErrorTx::NoSoportado);
            }
            let mut trama = envio.datos.to_vec();
            preparar_tso(&mut trama, &t)?;
            copia = Some(trama);
            banderas |= 1 << 15 | (opciones as u32) << 8;
            if t.ipv6 {
                banderas |= 1 << 13;
            } else {
                banderas |= 1 << 1;
            }
            mss = m;
        } else if envio.suma.is_some() {
            // El chip busca las cabeceras; la seudocabecera ya viene.
            banderas |= 1 << 1;
        }
        let datos = copia.as_deref().unwrap_or(envio.datos);
        let hasta = corregido((self.estado.leer32(8) >> 16) as u16);
        let Some(e) = &mut self.envios else { return Err(ErrorTx::Suspendido) };
        if !e.caben(datos.len()) {
            e.liberar(hasta);
            if !e.caben(datos.len()) {
                return Err(ErrorTx::ColaLlena);
            }
        }
        e.poner(datos, banderas, mss);
        let (productor, bytes) = (e.productor, e.bytes);
        dma::publicar();
        let b = Self::buzon(CID_TX);
        self.a.regs.escribir16(b + L2CTX_TX_HOST_BIDX, productor);
        self.a.regs.escribir32(b + L2CTX_TX_HOST_BSEQ, bytes);
        self.cuentas.tx_tramas += 1;
        self.cuentas.tx_bytes += datos.len() as u64;
        Ok(())
    }

    pub fn contadores(&self) -> Contadores {
        let mut c = self.cuentas.clone();
        let e = &self.estadisticas;
        let una = |i: usize| u64::from(e.leer32(i * 4));
        let a = &self.anteriores;
        c.rx_errores += a[0] + una(22) + una(23);
        c.rx_perdidas = a[1] + una(57) + una(58);
        c.tx_errores += a[2] + una(27) + una(28);
        c.otros.push((String::from("colisiones"), a[3] + una(29)));
        c.otros.push((String::from("tramas de pausa recibidas"), a[6] + una(48) + una(49)));
        c.otros.push((String::from("descartadas por el filtro"), a[7] + una(55) + una(56)));
        if !self.ausente {
            c.otros.push((String::from("descartadas por el firmware"), u64::from(self.a.ind_leer(FW_RX_DROP_COUNT))));
        }
        c.otros.push((String::from("reinicios por cuelgue"), self.reinicios));
        c
    }

    /// Apaga el chip y lo deja como pide el firmware para dormir o soltarlo.
    fn cerrar(&mut self, notas: &mut Vec<String>) {
        self.callar();
        let codigo = if !self.puede_despertar {
            MSG_UNLOAD_LNK_DN
        } else if self.despertar.magico {
            MSG_SUSPEND_WOL
        } else {
            MSG_SUSPEND_NO_WOL
        };
        if let Err(f) = self.reiniciar_chip(codigo) {
            notas.push(format!("al apagar el chip: {}", f));
        }
        let _ = self.a.aparato.bus_maestro(false);
        self.envios = None;
        self.recepcion.clear();
        if self.puede_despertar {
            if let Err(f) = self.preparar_despertar() {
                notas.push(format!("al preparar el despertar: {}", f));
            } else if self.despertar.magico {
                notas.push(String::from("preparado para despertar con el paquete mágico"));
            }
        }
    }

    fn preparar_despertar(&mut self) -> Result<(), Fallo> {
        let mensaje = if self.despertar.magico {
            if !self.phy.serdes {
                // En cobre se baja a 10/100 para gastar menos.
                let antes = self.phy.como;
                self.phy.como = Negociar::Solo(velocidades::M10 | velocidades::M100);
                let r = self.phy.negociar(&self.a);
                self.phy.como = antes;
                r?;
            }
            self.programar_mac(0, &self.mac);
            let mut modo = self.a.leer(EMAC_MODE) & !EMAC_MODE_PORT;
            modo |= EMAC_MODE_MPKT_RCVD | EMAC_MODE_ACPI_RCVD | EMAC_MODE_MPKT;
            modo |= if !self.phy.serdes {
                EMAC_MODE_MII
            } else if self.enlace.estado.velocidad == 2500 {
                EMAC_MODE_GMII | EMAC_MODE_25G
            } else {
                EMAC_MODE_GMII
            };
            self.a.escribir(EMAC_MODE, modo);
            for i in 0..8 {
                self.a.escribir(EMAC_MC_HASH0 + i * 4, u32::MAX);
            }
            self.a.escribir(EMAC_RX_MODE, RX_MODE_SORT);
            let orden = 1 | SORT_BC | SORT_MC;
            self.a.escribir(RPM_SORT_USER0, 0);
            self.a.escribir(RPM_SORT_USER0, orden);
            self.a.escribir(RPM_SORT_USER0, orden | SORT_ENA);
            self.a.escribir(ENABLE_SET, ENABLE_RX_PARSER_MAC | ENABLE_TX_HEADER_Q | ENABLE_EMAC);
            let v = self.a.leer(RPM_CONFIG);
            self.a.escribir(RPM_CONFIG, v & !RPM_CONFIG_ACPI);
            MSG_SUSPEND_WOL
        } else {
            MSG_SUSPEND_NO_WOL
        };
        self.a.avisar_firmware(mensaje | MSG_WAIT3)?;
        if self.despertar.magico {
            let caps = Capacidades::de(&self.a.aparato);
            if let Some(c) = caps.buscar(0x01)? {
                // PME permitido y su estado borrado.
                caps.escribir16(c + 4, caps.leer16(c + 4)? | 0x8100)?;
            }
        }
        Ok(())
    }

    pub fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if !self.activo() {
            return notas;
        }
        self.suspendido = true;
        self.acumular();
        self.cerrar(&mut notas);
        notas.push(String::from("chip apagado, sin interrupciones ni DMA"));
        notas
    }

    pub fn reanudar(&mut self) -> Result<usize, Fallo> {
        if self.a.aparato.config_leer(0, 4).map_err(|e| Fallo::sistema("leer la configuración", e))? == 0xffff_ffff {
            self.ausente = true;
            return Err(Fallo::ausente("reanudar"));
        }
        Capacidades::de(&self.a.aparato).despertar()?;
        let perdidas = self.envios.as_ref().map_or(0, |e| e.en_uso);
        self.a.escribir(MISC_CONFIG, MISC_CONFIG_WINDOW | MISC_CONFIG_WORD_SWAP);
        let v = self.a.leer(EMAC_MODE);
        self.a.escribir(EMAC_MODE, (v | EMAC_MODE_MPKT_RCVD | EMAC_MODE_ACPI_RCVD) & !EMAC_MODE_MPKT);
        self.suspendido = false;
        self.arrancar()?;
        Ok(perdidas)
    }

    pub fn apagar(&mut self) {
        if self.ausente || self.suspendido {
            let _ = self.a.aparato.bus_maestro(false);
            return;
        }
        let mut notas = Vec::new();
        self.cerrar(&mut notas);
        for n in notas {
            self.diario.anotar(n);
        }
    }

    pub fn describir(&self) -> String {
        let mut s = format!(
            "BCM{:x} {}{}, función {}, {}\n{}\n",
            self.a.chip(),
            char::from(b'A' + self.a.rev().min(25) as u8),
            (self.a.id >> 4) & 0xff,
            self.a.funcion,
            if self.phy.serdes {
                format!("SerDes en {}", self.phy.direccion)
            } else {
                format!("cobre (PHY {:#010x})", self.phy.id)
            },
            self.enlace.estado.texto()
        );
        if self.activo() {
            s.push_str(&format!(
                "MISC_ID {:#010x} EMAC_MODE {:#010x} EMAC_STATUS {:#010x} HC {:#010x} shmem {:#x}\n",
                self.a.leer(MISC_ID),
                self.a.leer(EMAC_MODE),
                self.a.leer(EMAC_STATUS),
                self.a.leer(HC_COMMAND),
                self.a.shmem
            ));
        }
        if let Some(v) = &self.vectores {
            s.push_str(&format!("interrupción {} ({} vectores, {} anillos de {})\n", v.nombre(), v.cantidad(), self.colas(), UTILES));
        }
        s
    }
}

/// Deja las cabeceras como las quiere el chip para partir: en IPv4 el largo y
/// la suma IP en cero y la de TCP sin el largo; en IPv6, con el largo entero.
fn preparar_tso(trama: &mut [u8], t: &comun::Tcp) -> Result<(), ErrorTx> {
    let tcp = comun::Tcp::ETHERNET + t.ip;
    let total = trama.len().checked_sub(tcp).ok_or(ErrorTx::Medida)?;
    let (desde, hasta) = if t.ipv6 { (22, 54) } else { (26, 34) };
    let direcciones = trama.get(desde..hasta).ok_or(ErrorTx::Medida)?;
    let mut suma: u32 = direcciones.chunks_exact(2).map(|p| u32::from(u16::from_be_bytes([p[0], p[1]]))).sum();
    suma += 6 + if t.ipv6 { total as u32 } else { 0 };
    while suma > 0xffff {
        suma = (suma & 0xffff) + (suma >> 16);
    }
    if !t.ipv6 {
        trama.get_mut(16..18).ok_or(ErrorTx::Medida)?.fill(0);
        trama.get_mut(24..26).ok_or(ErrorTx::Medida)?.fill(0);
    }
    trama.get_mut(tcp + 16..tcp + 18).ok_or(ErrorTx::Medida)?.copy_from_slice(&(suma as u16).to_be_bytes());
    Ok(())
}
