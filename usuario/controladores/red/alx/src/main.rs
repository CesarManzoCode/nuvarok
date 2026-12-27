//! Módulo de los Atheros/Qualcomm AR8161, 8162, 8171, 8172 y Killer
//! E2200/E2400/E2500 (`alx`): cuatro colas de envío (TPD), una de recepción
//! (RFD y RRD), PHY interno por MDIO y MSI-X, MSI o línea. Fuentes: I-080.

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

controlador::modulo! {
    nombre: "ctl-red-alx",
    familia: Red,
    reglas: &[
        Regla::pci(ATHEROS, 0x1091), // AR8161
        Regla::pci(ATHEROS, 0xe091), // Killer E2200
        Regla::pci(ATHEROS, 0xe0a1), // Killer E2400
        Regla::pci(ATHEROS, 0xe0b1), // Killer E2500
        Regla::pci(ATHEROS, 0x1090), // AR8162
        Regla::pci(ATHEROS, 0x10a1), // AR8171
        Regla::pci(ATHEROS, 0x10a0), // AR8172
    ],
    firmware: &[],
    iniciar: iniciar,
}

const COLAS: usize = 4;
const ENVIOS: usize = 256;
const RECEPCIONES: usize = 512;
const BUFER_TX: usize = 2048;
const MTU_MAXIMO: usize = 9 * 1024 - ethernet_comun::SOBRECARGA;

struct Phy<'a>(&'a Registros);

impl Phy<'_> {
    fn libre(&self) -> Result<(), Fallo> {
        espera::exigir("que el MDIO quede libre", 2_000, || self.0.leer32(MDIO) & (MDIO_BUSY | MDIO_START) == 0)
    }

    fn orden(&mut self, valor: u32) -> Result<u16, Fallo> {
        self.libre()?;
        self.0.escribir32(MDIO, valor | MDIO_SPRES_PRMBL | MDIO_START);
        self.libre()?;
        Ok(self.0.leer32(MDIO) as u16)
    }

    fn depuracion(&mut self, registro: u16, valor: u16) -> Result<(), Fallo> {
        self.escribir(DBG_ADDR, registro)?;
        self.escribir(DBG_DATO, valor)
    }
}

impl Mdio for Phy<'_> {
    fn leer(&mut self, registro: u8) -> Result<u16, Fallo> {
        self.orden(MDIO_OP_READ | u32::from(registro & 0x1f) << MDIO_REG_SHIFT)
    }

    fn escribir(&mut self, registro: u8, valor: u16) -> Result<(), Fallo> {
        self.orden(u32::from(registro & 0x1f) << MDIO_REG_SHIFT | u32::from(valor)).map(drop)
    }

    // El MAC tiene la cláusula 45 directa.
    fn leer_mmd(&mut self, mmd: u8, registro: u16) -> Result<u16, Fallo> {
        self.libre()?;
        self.0.escribir32(MDIO_EXTN, u32::from(mmd) << 16 | u32::from(registro));
        self.orden(MDIO_OP_READ | MDIO_MODE_EXT)
    }

    fn escribir_mmd(&mut self, mmd: u8, registro: u16, valor: u16) -> Result<(), Fallo> {
        self.libre()?;
        self.0.escribir32(MDIO_EXTN, u32::from(mmd) << 16 | u32::from(registro));
        self.orden(MDIO_MODE_EXT | u32::from(valor)).map(drop)
    }
}

struct ColaTx {
    anillo_dma: Coherente,
    buferes: Buferes,
    indices: Anillo,
    vigia: Vigia,
}

struct Alx {
    regs: Registros,
    vectores: Option<Vectores>,
    aparato: Aparato,
    avisos: Avisos,
    diario: Diario,
    dma: Dma,
    colas: Vec<ColaTx>,
    rfd: Coherente,
    rrd: Coherente,
    bufer_rx: Buferes,
    gigabit: bool,
    /// Revisión del MAC (A0, A1, B0, C0).
    rev: u8,
    /// Las revisiones impares llevan cristal «CR».
    con_cr: bool,
    nombre: &'static str,
    mac: [u8; 6],
    enlace: EstadoEnlace,
    rx_sig: usize,
    mtu: usize,
    filtro: Filtro,
    negociar: Negociar,
    despertar: Despertar,
    contadores: Contadores,
    mib: [u64; MIB_N],
    reinicios: u64,
    suspendido: bool,
    ausente: bool,
}

fn largo_rx(mtu: usize) -> usize {
    (mtu.max(1500) + ethernet_comun::SOBRECARGA + 16).next_multiple_of(8)
}

