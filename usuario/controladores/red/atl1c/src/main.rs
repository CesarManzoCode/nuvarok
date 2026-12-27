//! Módulo de los Atheros AR8131/8132/8151/8152 (`atl1c`): un anillo de envío
//! (TPD), uno de búferes libres (RFD) y uno de recibidas (RRD), PHY interno por
//! MDIO y una interrupción MSI o de línea. Fuentes: investigación I-080.

#![no_std]
#![no_main]

extern crate alloc;

mod regs;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::{ModoInterrupcion, Paquete};
use controlador::familias::Comun;
use controlador::familias::red::{
    Capacidades, Contadores, ControladorRed, Despertar, Envio, ErrorTx, EstadoEnlace, Filtro, Negociar, Novedades,
    Reanudacion, Red, Suma, Trama, velocidades,
};
use controlador::modulo::Diario;
use controlador::pci::{Anillo, Capacidades as Pci, Coherente, Dma, Registros, Vectores, dma};
use controlador::{Avisos, Con, Contexto, Fallo, Regla, espera};
use ethernet_comun::mii::{self, Mdio};
use ethernet_comun::{Buferes, Cabeceras, TRAMAS_POR_VUELTA, Vigia, cabeceras, energia, mac};

use regs::*;

const ATHEROS: u16 = 0x1969;

// El `dato` de cada regla.
const L1C: u64 = 0;
const L2C: u64 = 1;
const L2C_B: u64 = 2;
const L2C_B2: u64 = 3;
const L1D: u64 = 4;
const L1D_2: u64 = 5;

controlador::modulo! {
    nombre: "ctl-red-atl1c",
    familia: Red,
    reglas: &[
        Regla::pci(ATHEROS, 0x1063).dato(L1C),
        Regla::pci(ATHEROS, 0x1062).dato(L2C),
        Regla::pci(ATHEROS, 0x2060).dato(L2C_B),
        Regla::pci(ATHEROS, 0x2062).dato(L2C_B2),
        Regla::pci(ATHEROS, 0x1073).dato(L1D),
        Regla::pci(ATHEROS, 0x1083).dato(L1D_2),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const ENVIOS: usize = 512;
const RECEPCIONES: usize = 256;
const BUFER_TX: usize = 2048;
/// Trama más larga que admiten los gigabit, con cabecera, etiqueta y CRC.
const MAX_JUMBO: usize = 6 * 1024;

struct Phy<'a>(&'a Registros);

impl Phy<'_> {
    fn libre(&self) -> Result<(), Fallo> {
        espera::exigir("que el MDIO quede libre", 2_000, || self.0.leer32(MDIO_CTRL) & (MDIO_BUSY | MDIO_START) == 0)
    }
}

impl Mdio for Phy<'_> {
    fn leer(&mut self, registro: u8) -> Result<u16, Fallo> {
        self.libre()?;
        self.0.escribir32(MDIO_CTRL, MDIO_SPRES_PRMBL | MDIO_OP_READ | u32::from(registro & 0x1f) << MDIO_REG_SHIFT | MDIO_START);
        self.libre()?;
        Ok(self.0.leer32(MDIO_CTRL) as u16)
    }

    fn escribir(&mut self, registro: u8, valor: u16) -> Result<(), Fallo> {
        self.libre()?;
        self.0.escribir32(MDIO_CTRL, MDIO_SPRES_PRMBL | u32::from(registro & 0x1f) << MDIO_REG_SHIFT | u32::from(valor) | MDIO_START);
        self.libre()
    }
}

struct Atl1c {
    regs: Registros,
    vectores: Option<Vectores>,
    aparato: Aparato,
    avisos: Avisos,
    diario: Diario,
    dma: Dma,
    tpd: Coherente,
    /// El anillo de prioridad alta, que no se usa pero el chip quiere cargado.
    tpd1: Coherente,
    rfd: Coherente,
    rrd: Coherente,
    bufer_rx: Buferes,
    bufer_tx: Buferes,
    tipo: u64,
    mac: [u8; 6],
    enlace: EstadoEnlace,
    tx: Anillo,
    rrd_sig: usize,
    mtu: usize,
    filtro: Filtro,
    vlan: Option<Vec<u16>>,
    negociar: Negociar,
    despertar: Despertar,
    vigia: Vigia,
    contadores: Contadores,
    rx_stats: [u64; RX_STATS_N],
    tx_stats: [u64; TX_STATS_N],
    reinicios: u64,
    suspendido: bool,
    ausente: bool,
}

fn nombre(tipo: u64) -> &'static str {
    match tipo {
        L1C => "Atheros AR8131",
        L2C => "Atheros AR8132",
        L2C_B => "Atheros AR8152 v1.1",
        L2C_B2 => "Atheros AR8152 v2.0",
        L1D => "Atheros AR8151 v1.0",
        _ => "Atheros AR8151 v2.0",
    }
}