fn pedir_vectores(aparato: &Aparato, avisos: &Avisos) -> Result<Vectores, Fallo> {
    Vectores::pedir(aparato, avisos, 0, 1, 1)
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let aparato = aparato.pci()?;
    Pci::de(&aparato).despertar()?;
    let id = Pci::de(&aparato).leer16(2)?;
    let revision = Pci::de(&aparato).leer8(8)?;
    let nombre = match id {
        0x1091 => "Atheros AR8161",
        0x1090 => "Atheros AR8162",
        0x10a1 => "Atheros AR8171",
        0x10a0 => "Atheros AR8172",
        0xe091 => "Killer E2200",
        0xe0a1 => "Killer E2400",
        _ => "Killer E2500",
    };
    let rev = revision >> 3;
    if rev > REV_C0 {
        return Err(Fallo::no_soportado(&format!("{} revisión {:#04x}", nombre, revision)));
    }
    let regs = Registros::bar(&aparato, 0, 0x2000)?;
    if regs.ausente(MAC_CTRL) {
        return Err(Fallo::ausente("leer MAC_CTRL al arrancar"));
    }
    let dma = Dma::nuevo(&aparato, 64)?;
    let dma32 = Dma::nuevo(&aparato, 32)?;
    let mut colas = Vec::new();
    for _ in 0..COLAS {
        colas.push(ColaTx {
            anillo_dma: dma32.coherente(ENVIOS * 16)?,
            buferes: Buferes::nuevos(&dma, ENVIOS, BUFER_TX)?,
            indices: Anillo::nuevo(ENVIOS),
            vigia: Vigia::default(),
        });
    }
    let vectores = pedir_vectores(&aparato, &avisos)?;
    let mut chip = Alx {
        vectores: Some(vectores),
        colas,
        rfd: dma32.coherente(RECEPCIONES * 8)?,
        rrd: dma32.coherente(RECEPCIONES * 16)?,
        bufer_rx: Buferes::nuevos(&dma, RECEPCIONES, largo_rx(1500))?,
        regs,
        aparato,
        avisos,
        diario: Diario::nuevo("alx"),
        dma,
        gigabit: id & 1 != 0,
        rev,
        con_cr: revision & 1 != 0,
        nombre,
        mac: [0; 6],
        enlace: EstadoEnlace::default(),
        rx_sig: 0,
        mtu: 1500,
        filtro: Filtro { todos_los_grupos: true, ..Filtro::default() },
        negociar: Negociar::Todo,
        despertar: Despertar::default(),
        contadores: Contadores::default(),
        mib: [0; MIB_N],
        reinicios: 0,
        suspendido: false,
        ausente: false,
    };
    chip.preparar_pcie();
    chip.leer_mac();
    diario.anotar(format!("{} revisión {}: MAC {}", nombre, rev, mac::texto(&chip.mac)));
    chip.diario = diario;
    chip.parar()?;
    chip.iniciar_phy()?;
    chip.aparato.bus_maestro(true).con("encender el bus maestro")?;
    chip.arrancar()?;
    chip.diario.anotar("colas programadas e interrupciones habilitadas");
    Ok(Box::new(chip))
}

impl Alx {
    fn preparar_pcie(&mut self) {
        let r = &self.regs;
        r.escribir32(WOL0, 0);
        r.cambiar32(PDLL_TRNS1, PDLL_D3PLLOFF_EN, 0);
        r.cambiar32(UE_SVRT, UE_DL_FC, 0);
        if self.rev < REV_B0 && self.con_cr {
            r.cambiar32(MASTER, 0, MASTER_PCLKSEL_SRDS | MASTER_WAKEN_25M);
        } else {
            r.cambiar32(MASTER, MASTER_PCLKSEL_SRDS, MASTER_WAKEN_25M);
        }
        self.aplicar_aspm();
    }

    /// Respeta lo que quedó habilitado en el enlace PCIe.
    fn aplicar_aspm(&self) {
        let (l0s, l1) = energia::aspm(&Pci::de(&self.aparato));
        let mut c = self.regs.leer32(PMCTRL);
        c &= !(0xf << PM_LCKDET_SHIFT | 0xf << PM_L1REQ_TO_SHIFT | 7 << PM_L1_TIMER_SHIFT);
        c |= 0xc << PM_LCKDET_SHIFT | 0xf << PM_L1REQ_TO_SHIFT | 4 << PM_L1_TIMER_SHIFT;
        c |= PM_RCVR_WT_1US | PM_L1_CLKSW_EN | PM_L1_SRDSRX_PWD;
        c &= !(PM_L1_SRDS_EN | PM_L1_SRDSPLL_EN | PM_L1_BUFSRX_EN | PM_SADLY_EN | PM_HOTRST_WTEN);
        c &= !(PM_L0S_EN | PM_L1_EN | PM_ASPM_FCEN | PM_TXL1_AFTER_L0S | PM_RXL1_AFTER_L0S);
        if self.rev < REV_B0 && self.con_cr {
            c |= PM_L1_SRDS_EN | PM_L1_SRDSPLL_EN;
        }
        if l0s {
            c |= PM_L0S_EN | PM_ASPM_FCEN;
        }
        if l1 {
            c |= PM_L1_EN | PM_ASPM_FCEN;
        }
        self.regs.escribir32(PMCTRL, c);
    }

    fn leer_mac_registros(&self) -> [u8; 6] {
        let bajo = self.regs.leer32(STAD0).to_be_bytes();
        let alto = (self.regs.leer32(STAD1) as u16).to_be_bytes();
        [alto[0], alto[1], bajo[0], bajo[1], bajo[2], bajo[3]]
    }

    fn poner_mac(&self, m: [u8; 6]) {
        self.regs.escribir32(STAD0, u32::from_be_bytes([m[2], m[3], m[4], m[5]]));
        self.regs.escribir32(STAD1, u32::from(u16::from_be_bytes([m[0], m[1]])));
    }

    /// Registro, eFuse y flash o EEPROM, en ese orden.
    fn leer_mac(&mut self) {
        let r = &self.regs;
        let mut m = self.leer_mac_registros();
        if !mac::valida(&m) && espera::hasta(100_000, || r.leer32(SLD) & (SLD_STAT | SLD_START) == 0) {
            r.cambiar32(SLD, 0, SLD_START);
            espera::hasta(100_000, || r.leer32(SLD) & SLD_START == 0);
            m = self.leer_mac_registros();
        }
        if !mac::valida(&m) && r.leer32(EFLD) & EFLD_HAY != 0 && espera::hasta(100_000, || r.leer32(EFLD) & (EFLD_STAT | EFLD_START) == 0) {
            r.cambiar32(EFLD, 0, EFLD_START);
            espera::hasta(100_000, || r.leer32(EFLD) & EFLD_START == 0);
            m = self.leer_mac_registros();
        }
        if !mac::valida(&m) {
            m = mac::al_azar();
            self.diario.avisar(format!("el chip no trae una MAC válida: se usa {}", mac::texto(&m)));
        }
        self.mac = m;
    }

    fn parar_colas(&self) {
        let r = &self.regs;
        r.cambiar32(RXQ0, RXQ0_EN, 0);
        r.cambiar32(TXQ0, TXQ0_EN, 0);
        espera::pausa_us(40);
        r.cambiar32(MAC_CTRL, MAC_RX_EN | MAC_TX_EN, 0);
        espera::hasta(2_000, || r.leer32(MAC_STS) & MAC_STS_OCUPADO == 0);
    }

    /// Para todo y reinicia el MAC y el DMA.
    fn parar(&mut self) -> Result<(), Fallo> {
        let r = &self.regs;
        r.escribir32(MSIX_MASK, u32::MAX);
        r.escribir32(IMR, 0);
        r.escribir32(ISR, ISR_DIS);
        self.parar_colas();
        r.escribir32(RFD_PIDX, 1);
        // Las revisiones A con CR no toleran el reinicio con ASPM.
        let a_cr = self.rev < REV_B0 && self.con_cr;
        let pm = r.leer32(PMCTRL);
        if a_cr {
            r.escribir32(PMCTRL, pm & !(PM_L1_EN | PM_L0S_EN));
        }
        let maestro = r.leer32(MASTER) | MASTER_OOB_DIS;
        r.escribir32(MASTER, maestro | MASTER_RST);
        espera::pausa_us(10);
        espera::hasta(500, || r.leer32(RFD_PIDX) == 0);
        espera::exigir("que termine el reinicio del MAC", 2_000, || r.leer32(MASTER) & MASTER_RST == 0)?;
        if a_cr {
            r.escribir32(MASTER, maestro | MASTER_PCLKSEL_SRDS);
            r.escribir32(PMCTRL, pm);
        }
        // El oscilador interno de 25 MHz, que el reinicio devuelve a fábrica.
        r.cambiar32(MISC3, MISC3_25M_BY_SW, MISC3_25M_NOTO_INTNL);
        let misc = r.leer32(MISC);
        if self.rev >= REV_B0 {
            let v = misc | MISC_PSW_OCP;
            r.escribir32(MISC, v & !MISC_INTNLOSC_OPEN);
            r.escribir32(MISC, v | MISC_INTNLOSC_OPEN);
            let c = r.leer32(MSIC2) & !MSIC2_CALB_START;
            r.escribir32(MSIC2, c);
            r.escribir32(MSIC2, c | MSIC2_CALB_START);
            r.cambiar32(MISC, MISC_INTNLOSC_OPEN, 0);
        } else {
            r.escribir32(MISC, misc & !(MISC_INTNLOSC_OPEN | MISC_ISO_EN));
        }
        espera::pausa_us(20);
        r.escribir32(MAC_CTRL, self.mac_base());
        r.cambiar32(SERDES, 0, SERDES_SLWDWN);
        Ok(())
    }