/// Los AR813x y AR815x impares llevan gigabit; los AR8132 y 8152, 10/100.
fn gigabit(tipo: u64) -> bool {
    matches!(tipo, L1C | L1D | L1D_2)
}

/// Bytes de búfer de recepción para un MTU.
fn largo_rx(mtu: usize) -> usize {
    if mtu <= 1500 { 1536 } else { (mtu + ethernet_comun::SOBRECARGA).next_multiple_of(8) }
}

fn pedir_vectores(aparato: &Aparato, avisos: &Avisos) -> Result<Vectores, Fallo> {
    Vectores::pedir_de(aparato, avisos, 0, 1, 1, &[ModoInterrupcion::Msi, ModoInterrupcion::Linea])
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, mut diario, dato: tipo, .. } = contexto;
    let aparato = aparato.pci()?;
    Pci::de(&aparato).despertar()?;
    let regs = Registros::bar(&aparato, 0, 0x2000)?;
    if regs.ausente(MAC_CTRL) {
        return Err(Fallo::ausente("leer MAC_CTRL al arrancar"));
    }
    let dma = Dma::nuevo(&aparato, 64)?;
    // Los registros BASE_HI son únicos: cada bloque tiene que caer bajo 4 GiB.
    let dma32 = Dma::nuevo(&aparato, 32)?;
    let vectores = pedir_vectores(&aparato, &avisos)?;
    let mut chip = Atl1c {
        vectores: Some(vectores),
        tpd: dma32.coherente(ENVIOS * 16)?,
        tpd1: dma32.coherente(ENVIOS * 16)?,
        rfd: dma32.coherente(RECEPCIONES * 8)?,
        rrd: dma32.coherente(RECEPCIONES * 16)?,
        bufer_rx: Buferes::nuevos(&dma, RECEPCIONES, largo_rx(1500))?,
        bufer_tx: Buferes::nuevos(&dma, ENVIOS, BUFER_TX)?,
        regs,
        aparato,
        avisos,
        diario: Diario::nuevo("atl1c"),
        dma,
        tipo,
        mac: [0; 6],
        enlace: EstadoEnlace::default(),
        tx: Anillo::nuevo(ENVIOS),
        rrd_sig: 0,
        mtu: 1500,
        filtro: Filtro { todos_los_grupos: true, ..Filtro::default() },
        vlan: None,
        negociar: Negociar::Todo,
        despertar: Despertar::default(),
        vigia: Vigia::default(),
        contadores: Contadores::default(),
        rx_stats: [0; RX_STATS_N],
        tx_stats: [0; TX_STATS_N],
        reinicios: 0,
        suspendido: false,
        ausente: false,
    };
    chip.leer_mac();
    diario.anotar(format!("{}: MAC {}", nombre(tipo), mac::texto(&chip.mac)));
    chip.diario = diario;
    chip.parar()?;
    chip.iniciar_phy()?;
    chip.aparato.bus_maestro(true).con("encender el bus maestro")?;
    chip.arrancar()?;
    chip.diario.anotar("anillos programados e interrupciones habilitadas");
    Ok(Box::new(chip))
}

impl Atl1c {
    fn leer_mac_registros(&self) -> [u8; 6] {
        let bajo = self.regs.leer32(MAC_STA_ADDR).to_be_bytes();
        let alto = (self.regs.leer32(MAC_STA_ADDR + 4) as u16).to_be_bytes();
        [alto[0], alto[1], bajo[0], bajo[1], bajo[2], bajo[3]]
    }

    fn poner_mac(&self, m: [u8; 6]) {
        self.regs.escribir32(MAC_STA_ADDR, u32::from_be_bytes([m[2], m[3], m[4], m[5]]));
        self.regs.escribir32(MAC_STA_ADDR + 4, u32::from(u16::from_be_bytes([m[0], m[1]])));
    }

    /// La que dejó el BIOS; si no, la que el chip carga de su EEPROM; si no,
    /// una al azar.
    fn leer_mac(&mut self) {
        let mut m = self.leer_mac_registros();
        if !mac::valida(&m) {
            self.regs.cambiar32(TWSI_CTRL, 0, TWSI_SW_LDSTART);
            espera::hasta(1_000_000, || self.regs.leer32(TWSI_CTRL) & TWSI_SW_LDSTART == 0);
            m = self.leer_mac_registros();
        }
        if !mac::valida(&m) {
            m = mac::al_azar();
            self.diario.avisar(format!("el chip no trae una MAC válida: se usa {}", mac::texto(&m)));
        }
        self.mac = m;
    }