    fn mac_base(&self) -> u32 {
        let mut c = MAC_WOLSPED_SWEN | MAC_MHASH_HI5B | MAC_BRD_EN | MAC_PCRCE | MAC_CRCE | MAC_RXFC_EN | MAC_TXFC_EN;
        c |= 7 << MAC_PRMBLEN_SHIFT;
        // Las pausas rápidas no van con tramas grandes.
        if self.mtu <= 1500 {
            c |= MAC_FAST_PAUSE;
        }
        c
    }

    fn iniciar_phy(&mut self) -> Result<(), Fallo> {
        let r = &self.regs;
        let mut c = r.leer32(PHY_CTRL);
        c &= !(PHY_DSPRST_OUT | PHY_IDDQ | PHY_GATE_25M | PHY_POWER_DOWN | PHY_LED_MODE | PHY_100AB_EN | PHY_PLL_ON);
        c |= PHY_RST_ANALOG | PHY_HIB_PULSE | PHY_HIB_EN;
        r.escribir32(PHY_CTRL, c);
        espera::pausa_us(10);
        r.escribir32(PHY_CTRL, c | PHY_DSPRST_OUT);
        espera::pausa_us(800);
        r.cambiar32(LPI_CTRL, LPI_EN, 0);
        let mut phy = Phy(r);
        // Ajustes analógicos del fabricante para el PHY interno.
        phy.depuracion(0x29, 0x129d)?;
        phy.depuracion(0x04, 0xbb8b)?;
        phy.escribir_mmd(3, 0x8062, 0x3)?;
        phy.escribir_mmd(7, 0x3c, 0)?;
        phy.depuracion(0x12, 0x4c04)?;
        phy.depuracion(0x05, 0x2c46)?;
        phy.depuracion(0x36, 0xe12c)?;
        phy.depuracion(0x00, 0x02ef)?;
        phy.escribir(DBG_ADDR, 0x3d)?;
        let verde = phy.leer(DBG_DATO)?;
        phy.depuracion(0x3d, verde & !0x0080)?;
        phy.escribir_mmd(7, 0x8027, 0x8a05)?;
        phy.escribir_mmd(7, 0x8023, 0)?;
        phy.escribir(PHY_IER, PHY_ENLACE_INT)?;
        phy.escribir(mii::BMCR, mii::BMCR_REINICIO)?;
        espera::exigir("que el PHY termine su reinicio", 500_000, || {
            phy.leer(mii::BMCR).is_ok_and(|v| v & mii::BMCR_REINICIO == 0)
        })?;
        mii::negociar(&mut phy, self.negociar, self.gigabit)
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.parar()?;
        for cola in &mut self.colas {
            cola.indices.vaciar();
            cola.vigia.reiniciar();
            cola.anillo_dma.poner_cero(0, cola.anillo_dma.largo());
        }
        self.rrd.poner_cero(0, self.rrd.largo());
        self.rx_sig = 0;
        for i in 0..RECEPCIONES {
            self.rfd.escribir(i * 8, self.bufer_rx.bus(i));
        }
        dma::publicar();

        let lectura = Pci::de(&self.aparato).tamanos_pcie()?.map_or(512, |t| t.1).clamp(512, 1024);
        let r = &self.regs;
        self.poner_mac(self.mac);
        r.escribir32(CLK_GATE, CLK_GATE_ALL);
        if self.rev >= REV_B0 {
            r.escribir32(IDLE_DECISN_TIMER, 0x400);
        }
        for (n, cola) in self.colas.iter().enumerate() {
            r.escribir32(TPD_ADDR_LO[n], cola.anillo_dma.bus() as u32);
        }
        r.escribir32(TX_BASE_HI, self.colas.first().map_or(0, |c| (c.anillo_dma.bus() >> 32) as u32));
        r.escribir32(TPD_RING_SZ, ENVIOS as u32);
        r.escribir32(RX_BASE_HI, (self.rfd.bus() >> 32) as u32);
        r.escribir32(RRD_ADDR_LO, self.rrd.bus() as u32);
        r.escribir32(RFD_ADDR_LO, self.rfd.bus() as u32);
        r.escribir32(RRD_RING_SZ, RECEPCIONES as u32);
        r.escribir32(RFD_RING_SZ, RECEPCIONES as u32);
        r.escribir32(RFD_BUF_SZ, largo_rx(self.mtu) as u32);
        r.escribir32(SRAM9, SRAM_LOAD_PTR);

        r.escribir32(SMB_TIMER, 400 * 500);
        r.cambiar32(MASTER, 0, MASTER_IRQMOD1 | MASTER_IRQMOD2 | MASTER_SYSALVTIMER);
        // Moderación de 200 µs, en unidades de 2 µs.
        r.escribir32(IRQ_MODU_TIMER, 100);
        r.escribir32(INT_RETRIG, 20_000);
        r.escribir32(TINT_TPD_THRSHLD, (ENVIOS / 3) as u32);
        r.escribir32(TINT_TIMER, 200);
        let trama = (self.mtu + ethernet_comun::SOBRECARGA) as u32;
        r.escribir32(MTU, trama);
        r.escribir32(TXQ1, trama.saturating_add(7).min(7 * 1024) >> 3 | TXQ1_ERRLGPKT_DROP);
        r.escribir32(TXQ0, TXQ0_BASE);
        r.escribir32(HQTPD, HQTPD_DEF);
        // Umbrales de pausa según la memoria de recepción del chip.
        let sram = (r.leer32(SRAM5) & 0xfff) << 3;
        let alto = if sram > 8 * 1024 { sram.saturating_sub(3212) } else { sram.saturating_sub(1536) };
        r.escribir32(RXQ2, (1536 >> 3) << 16 | (alto >> 3));
        let mut rxq = 8 << RXQ0_NUM_RFD_PREF_SHIFT | 0x100 << RXQ0_IDT_SIZE_SHIFT | RXQ0_HSTYP_ALL | RXQ0_RSS_HASH_EN | RXQ0_IPV6_PARSE;
        if self.gigabit {
            rxq |= RXQ0_ASPM_100M;
        }
        r.escribir32(RXQ0, rxq);
        let canales = if self.rev >= REV_B0 { 4 } else { 2 };
        let bloque = lectura.trailing_zeros().saturating_sub(7);
        r.escribir32(DMA, DMA_BASE | bloque << DMA_RREQ_BLEN_SHIFT | (canales - 1) << DMA_RCHNL_SHIFT);
        r.escribir32(WRR, WRR_DEF);
        // Todo al vector 0.
        r.escribir32(MSI_MAP_TBL1, 0);
        r.escribir32(MSI_MAP_TBL2, 0);
        r.escribir32(MSI_ID_MAP, 0);
        let retrans = match self.vectores.as_ref().map(|v| v.modo()) {
            Some(ModoInterrupcion::MsiX) => 100,
            Some(ModoInterrupcion::Msi) => 100 | MSI_MASK_SEL_LINE,
            _ => 0,
        };
        r.escribir32(MSI_RETRANS, retrans);
        r.escribir32(RFD_PIDX, (RECEPCIONES - 1) as u32);
        self.aplicar_filtro();
        self.aplicar_enlace();
        let r = &self.regs;
        r.escribir32(ISR, u32::MAX & !ISR_DIS);
        r.escribir32(ISR, 0);
        r.escribir32(IMR, INT_MASCARA);
        r.asentar(IMR);
        Ok(())
    }