    /// Para colas y MAC y hace el reinicio por software.
    fn parar(&mut self) -> Result<(), Fallo> {
        let r = &self.regs;
        r.escribir32(IMR, 0);
        r.escribir32(ISR, INT_DIS);
        r.cambiar32(RXQ_CTRL, RXQ_EN, 0);
        r.cambiar32(TXQ_CTRL, TXQ_EN, 0);
        espera::hasta(10_000, || r.leer32(IDLE_STATUS) & (IDLE_RXQ | IDLE_TXQ) == 0);
        r.cambiar32(MAC_CTRL, MAC_TX_EN | MAC_RX_EN, 0);
        espera::hasta(10_000, || r.leer32(IDLE_STATUS) & (IDLE_RXMAC | IDLE_TXMAC) == 0);
        let maestro = r.leer32(MASTER_CTRL) | MASTER_OOB_DIS;
        r.escribir32(MASTER_CTRL, maestro | MASTER_SOFT_RST);
        r.asentar(MASTER_CTRL);
        espera::pausa_ms(10);
        let todo = IDLE_RXMAC | IDLE_TXMAC | IDLE_RXQ | IDLE_TXQ;
        espera::bits("que el chip quede quieto tras el reinicio", 50_000, todo, 0, || r.leer32(IDLE_STATUS))?;
        r.escribir32(MASTER_CTRL, maestro);
        // La velocidad y el dúplex los pone el controlador.
        r.cambiar32(MAC_CTRL, 0, MAC_SPEED_SW);
        match self.tipo {
            L2C_B => r.cambiar32(SERDES, SERDES_PHY_CLK_SLOWDOWN | SERDES_MAC_CLK_SLOWDOWN, 0),
            L2C_B2 | L1D_2 => r.cambiar32(SERDES, 0, SERDES_PHY_CLK_SLOWDOWN | SERDES_MAC_CLK_SLOWDOWN),
            _ => {}
        }
        Ok(())
    }

    /// Saca al PHY del reinicio y pide la negociación.
    fn iniciar_phy(&mut self) -> Result<(), Fallo> {
        let r = &self.regs;
        let mut c = r.leer32(GPHY_CTRL);
        c &= !(GPHY_EXT_RESET | GPHY_PHY_IDDQ | GPHY_GATE_25M | GPHY_PWDOWN_HW);
        c |= GPHY_SEL_ANA_RST | GPHY_HIB_EN | GPHY_HIB_PULSE;
        r.escribir32(GPHY_CTRL, c);
        r.asentar(GPHY_CTRL);
        espera::pausa_us(10);
        r.escribir32(GPHY_CTRL, c | GPHY_EXT_RESET);
        r.asentar(GPHY_CTRL);
        espera::pausa_us(800);
        // Energy-Efficient Ethernet apagado: en estos chips pierde enlace.
        r.cambiar32(LPI_CTRL, LPI_EN, 0);
        let mut phy = Phy(r);
        phy.escribir(mii::BMCR, mii::BMCR_REINICIO)?;
        espera::exigir("que el PHY termine su reinicio", 500_000, || {
            phy.leer(mii::BMCR).is_ok_and(|v| v & mii::BMCR_REINICIO == 0)
        })?;
        mii::anunciar_eee(&mut phy, false)?;
        phy.escribir(PHY_IER, PHY_ENLACE_INT)?;
        mii::negociar(&mut phy, self.negociar, gigabit(self.tipo))
    }

    /// Programa anillos y MAC desde cero y habilita las interrupciones.
    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.parar()?;
        self.tx.vaciar();
        self.rrd_sig = 0;
        self.vigia.reiniciar();
        for c in [&self.tpd, &self.tpd1, &self.rrd] {
            c.poner_cero(0, c.largo());
        }
        for i in 0..RECEPCIONES {
            self.rfd.escribir(i * 8, self.bufer_rx.bus(i));
        }
        dma::publicar();

        let r = &self.regs;
        r.escribir32(ISR, u32::MAX);
        r.escribir32(WOL_CTRL, 0);
        let compuertas = if self.tipo == L2C_B { CLK_GATING_TODO & !CLK_GATING_RXMAC } else { CLK_GATING_TODO };
        r.escribir32(CLK_GATING, compuertas);
        // En unidades de 2 µs.
        r.escribir32(INT_RETRIG, 50_000);
        r.escribir32(TX_BASE_HI, (self.tpd.bus() >> 32) as u32);
        r.escribir32(TPD_PRI0_ADDR_LO, self.tpd.bus() as u32);
        r.escribir32(TPD_PRI1_ADDR_LO, self.tpd1.bus() as u32);
        r.escribir32(TPD_RING_SIZE, ENVIOS as u32);
        r.escribir32(RX_BASE_HI, (self.rfd.bus() >> 32) as u32);
        r.escribir32(RFD0_ADDR_LO, self.rfd.bus() as u32);
        r.escribir32(RFD_RING_SIZE, RECEPCIONES as u32);
        r.escribir32(RX_BUF_SIZE, largo_rx(self.mtu) as u32);
        r.escribir32(RRD0_ADDR_LO, self.rrd.bus() as u32);
        r.escribir32(RRD_RING_SIZE, RECEPCIONES as u32);
        if self.tipo == L2C_B {
            // Reparto de la memoria interna del AR8152 v1.1.
            r.escribir32(SRAM_RXF_LEN, 0x02a0);
            r.escribir32(SRAM_TXF_LEN, 0x0100);
            r.escribir32(SRAM_RXF_ADDR, 0x029f_0000);
            r.escribir32(SRAM_RFD0_INFO, 0x02bf_02a0);
            r.escribir32(SRAM_TXF_ADDR, 0x03bf_02c0);
            r.escribir32(SRAM_TRD_ADDR, 0x03df_03c0);
            r.escribir32(TXF_WATER_MARK, 0);
            r.escribir32(RXD_DMA_CTRL, 0);
        }
        r.escribir32(LOAD_PTR, 1);