    fn aplicar_filtro(&self) {
        let r = &self.regs;
        let mut c = r.leer32(MAC_CTRL) & !(MAC_PROMISC | MAC_MULTIALL);
        if self.filtro.promiscuo || !self.filtro.direcciones.is_empty() {
            c |= MAC_PROMISC;
        }
        if self.filtro.todos_los_grupos {
            c |= MAC_MULTIALL;
        }
        let mut tabla = [0u32; 2];
        for g in &self.filtro.grupos {
            let h = mac::crc_be(g);
            tabla[(h >> 31) as usize] |= 1 << ((h >> 26) & 31);
        }
        r.escribir32(HASH_TBL0, tabla[0]);
        r.escribir32(HASH_TBL1, tabla[1]);
        r.escribir32(MAC_CTRL, c);
    }

    fn aplicar_enlace(&self) {
        let r = &self.regs;
        let e = self.enlace;
        if !e.arriba {
            self.parar_colas();
            return;
        }
        let mut c = r.leer32(MAC_CTRL) & !(MAC_FULLD | 3 << MAC_SPEED_SHIFT);
        if e.duplex == 2 {
            c |= MAC_FULLD;
        }
        c |= if e.velocidad == 1000 { 2 } else { 1 } << MAC_SPEED_SHIFT;
        r.cambiar32(RXQ0, 0, RXQ0_EN);
        r.cambiar32(TXQ0, 0, TXQ0_EN);
        r.escribir32(MAC_CTRL, c | MAC_TX_EN | MAC_RX_EN);
    }