        // Moderación: 100 µs en cada sentido.
        r.escribir32(IRQ_MODRT_TIMER, 50 | 50 << 16);
        let maestro = r.leer32(MASTER_CTRL) & !MASTER_INT_RDCLR;
        r.escribir32(MASTER_CTRL, maestro | MASTER_TX_ITIMER_EN | MASTER_RX_ITIMER_EN | MASTER_SA_TIMER_EN);
        r.escribir32(SMB_STAT_TIMER, 200_000);
        r.escribir32(MTU, (self.mtu + ethernet_comun::SOBRECARGA) as u32);
        r.escribir32(TX_TSO_THRESH, (7 * 1024) >> 3);
        // El tamaño de lectura con que quedó el enlace PCIe, como mucho 1024.
        let lectura = Pci::de(&self.aparato).tamanos_pcie()?.map_or(512, |t| t.1).clamp(512, 1024);
        let bloque = lectura.trailing_zeros().saturating_sub(7);
        let rafaga = if matches!(self.tipo, L2C_B | L2C_B2) { 0x40 } else { 0x200 };
        r.escribir32(TXQ_CTRL, TXQ_BASE | rafaga << 16);
        r.escribir32(RXQ_CTRL, 8 << RXQ_RFD_BURST_SHIFT | RXQ_IPV6_CSUM);
        r.escribir32(DMA_CTRL, DMA_BASE | bloque << DMA_RREQ_BLEN_SHIFT);
        self.poner_mac(self.mac);
        r.escribir32(MB_RFD0_PIDX, (RECEPCIONES - 1) as u32);
        r.escribir16(TPD_PRI0_PIDX, 0);
        self.aplicar_filtro();
        self.aplicar_enlace();
        let r = &self.regs;
        r.escribir32(ISR, 0);
        r.escribir32(IMR, INT_MASCARA);
        r.asentar(IMR);
        Ok(())
    }

    fn aplicar_filtro(&self) {
        let r = &self.regs;
        let mut c = r.leer32(MAC_CTRL) & !(MAC_PROMIS | MAC_MC_ALL | MAC_RMV_VLAN);
        if self.filtro.promiscuo {
            c |= MAC_PROMIS;
        }
        if self.filtro.todos_los_grupos {
            c |= MAC_MC_ALL;
        }
        if self.vlan.is_some() {
            c |= MAC_RMV_VLAN;
        }
        // Sin más direcciones que la propia: las otras entran por el modo promiscuo.
        if !self.filtro.direcciones.is_empty() {
            c |= MAC_PROMIS;
        }
        let mut tabla = [0u32; 2];
        for g in &self.filtro.grupos {
            let h = mac::crc_be(g);
            tabla[(h >> 31) as usize] |= 1 << ((h >> 26) & 31);
        }
        r.escribir32(RX_HASH_TABLE, tabla[0]);
        r.escribir32(RX_HASH_TABLE + 4, tabla[1]);
        r.escribir32(MAC_CTRL, c | MAC_HASH_CRC32);
    }

    /// Pone la MAC y el ahorro del enlace PCIe según el enlace Ethernet.
    fn aplicar_enlace(&self) {
        let r = &self.regs;
        let e = self.enlace;
        self.aplicar_aspm();
        if !e.arriba {
            r.cambiar32(RXQ_CTRL, RXQ_EN, 0);
            r.cambiar32(TXQ_CTRL, TXQ_EN, 0);
            r.cambiar32(MAC_CTRL, MAC_TX_EN | MAC_RX_EN, 0);
            return;
        }
        let mut c = r.leer32(MAC_CTRL) & !(MAC_DUPLX | 3 << MAC_SPEED_SHIFT | 0xf << MAC_PRMLEN_SHIFT);
        c |= MAC_TX_EN | MAC_RX_EN | MAC_TX_FLOW | MAC_RX_FLOW | MAC_ADD_CRC | MAC_PAD | MAC_BC_EN | MAC_SINGLE_PAUSE;
        if e.duplex == 2 {
            c |= MAC_DUPLX;
        }
        c |= if e.velocidad == 1000 { 2 } else { 1 } << MAC_SPEED_SHIFT;
        c |= 7 << MAC_PRMLEN_SHIFT;
        r.cambiar32(TXQ_CTRL, 0, TXQ_EN);
        r.cambiar32(RXQ_CTRL, 0, RXQ_EN);
        r.escribir32(MAC_CTRL, c);
    }

    fn aplicar_aspm(&self) {
        let (l0s, l1) = energia::aspm(&Pci::de(&self.aparato));
        let arriba = self.enlace.arriba;
        let rapido = arriba && self.enlace.velocidad >= 100;
        let mut c = self.regs.leer32(PM_CTRL) & !(PM_ASPM_L1 | PM_ASPM_L0S | PM_MAC_ASPM_CHK);
        if matches!(self.tipo, L2C_B2 | L1D_2) {
            c &= !(PM_TXL1_AFTER_L0S | 7 << PM_L1_TM_SHIFT);
            c |= if rapido { 4 } else { 1 } << PM_L1_TM_SHIFT;
        } else {
            c &= !(0xf << PM_L1_TM_SHIFT);
            let t = if self.tipo == L2C_B { 7 } else { 0xf };
            c |= if rapido { t } else { 1 } << PM_L1_TM_SHIFT;
        }
        if l0s && arriba {
            c |= PM_ASPM_L0S | PM_MAC_ASPM_CHK;
        }
        if l1 {
            c |= PM_ASPM_L1 | PM_MAC_ASPM_CHK;
        }
        if matches!(self.tipo, L2C_B | L2C_B2 | L1D | L1D_2) {
            c = c & !(0xf << PM_PM_REQ_SHIFT) | 0xf << PM_PM_REQ_SHIFT;
            c |= PM_RCVR_WT | PM_SERDES_PD_EX_L1 | PM_CLK_SWH_L1;
            c &= !(PM_SERDES_L1 | PM_SERDES_PLL_L1 | PM_SERDES_BUFS_RX | PM_SA_DLY | PM_HOTRST);
            if !arriba || self.tipo == L2C_B {
                c &= !PM_ASPM_L0S;
            }
        } else {
            c &= !(0xf << PM_L1_TM_SHIFT);
            if arriba {
                c |= PM_SERDES_L1 | PM_SERDES_PLL_L1 | PM_SERDES_BUFS_RX;
                c &= !(PM_SERDES_PD_EX_L1 | PM_CLK_SWH_L1 | PM_ASPM_L0S | PM_ASPM_L1);
            } else {
                c |= PM_CLK_SWH_L1;
                c &= !(PM_SERDES_L1 | PM_SERDES_PLL_L1 | PM_SERDES_BUFS_RX | PM_ASPM_L0S);
            }
        }
        self.regs.escribir32(PM_CTRL, c);
    }

    fn leer_enlace(&self) -> Result<EstadoEnlace, Fallo> {
        let mut phy = Phy(&self.regs);
        phy.leer(mii::BMSR)?;
        let bmsr = phy.leer(mii::BMSR)?;
        if bmsr & 4 == 0 || bmsr == u16::MAX {
            return Ok(EstadoEnlace::default());
        }
        let s = phy.leer(PHY_PSSR)?;
        if s & PSSR_RESUELTO == 0 {
            return Ok(EstadoEnlace::default());
        }
        let velocidad = match s >> 14 {
            0 => 10,
            1 => 100,
            2 => 1000,
            _ => return Ok(EstadoEnlace::default()),
        };
        Ok(EstadoEnlace { arriba: true, velocidad, duplex: if s & PSSR_COMPLETO != 0 { 2 } else { 1 } })
    }

    fn mirar_enlace(&mut self) -> Option<EstadoEnlace> {
        let nuevo = match self.leer_enlace() {
            Ok(e) => e,
            Err(f) => {
                self.diario.anotar(format!("leer el enlace: {}", f));
                return None;
            }
        };
        if nuevo == self.enlace {
            return None;
        }
        self.enlace = nuevo;
        self.diario.anotar(nuevo.texto());
        if nuevo.arriba {
            self.aplicar_enlace();
        } else if let Err(f) = self.arrancar() {
            // Al caer se vacían las colas: lo pendiente ya no va a salir.
            self.diario.avisar(format!("reiniciar al caer el enlace: {}", f));
        }
        Some(nuevo)
    }

    fn reiniciar(&mut self, motivo: &str) {
        self.reinicios += 1;
        self.contadores.tx_errores += self.tx.en_uso() as u64;
        self.diario.avisar(format!("{}: se reinicia el chip", motivo));
        if let Err(f) = self.arrancar() {
            self.diario.avisar(format!("el reinicio falló: {}", f));
        }
    }

    fn recoger_envios(&mut self) {
        let hasta = usize::from(self.regs.leer16(TPD_PRI0_CIDX));
        if hasta >= ENVIOS {
            return;
        }
        while self.tx.cola().is_some_and(|i| i != hasta) {
            self.tx.soltar();
        }
    }

    fn recoger_recibidas(&mut self, tramas: &mut Vec<Trama>) -> bool {
        for _ in 0..TRAMAS_POR_VUELTA {
            let d = self.rrd_sig * 16;
            let palabra3 = self.rrd.leer32(d + 12);
            if palabra3 & RRD_VALIDO == 0 {
                return false;
            }
            dma::recoger();
            let palabra0 = self.rrd.leer32(d);
            let cuantos = (palabra0 >> RRD_NUM_SHIFT) & 0xf;
            let i = (palabra0 >> RRD_IDX_SHIFT) as usize;
            let largo = (palabra3 & RRD_LARGO) as usize;
            let marca = self.rrd.leer32(d + 8);
            self.rrd.escribir(d + 12, palabra3 & !RRD_VALIDO);
            self.rrd_sig = (self.rrd_sig + 1) % RECEPCIONES;
            if i >= RECEPCIONES {
                self.contadores.rx_errores += 1;
                continue;
            }
            // El búfer admite la trama entera: más de uno es una trama sobrante.
            let bien = cuantos == 1
                && palabra3 & (RRD_ERR_SUMA | RRD_ERR_LARGO) == 0
                && (18..=largo_rx(self.mtu)).contains(&largo);
            if bien {
                let mut datos = Vec::with_capacity(largo - 4);
                self.bufer_rx.leer(i, 0, largo - 4, &mut datos);
                let vlan = (palabra3 & RRD_VLAN != 0).then(|| (marca as u16).swap_bytes());
                let admitida = match (&self.vlan, vlan) {
                    (Some(lista), Some(v)) => lista.contains(&(v & 0xfff)),
                    _ => true,
                };
                if admitida {
                    self.contadores.rx_tramas += 1;
                    self.contadores.rx_bytes += datos.len() as u64;
                    tramas.push(Trama { datos, suma: Suma::SinComprobar, vlan, cola: 0 });
                }
            } else {
                self.contadores.rx_errores += 1;
            }
            // Con los desbordes de varios búferes se devuelven todos.
            let ultimo = (i + (cuantos.max(1) as usize) - 1) % RECEPCIONES;
            dma::publicar();
            self.regs.escribir32(MB_RFD0_PIDX, ultimo as u32);
        }
        true
    }

    /// Los contadores del chip se borran al leerlos.
    fn sumar_estadisticas(&mut self) {
        for (i, total) in self.rx_stats.iter_mut().enumerate() {
            *total += u64::from(self.regs.leer32(RX_STATS + 4 * i));
        }
        for (i, total) in self.tx_stats.iter_mut().enumerate() {
            *total += u64::from(self.regs.leer32(TX_STATS + 4 * i));
        }
    }

    fn descriptor(&mut self, desde: usize, largo: usize, vlan: u16, palabra1: u32) -> Option<usize> {
        let i = self.tx.tomar()?;
        let d = i * 16;
        self.tpd.escribir(d + 8, self.bufer_tx.bus(i) + desde as u64);
        self.tpd.escribir(d, largo as u32 | u32::from(vlan) << 16);
        self.tpd.escribir(d + 4, palabra1);
        Some(i)
    }

    fn apagar(&mut self) {
        if !self.ausente {
            let _ = self.parar();
        }
        let _ = self.aparato.bus_maestro(false);
    }
}

impl Drop for Atl1c {
    fn drop(&mut self) {
        self.apagar();
    }
}

impl Comun for Atl1c {
    fn describir(&self) -> String {
        format!(
            "{}\nMAC {}; {}; MTU {}\ninterrupción {}; MAC_CTRL {:#010x}, ISR {:#010x}, IDLE {:#x}, PM_CTRL {:#010x}\n\
             envíos en cola {} de {}; reinicios {}\n",
            nombre(self.tipo),
            mac::texto(&self.mac),
            self.enlace.texto(),
            self.mtu,
            self.vectores.as_ref().map_or("ninguna", |v| v.nombre()),
            self.regs.leer32(MAC_CTRL),
            self.regs.leer32(ISR),
            self.regs.leer32(IDLE_STATUS),
            self.regs.leer32(PM_CTRL),
            self.tx.en_uso(),
            ENVIOS,
            self.reinicios,
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        self.suspendido = true;
        if self.ausente {
            return notas;
        }
        if let Err(f) = self.parar() {
            notas.push(format!("parar antes de dormir: {}", f));
        }
        let _ = self.aparato.bus_maestro(false);
        let despierta = self.despertar.magico || self.despertar.enlace;
        if despierta {
            let mut w = 0;
            if self.despertar.magico {
                w |= WOL_MAGIC_EN | WOL_MAGIC_PME;
                let mut c = self.regs.leer32(MAC_CTRL) & !(3 << MAC_SPEED_SHIFT);
                c |= if self.enlace.velocidad == 1000 { 2 } else { 1 } << MAC_SPEED_SHIFT;
                if self.enlace.duplex == 2 {
                    c |= MAC_DUPLX;
                }
                self.regs.escribir32(MAC_CTRL, c | MAC_RX_EN | MAC_BC_EN);
            }
            if self.despertar.enlace {
                w |= WOL_LINK_EN | WOL_LINK_PME;
            }
            self.regs.escribir32(WOL_CTRL, w);
            match energia::pme(&Pci::de(&self.aparato), true) {
                Ok(()) => notas.push(String::from("despertar por red armado")),
                Err(f) => notas.push(format!("despertar por red: {}", f)),
            }
        } else {
            self.regs.cambiar32(GPHY_CTRL, GPHY_EXT_RESET, GPHY_PHY_IDDQ | GPHY_PWDOWN_HW);
            notas.push(String::from("PHY apagado"));
        }
        notas.push(String::from("colas paradas y bus maestro apagado"));
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let perdidas = self.tx.en_uso();
        Pci::de(&self.aparato).despertar()?;
        if self.regs.ausente(MAC_CTRL) {
            self.ausente = true;
            return Err(Fallo::ausente("reanudar"));
        }
        let _ = energia::pme(&Pci::de(&self.aparato), false);
        self.vectores = None;
        self.vectores = Some(pedir_vectores(&self.aparato, &self.avisos)?);
        self.enlace = EstadoEnlace::default();
        self.parar()?;
        self.iniciar_phy()?;
        self.aparato.bus_maestro(true).con("encender el bus maestro al reanudar")?;
        self.arrancar()?;
        self.suspendido = false;
        Ok(Reanudacion { retomado: true, perdidas, notas: alloc::vec![String::from("chip reiniciado y vuelto a programar")] })
    }
}

impl ControladorRed for Atl1c {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn chip(&self) -> String {
        String::from(nombre(self.tipo))
    }

    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if self.suspendido || self.ausente {
            return None;
        }
        if self.regs.ausente(MAC_CTRL) {
            self.ausente = true;
            self.enlace = EstadoEnlace::default();
            return Some(self.enlace);
        }
        self.sumar_estadisticas();
        self.recoger_envios();
        let cola = self.tx.cola().unwrap_or(0);
        if self.enlace.arriba && self.vigia.colgado(self.tx.en_uso(), cola) {
            self.reiniciar("la cola de envío no avanza hace 5 s");
        }
        self.mirar_enlace()
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Novedades {
        let mut novedades = Novedades::default();
        if self.suspendido || self.ausente {
            return novedades;
        }
        let estado = self.regs.leer32(ISR);
        if estado == u32::MAX && self.regs.ausente(MAC_CTRL) {
            self.ausente = true;
            return novedades;
        }
        self.contadores.interrupciones += 1;
        self.regs.escribir32(ISR, (estado & INT_MASCARA) | INT_DIS);
        if estado & INT_GPHY != 0 {
            // Leer la causa del PHY la borra.
            let _ = Phy(&self.regs).leer(PHY_ISR);
            novedades.enlace = self.mirar_enlace();
        }
        self.recoger_envios();
        let quedan = self.recoger_recibidas(&mut novedades.tramas);
        if estado & INT_ERRORES != 0 {
            self.reiniciar(&format!("error del chip (ISR {:#010x})", estado));
        }
        self.regs.escribir32(ISR, 0);
        if let Some(v) = &self.vectores {
            let _ = v.confirmar(0);
        }
        if quedan {
            let _ = self.avisos.avisar(0, [0; 4]);
        }
        novedades
    }

    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.suspendido {
            return Err(ErrorTx::Suspendido);
        }
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        if envio.cola != 0 || !cabeceras::envio_coherente(envio) {
            return Err(ErrorTx::NoSoportado);
        }
        let n = envio.datos.len();
        let maximo = if envio.segmentar.is_some() { 0xffff } else { self.mtu + 18 };
        if n < 14 || n > maximo {
            return Err(ErrorTx::Medida);
        }
        let mut palabra = 0u32;
        let mut marca = 0u16;
        if let Some(v) = envio.vlan {
            palabra |= TPD_INS_VTAG;
            marca = v.swap_bytes();
        }
        if envio.datos.get(12..14) == Some(&[0x81, 0]) {
            palabra |= TPD_ETH;
        }
        let mut copia = Vec::new();
        let mut datos = envio.datos;
        let mut cabecera = 0;
        let mut ipv6 = false;
        if let Some(mss) = envio.segmentar {
            let c = Cabeceras::de(datos).ok_or(ErrorTx::NoSoportado)?;
            copia.extend_from_slice(datos);
            if c.transporte > 0xff || u32::from(mss) > TPD_MSS_MASK || !c.preparar_segmentacion(&mut copia) {
                return Err(ErrorTx::NoSoportado);
            }
            datos = &copia;
            cabecera = c.total;
            ipv6 = c.ipv6;
            palabra |= TPD_LSO_EN | c.transporte as u32 | u32::from(mss) << TPD_MSS_SHIFT;
            palabra |= if c.ipv6 { TPD_LSO_V2 } else { TPD_IPV4 };
        } else if let Some(s) = envio.suma {
            let (desde, lugar) = (u32::from(s.desde), u32::from(s.lugar));
            if desde & 1 != 0 || lugar & 1 != 0 || desde >> 1 > 0xff || lugar >> 1 > 0xff {
                return Err(ErrorTx::NoSoportado);
            }
            palabra |= TPD_CCSUM_EN | desde >> 1 | (lugar >> 1) << TPD_CCSUM_SHIFT;
        }
        let trozos = (n - cabecera).div_ceil(BUFER_TX) + usize::from(cabecera != 0) + usize::from(ipv6);
        self.recoger_envios();
        if self.tx.libres() < trozos {
            return Err(ErrorTx::ColaLlena);
        }
        if ipv6 {
            // Descriptor extendido: el largo total va en su tercera palabra.
            let i = self.tx.tomar().ok_or(ErrorTx::ColaLlena)?;
            self.tpd.escribir(i * 16, 0u32);
            self.tpd.escribir(i * 16 + 4, TPD_LSO_EN | TPD_LSO_V2);
            self.tpd.escribir(i * 16 + 8, n as u32);
            self.tpd.escribir(i * 16 + 12, 0u32);
        }
        let mut hecho = 0;
        while hecho < n {
            let tope = if hecho == 0 && cabecera != 0 { cabecera } else { BUFER_TX };
            let parte = tope.min(n - hecho);
            let fin = if hecho + parte == n { TPD_EOP } else { 0 };
            let i = self.descriptor(0, parte, marca, palabra | fin).ok_or(ErrorTx::ColaLlena)?;
            self.bufer_tx.escribir(i, 0, &datos[hecho..hecho + parte]);
            hecho += parte;
        }
        dma::publicar();
        self.regs.escribir16(TPD_PRI0_PIDX, self.tx.cabeza() as u16);
        self.contadores.tx_tramas += 1;
        self.contadores.tx_bytes += n as u64;
        Ok(())
    }