    fn leer_enlace(&self) -> Result<EstadoEnlace, Fallo> {
        let mut phy = Phy(&self.regs);
        phy.leer(mii::BMSR)?;
        let bmsr = phy.leer(mii::BMSR)?;
        if bmsr & 4 == 0 || bmsr == u16::MAX {
            return Ok(EstadoEnlace::default());
        }
        let s = phy.leer(PHY_PSSR)?;
        let velocidad = match s >> 14 {
            0 => 10,
            1 => 100,
            2 => 1000,
            _ => return Ok(EstadoEnlace::default()),
        };
        if s & PSSR_RESUELTO == 0 {
            return Ok(EstadoEnlace::default());
        }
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
            self.diario.avisar(format!("reiniciar al caer el enlace: {}", f));
        }
        Some(nuevo)
    }

    fn reiniciar(&mut self, motivo: &str) {
        self.reinicios += 1;
        self.contadores.tx_errores += self.pendientes() as u64;
        self.diario.avisar(format!("{}: se reinicia el chip", motivo));
        if let Err(f) = self.arrancar() {
            self.diario.avisar(format!("el reinicio falló: {}", f));
        }
    }

    fn pendientes(&self) -> usize {
        self.colas.iter().map(|c| c.indices.en_uso()).sum()
    }

    fn recoger_envios(&mut self) {
        for (n, cola) in self.colas.iter_mut().enumerate() {
            let hasta = usize::from(self.regs.leer16(TPD_CIDX[n]));
            if hasta >= ENVIOS {
                continue;
            }
            while cola.indices.cola().is_some_and(|i| i != hasta) {
                cola.indices.soltar();
            }
        }
    }

    /// `true` si quedaron recibidas por recoger.
    fn recoger_recibidas(&mut self, tramas: &mut Vec<Trama>) -> bool {
        for _ in 0..TRAMAS_POR_VUELTA {
            let d = self.rx_sig * 16;
            let palabra3 = self.rrd.leer32(d + 12);
            if palabra3 & RRD_VALIDO == 0 {
                return false;
            }
            dma::recoger();
            let palabra0 = self.rrd.leer32(d);
            let palabra2 = self.rrd.leer32(d + 8);
            self.rrd.escribir(d + 12, 0u32);
            let i = (palabra0 >> RRD_SI_SHIFT) as usize;
            let cuantos = (palabra0 >> RRD_NOR_SHIFT) & 0xf;
            if i != self.rx_sig || cuantos != 1 {
                // El chip y el controlador perdieron la cuenta de los búferes.
                self.reiniciar(&format!("RRD fuera de orden (índice {}, esperado {}, {} búferes)", i, self.rx_sig, cuantos));
                return false;
            }
            let largo = (palabra3 & RRD_LARGO) as usize;
            if palabra3 & (RRD_ERR_RES | RRD_ERR_LEN) == 0 && (18..=largo_rx(self.mtu)).contains(&largo) {
                let mut datos = Vec::with_capacity(largo - 4);
                self.bufer_rx.leer(i, 0, largo - 4, &mut datos);
                // 2 a 5: TCP o UDP sobre IPv4 o IPv6.
                let tipo = (palabra2 >> RRD_PID_SHIFT) & 0xff;
                let bien = palabra3 & (RRD_ERR_L4 | RRD_ERR_IPV4) == 0 && (2..=5).contains(&tipo);
                let suma = if bien { Suma::Bien } else { Suma::SinComprobar };
                self.contadores.rx_tramas += 1;
                self.contadores.rx_bytes += datos.len() as u64;
                tramas.push(Trama { datos, suma, vlan: None, cola: 0 });
            } else {
                self.contadores.rx_errores += 1;
            }
            dma::publicar();
            self.regs.escribir32(RFD_PIDX, i as u32);
            self.rx_sig = (self.rx_sig + 1) % RECEPCIONES;
        }
        true
    }

    fn sumar_estadisticas(&mut self) {
        for (i, total) in self.mib.iter_mut().enumerate() {
            *total += u64::from(self.regs.leer32(MIB_BASE + 4 * i));
        }
    }

    fn apagar(&mut self) {
        if !self.ausente {
            let _ = self.parar();
        }
        let _ = self.aparato.bus_maestro(false);
    }
}