    fn capacidades(&self) -> Capacidades {
        let g = gigabit(self.tipo);
        Capacidades {
            mtu_maximo: if g { (MAX_JUMBO - ethernet_comun::SOBRECARGA) as u16 } else { 1500 },
            suma_envio: true,
            segmentacion: 0xffff,
            vlan: true,
            filtro: true,
            promiscuo: true,
            velocidades: velocidades::M10 | velocidades::M100 | if g { velocidades::G1 } else { 0 },
            despierta_magico: true,
            despierta_enlace: true,
            ..Capacidades::default()
        }
    }

    fn contadores(&self) -> Contadores {
        let mut c = self.contadores.clone();
        let (r, t) = (&self.rx_stats, &self.tx_stats);
        c.rx_perdidas = r[18] + r[19];
        c.otros = alloc::vec![
            (String::from("CRC"), r[5]),
            (String::from("de largo erróneo"), r[6]),
            (String::from("desalineadas"), r[20]),
            (String::from("colisiones tardías"), t[17]),
            (String::from("abortadas por colisiones"), t[18]),
            (String::from("faltas de datos al enviar"), t[19]),
            (String::from("reinicios"), self.reinicios),
        ];
        c
    }

    fn fijar_mac(&mut self, m: [u8; 6]) -> Result<(), Fallo> {
        if !mac::valida(&m) {
            return Err(Fallo::no_soportado("usar como propia una dirección de grupo o vacía"));
        }
        self.mac = m;
        self.poner_mac(m);
        Ok(())
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        let mtu = usize::from(mtu);
        let maximo = usize::from(self.capacidades().mtu_maximo);
        if !(68..=maximo).contains(&mtu) {
            return Err(Fallo::no_soportado("ese MTU"));
        }
        self.parar()?;
        self.bufer_rx = Buferes::nuevos(&self.dma, RECEPCIONES, largo_rx(mtu))?;
        self.mtu = mtu;
        self.arrancar()
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.filtro = filtro.clone();
        self.aplicar_filtro();
        Ok(())
    }

    fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        self.vlan = vlan.map(|v| v.to_vec());
        self.aplicar_filtro();
        Ok(())
    }

    fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        mii::negociar(&mut Phy(&self.regs), como, gigabit(self.tipo))?;
        self.negociar = como;
        Ok(())
    }

    fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        self.despertar = que;
        Ok(())
    }
}