impl Drop for Alx {
    fn drop(&mut self) {
        self.apagar();
    }
}

impl Comun for Alx {
    fn describir(&self) -> String {
        format!(
            "{} revisión {}\nMAC {}; {}; MTU {}\ninterrupción {}; MAC_CTRL {:#010x}, ISR {:#010x}, MAC_STS {:#x}, PMCTRL {:#010x}\n\
             envíos en las colas {}; reinicios {}\n",
            self.nombre,
            self.rev,
            mac::texto(&self.mac),
            self.enlace.texto(),
            self.mtu,
            self.vectores.as_ref().map_or("ninguna", |v| v.nombre()),
            self.regs.leer32(MAC_CTRL),
            self.regs.leer32(ISR),
            self.regs.leer32(MAC_STS),
            self.regs.leer32(PMCTRL),
            self.pendientes(),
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
        if self.despertar.magico || self.despertar.enlace {
            let mut w = 0;
            if self.despertar.magico {
                w |= WOL_MAGIC_EN | WOL_MAGIC_PME;
                let mut c = self.mac_base() | MAC_RX_EN | MAC_MULTIALL;
                c |= if self.enlace.velocidad == 1000 { 2 } else { 1 } << MAC_SPEED_SHIFT;
                if self.enlace.duplex == 2 {
                    c |= MAC_FULLD;
                }
                self.regs.escribir32(MAC_CTRL, c);
            }
            if self.despertar.enlace {
                w |= WOL_LINK_EN | WOL_LINK_PME;
            }
            self.regs.escribir32(WOL0, w);
            match energia::pme(&Pci::de(&self.aparato), true) {
                Ok(()) => notas.push(String::from("despertar por red armado")),
                Err(f) => notas.push(format!("despertar por red: {}", f)),
            }
        } else {
            self.regs.cambiar32(PHY_CTRL, PHY_DSPRST_OUT, PHY_IDDQ | PHY_POWER_DOWN);
            notas.push(String::from("PHY apagado"));
        }
        notas.push(String::from("colas paradas y bus maestro apagado"));
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let perdidas = self.pendientes();
        Pci::de(&self.aparato).despertar()?;
        if self.regs.ausente(MAC_CTRL) {
            self.ausente = true;
            return Err(Fallo::ausente("reanudar"));
        }
        let _ = energia::pme(&Pci::de(&self.aparato), false);
        self.vectores = None;
        self.vectores = Some(pedir_vectores(&self.aparato, &self.avisos)?);
        self.enlace = EstadoEnlace::default();
        self.preparar_pcie();
        self.parar()?;
        self.iniciar_phy()?;
        self.aparato.bus_maestro(true).con("encender el bus maestro al reanudar")?;
        self.arrancar()?;
        self.suspendido = false;
        Ok(Reanudacion { retomado: true, perdidas, notas: alloc::vec![String::from("chip reiniciado y vuelto a programar")] })
    }
}

impl ControladorRed for Alx {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn chip(&self) -> String {
        String::from(self.nombre)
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
        let mut colgado = false;
        for cola in &mut self.colas {
            let marca = cola.indices.cola().unwrap_or(0);
            colgado |= cola.vigia.colgado(cola.indices.en_uso(), marca);
        }
        if colgado && self.enlace.arriba {
            self.reiniciar("una cola de envío no avanza hace 5 s");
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
        self.regs.escribir32(ISR, (estado & INT_MASCARA) | ISR_DIS);
        if estado & INT_PHY != 0 {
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
        if envio.vlan.is_some() || !cabeceras::envio_coherente(envio) {
            return Err(ErrorTx::NoSoportado);
        }
        let q = usize::from(envio.cola);
        let n = envio.datos.len();
        let maximo = if envio.segmentar.is_some() { 0xffff } else { self.mtu + 18 };
        if n < 14 || n > maximo {
            return Err(ErrorTx::Medida);
        }
        let mut palabra = 0u32;
        if envio.datos.get(12..14) == Some(&[0x81, 0]) {
            palabra |= TPD_ETH;
        }
        let mut copia = Vec::new();
        let mut datos = envio.datos;
        let mut ipv6 = false;
        if let Some(mss) = envio.segmentar {
            let c = Cabeceras::de(datos).ok_or(ErrorTx::NoSoportado)?;
            copia.extend_from_slice(datos);
            if c.transporte > 0xff || u32::from(mss) > TPD_MSS_MASK || !c.preparar_segmentacion(&mut copia) {
                return Err(ErrorTx::NoSoportado);
            }
            datos = &copia;
            ipv6 = c.ipv6;
            palabra |= TPD_LSO_EN | c.transporte as u32 | u32::from(mss) << TPD_MSS_SHIFT;
            palabra |= if c.ipv6 { TPD_LSO_V2 } else { TPD_IPV4 };
        } else if let Some(s) = envio.suma {
            let (desde, lugar) = (u32::from(s.desde), u32::from(s.lugar));
            if desde & 1 != 0 || lugar & 1 != 0 || desde >> 1 > 0xff || lugar >> 1 > 0xff {
                return Err(ErrorTx::NoSoportado);
            }
            palabra |= TPD_CXSUM_EN | desde >> 1 | (lugar >> 1) << TPD_CXSUMOFF_SHIFT;
        }
        self.recoger_envios();
        let cola = self.colas.get_mut(q).ok_or(ErrorTx::NoSoportado)?;
        if cola.indices.libres() < n.div_ceil(BUFER_TX) + usize::from(ipv6) {
            return Err(ErrorTx::ColaLlena);
        }
        if ipv6 {
            // Primer descriptor de LSOv2: solo el largo total.
            let i = cola.indices.tomar().ok_or(ErrorTx::ColaLlena)?;
            cola.anillo_dma.escribir(i * 16, 0u32);
            cola.anillo_dma.escribir(i * 16 + 4, palabra);
            cola.anillo_dma.escribir(i * 16 + 8, n as u32);
            cola.anillo_dma.escribir(i * 16 + 12, 0u32);
        }
        let mut hecho = 0;
        while hecho < n {
            let parte = BUFER_TX.min(n - hecho);
            let fin = if hecho + parte == n { TPD_EOP } else { 0 };
            let i = cola.indices.tomar().ok_or(ErrorTx::ColaLlena)?;
            cola.buferes.escribir(i, 0, &datos[hecho..hecho + parte]);
            cola.anillo_dma.escribir(i * 16, parte as u32);
            cola.anillo_dma.escribir(i * 16 + 4, palabra | fin);
            cola.anillo_dma.escribir(i * 16 + 8, cola.buferes.bus(i));
            hecho += parte;
        }
        dma::publicar();
        self.regs.escribir16(TPD_PIDX[q], cola.indices.cabeza() as u16);
        self.contadores.tx_tramas += 1;
        self.contadores.tx_bytes += n as u64;
        Ok(())
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            mtu_maximo: MTU_MAXIMO as u16,
            colas_envio: COLAS as u16,
            suma_envio: true,
            suma_recepcion: true,
            segmentacion: 0xffff,
            filtro: true,
            promiscuo: true,
            velocidades: velocidades::M10 | velocidades::M100 | if self.gigabit { velocidades::G1 } else { 0 },
            despierta_magico: true,
            despierta_enlace: true,
            ..Capacidades::default()
        }
    }

    fn contadores(&self) -> Contadores {
        let mut c = self.contadores.clone();
        let m = &self.mib;
        c.rx_perdidas = m[18] + m[19];
        c.otros = alloc::vec![
            (String::from("CRC"), m[5]),
            (String::from("de largo erróneo"), m[6]),
            (String::from("desalineadas"), m[20]),
            (String::from("colisiones tardías"), m[24 + 17]),
            (String::from("abortadas por colisiones"), m[24 + 18]),
            (String::from("faltas de datos al enviar"), m[24 + 19]),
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
        if !(68..=MTU_MAXIMO).contains(&mtu) {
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

    fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        mii::negociar(&mut Phy(&self.regs), como, self.gigabit)?;
        self.negociar = como;
        Ok(())
    }

    fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        self.despertar = que;
        Ok(())
    }
}
