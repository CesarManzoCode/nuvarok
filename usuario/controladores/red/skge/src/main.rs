//! Módulo de los Marvell Yukon de primera generación (88E8001/8003/8010 y las
//! tarjetas SysKonnect, D-Link, 3Com, Linksys y CNet que los llevan). Cada cola
//! es un anillo de descriptores encadenados. Se maneja el primer puerto.
//! Fuentes: investigación I-080.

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
use ethernet_comun::{Buferes, SOBRECARGA, TRAMAS_POR_VUELTA, Vigia, cabeceras, energia, mac};

use regs::*;

controlador::modulo! {
    nombre: "ctl-red-skge",
    familia: Red,
    reglas: &[
        Regla::pci(0x10b7, 0x1700),
        Regla::pci(0x10b7, 0x80eb),
        Regla::pci(0x1148, 0x4300),
        Regla::pci(0x1148, 0x4320),
        Regla::pci(0x1186, 0x4b01),
        Regla::pci(0x1186, 0x4c00),
        Regla::pci(0x11ab, 0x4320),
        Regla::pci(0x11ab, 0x5005),
        Regla::pci(0x1371, 0x434e),
        Regla::pci(0x1737, 0x1064),
        Regla::pci(0x1737, 0x1032),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const ENVIOS: usize = 128;
const RECEPCIONES: usize = 256;
const DESCRIPTOR: usize = 32;
const BUFER_TX: usize = 2048;
const MTU_MAXIMO: usize = 9000;

fn largo_rx(mtu: usize) -> usize {
    (mtu + SOBRECARGA).max(1536).next_multiple_of(8)
}

/// Un registro del PHY por la interfaz SMI del GMAC (dirección 0).
struct Phy<'a>(&'a Registros);

impl Mdio for Phy<'_> {
    fn leer(&mut self, registro: u8) -> Result<u16, Fallo> {
        let r = self.0;
        r.escribir16(GMAC + GM_SMI_CTRL, u16::from(registro & 0x1f) << 6 | SMI_LEER);
        espera::exigir("leer un registro del PHY", 2_000, || r.leer16(GMAC + GM_SMI_CTRL) & SMI_LEIDO != 0)?;
        Ok(r.leer16(GMAC + GM_SMI_DATA))
    }

    fn escribir(&mut self, registro: u8, valor: u16) -> Result<(), Fallo> {
        let r = self.0;
        r.escribir16(GMAC + GM_SMI_DATA, valor);
        r.escribir16(GMAC + GM_SMI_CTRL, u16::from(registro & 0x1f) << 6);
        espera::exigir("escribir un registro del PHY", 2_000, || r.leer16(GMAC + GM_SMI_CTRL) & SMI_OCUPADO == 0)
    }
}

struct Skge {
    regs: Registros,
    vectores: Option<Vectores>,
    aparato: Aparato,
    avisos: Avisos,
    diario: Diario,
    dma: Dma,
    tx: Coherente,
    rx: Coherente,
    bufer_tx: Buferes,
    bufer_rx: Buferes,
    anillo: Anillo,
    rx_sig: usize,
    modelo: u8,
    rev: u8,
    cobre: bool,
    puertos: u8,
    ram: usize,
    mac: [u8; 6],
    enlace: EstadoEnlace,
    mtu: usize,
    mascara: u32,
    filtro: Filtro,
    negociar: Negociar,
    despertar: Despertar,
    vigia: Vigia,
    contadores: Contadores,
    reinicios: u64,
    suspendido: bool,
    ausente: bool,
}

fn pedir_vectores(aparato: &Aparato, avisos: &Avisos) -> Result<Vectores, Fallo> {
    Vectores::pedir_de(aparato, avisos, 0, 1, 1, &[ModoInterrupcion::Linea])
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, mut diario, identidad: _, .. } = contexto;
    let aparato = aparato.pci()?;
    let pci = Pci::de(&aparato);
    // La Linksys EG1032 v3 usa el mismo identificador con otro chip.
    if pci.leer16(0)? == 0x1737 && pci.leer16(2)? == 0x1032 && pci.leer16(0x2e)? != 0x0015 {
        return Err(Fallo::no_soportado("esta revisión de la Linksys EG1032, que no es Yukon"));
    }
    pci.despertar()?;
    let regs = Registros::bar(&aparato, 0, 0x4000)?;
    if regs.ausente(B0_IMSK) && regs.leer8(B2_CHIP_ID) == u8::MAX {
        return Err(Fallo::ausente("leer el identificador del chip"));
    }
    let modelo = regs.leer8(B2_CHIP_ID);
    if modelo == CHIP_ID_GENESIS {
        return Err(Fallo::no_soportado("el GEnesis (XMAC) de las SK-98xx antiguas, sin controlador"));
    }
    if !(CHIP_ID_YUKON..=CHIP_ID_YUKON_LP).contains(&modelo) {
        return Err(Fallo::no_soportado(&format!("el chip Yukon {:#x}", modelo)));
    }
    let tipo_phy = regs.leer8(B2_E_1) & 0xf;
    let pmd = regs.leer8(B2_PMD_TYP);
    let cobre = pmd == b'T' || pmd == b'1' || (tipo_phy < PHY_TIPO_COBRE_MARVELL && pmd != b'S');
    let config = regs.leer8(B2_MAC_CFG);
    let ram = match regs.leer8(B2_E_0) {
        0 => 128 * 1024,
        n => usize::from(n) * 4096,
    };
    let dma = Dma::nuevo(&aparato, 64)?;
    // Cada anillo encadena con los 32 bits bajos.
    let dma32 = Dma::nuevo(&aparato, 32)?;
    let vectores = pedir_vectores(&aparato, &avisos)?;
    let mut chip = Skge {
        vectores: Some(vectores),
        tx: dma32.coherente(ENVIOS * DESCRIPTOR)?,
        rx: dma32.coherente(RECEPCIONES * DESCRIPTOR)?,
        bufer_tx: Buferes::nuevos(&dma, ENVIOS, BUFER_TX)?,
        bufer_rx: Buferes::nuevos(&dma, RECEPCIONES, largo_rx(1500))?,
        regs,
        aparato,
        avisos,
        diario: Diario::nuevo("skge"),
        dma,
        anillo: Anillo::nuevo(ENVIOS),
        rx_sig: 0,
        modelo,
        rev: config >> 4,
        cobre,
        puertos: if config & CFG_SNG_MAC != 0 { 1 } else { 2 },
        ram,
        mac: [0; 6],
        enlace: EstadoEnlace::default(),
        mtu: 1500,
        mascara: 0,
        filtro: Filtro { todos_los_grupos: true, ..Filtro::default() },
        negociar: Negociar::Todo,
        despertar: Despertar::default(),
        vigia: Vigia::default(),
        contadores: Contadores::default(),
        reinicios: 0,
        suspendido: false,
        ausente: false,
    };
    for (i, b) in chip.mac.iter_mut().enumerate() {
        *b = chip.regs.leer8(B2_MAC_1 + i);
    }
    if !mac::valida(&chip.mac) {
        chip.mac = mac::al_azar();
        diario.avisar(format!("la tarjeta no trae una MAC válida: se usa {}", mac::texto(&chip.mac)));
    }
    diario.anotar(format!(
        "{} rev {}: MAC {}, {}, {} KiB de memoria, {} puerto(s)",
        chip.nombre(),
        chip.rev,
        mac::texto(&chip.mac),
        if cobre { "cobre" } else { "fibra" },
        ram / 1024,
        chip.puertos
    ));
    if chip.puertos > 1 {
        diario.avisar("la tarjeta tiene un segundo puerto que este módulo no maneja");
    }
    chip.diario = diario;
    chip.reiniciar_chip()?;
    chip.aparato.bus_maestro(true).con("encender el bus maestro")?;
    chip.arrancar()?;
    Ok(Box::new(chip))
}

impl Skge {
    fn nombre(&self) -> &'static str {
        match self.modelo {
            CHIP_ID_YUKON => "Marvell Yukon (88E8001/8003/8010)",
            CHIP_ID_YUKON_LITE => "Marvell Yukon Lite",
            _ => "Marvell Yukon LP",
        }
    }

    fn gm(&self, registro: usize) -> u16 {
        self.regs.leer16(GMAC + registro)
    }

    fn poner_gm(&self, registro: usize, valor: u16) {
        self.regs.escribir16(GMAC + registro, valor);
    }

    fn quitar_coma(&self) -> Result<(), Fallo> {
        let pci = Pci::de(&self.aparato);
        self.regs.escribir8(B2_TST_CTRL1, TST_CFG_WRITE_ON);
        let v = pci.leer32(PCI_DEV_REG1)?;
        pci.escribir32(PCI_DEV_REG1, v & !PCI_PHY_COMA)?;
        self.regs.escribir8(B2_TST_CTRL1, TST_CFG_WRITE_OFF);
        Ok(())
    }

    /// Reinicio entero de la tarjeta: alimentación, memoria interna y árbitros.
    fn reiniciar_chip(&mut self) -> Result<(), Fallo> {
        let r = &self.regs;
        let ctst = r.leer16(B0_CTST);
        r.escribir8(B0_CTST, CS_RST_SET);
        r.escribir8(B0_CTST, CS_RST_CLR);
        // Borra los errores PCI, que se quitan escribiéndolos.
        r.escribir8(B2_TST_CTRL1, TST_CFG_WRITE_ON);
        r.escribir8(B2_TST_CTRL2, 0);
        let pci = Pci::de(&self.aparato);
        let estado = pci.leer16(6)?;
        pci.escribir16(6, estado)?;
        r.escribir8(B2_TST_CTRL1, TST_CFG_WRITE_OFF);
        r.escribir8(B0_CTST, CS_MRST_CLR);
        r.escribir16(B0_CTST, ctst & CS_CLK_RUN);
        r.escribir8(B0_POWER_CTRL, PC_VAUX_ENA | PC_VCC_ENA | PC_VAUX_OFF | PC_VCC_ON);
        self.mascara = IS_HW_ERR | IS_EXT_REG | IS_PUERTO1;
        // Algunas placas traen clavado el aviso del sensor.
        if r.leer32(B0_ISRC) & IS_HW_ERR != 0 && r.leer32(B0_HWE_ISRC) & IS_IRQ_SENSOR != 0 {
            self.mascara &= !IS_HW_ERR;
        }
        self.quitar_coma()?;
        let r = &self.regs;
        r.escribir16(GMAC_LINK_CTRL, GMLC_RST_SET);
        r.escribir16(GMAC_LINK_CTRL, GMLC_RST_CLR);
        r.escribir8(B2_TI_CTRL, TIM_STOP);
        r.escribir8(B2_TI_CTRL, TIM_CLR_IRQ);
        r.escribir8(B0_LED, LED_STAT_ON);
        r.escribir8(TXA_CTRL, TXA_ENA_ARB);
        r.escribir16(B3_RI_CTRL, RI_RST_CLR);
        for i in 0..12 {
            r.escribir8(B3_RI_PLAZOS + i, RI_PLAZO);
        }
        r.escribir32(B0_HWE_IMSK, IS_ERR_MSK);
        // Moderación de los avisos de envío: 100 µs a 78,125 MHz.
        r.escribir32(B2_IRQM_MSK, IS_XA1_F);
        r.escribir32(B2_IRQM_INI, 7812);
        r.escribir32(B2_IRQM_CTRL, TIM_START);
        r.escribir32(B0_IMSK, 0);
        self.poner_gm(GM_RX_CTRL, self.gm(GM_RX_CTRL) | GM_RXCR_UCF_ENA | GM_RXCR_MCF_ENA);
        Ok(())
    }

    fn lite_a3(&self) -> bool {
        self.modelo == CHIP_ID_YUKON_LITE && self.rev >= REV_YU_LITE_A3
    }

    /// Los primeros Yukon Lite se anuncian como Yukon.
    fn lite_a0(&self) -> bool {
        if self.modelo != CHIP_ID_YUKON {
            return false;
        }
        let r = &self.regs;
        let previo = r.leer32(B2_FAR);
        r.escribir8(B2_FAR + 3, 0xff);
        let lite = r.leer8(B2_FAR + 3) != 0;
        r.escribir32(B2_FAR, previo);
        lite
    }

    fn iniciar_mac(&mut self) -> Result<(), Fallo> {
        let r = &self.regs;
        if self.lite_a3() {
            r.cambiar32(B2_GP_IO, 0, GP_DIR_9 | GP_IO_9);
        }
        r.escribir32(GPHY_CTRL, GPC_RST_SET);
        r.escribir32(GMAC_CTRL, GMC_RST_SET);
        if self.lite_a3() {
            r.cambiar32(B2_GP_IO, GP_IO_9, GP_DIR_9);
        }
        let modo = if self.cobre { GPC_MODO } else { GPC_MODO_FIBRA };
        let gphy = GPC_INT_POL_HI | GPC_DIS_FC | GPC_DIS_SLEEP | GPC_ENA_XC | GPC_ANEG_TODOS | GPC_ENA_PAUSE | modo;
        r.escribir32(GPHY_CTRL, gphy | GPC_RST_SET);
        r.escribir32(GPHY_CTRL, gphy | GPC_RST_CLR);
        r.escribir32(GMAC_CTRL, GMC_PAUSE_ON | GMC_RST_CLR);
        self.poner_gm(GM_GP_CTRL, self.control_general());
        r.leer16(GMAC_IRQ_SRC);
        self.iniciar_phy()?;

        // Borra los contadores.
        let previo = self.gm(GM_PHY_ADDR);
        self.poner_gm(GM_PHY_ADDR, previo | GM_PAR_MIB_CLR);
        for i in 0..GM_MIB_CUENTA {
            self.gm(GM_MIB + 8 * i);
        }
        self.poner_gm(GM_PHY_ADDR, previo);

        self.poner_gm(GM_TX_CTRL, GM_TXCR_VALOR);
        self.poner_gm(GM_RX_CTRL, GM_RXCR_UCF_ENA | GM_RXCR_CRC_DIS | GM_RXCR_MCF_ENA);
        self.poner_gm(GM_TX_FLOW_CTRL, 0xffff);
        self.poner_gm(GM_TX_PARAM, GM_TX_PARAM_VALOR);
        let jumbo = if self.mtu > 1500 { GM_SMOD_JUMBO } else { 0 };
        self.poner_gm(GM_SERIAL_MODE, GM_SMOD_VALOR | jumbo);
        self.poner_mac();
        for m in GM_IRQ_MASCARAS {
            self.poner_gm(m, 0);
        }

        let r = &self.regs;
        r.escribir16(RX_GMF_FL_MSK, RX_FF_FL_MSK);
        let mut oper = GMF_OPER_ON | GMF_RX_F_FL_ON;
        if self.lite_a0() {
            oper &= !GMF_RX_F_FL_ON;
        }
        r.escribir8(RX_GMF_CTRL_T, GMF_RST_CLR as u8);
        r.escribir16(RX_GMF_CTRL_T, oper);
        r.escribir16(RX_GMF_FL_THR, RX_GMF_FL_THR_DEF + 1);
        r.escribir8(TX_GMF_CTRL_T, GMF_RST_CLR as u8);
        r.escribir16(TX_GMF_CTRL_T, GMF_OPER_ON);
        Ok(())
    }

    /// `GM_GP_CTRL` según lo que se quiere negociar, sin encender el tráfico.
    fn control_general(&self) -> u16 {
        match self.negociar {
            Negociar::Fijo(v, completo) => {
                let mut c = GM_GPCR_AU_ALL_DIS;
                c |= match v {
                    velocidades::M100 => GM_GPCR_SPEED_100,
                    velocidades::G1 => GM_GPCR_GIGS_ENA | GM_GPCR_SPEED_100,
                    _ => 0,
                };
                if completo { c | GM_GPCR_DUP_FULL } else { c }
            }
            _ => GM_GPCR_GIGS_ENA | GM_GPCR_SPEED_100 | GM_GPCR_DUP_FULL,
        }
    }

    fn iniciar_phy(&self) -> Result<(), Fallo> {
        let mut phy = Phy(&self.regs);
        let fijo = matches!(self.negociar, Negociar::Fijo(..));
        if !fijo {
            let v = phy.leer(PHY_EXT_CTRL)?;
            phy.escribir(PHY_EXT_CTRL, v & !PHY_EC_MASCARA | PHY_EC_VALOR)?;
        }
        let mut ctrl = phy.leer(mii::BMCR)?;
        if fijo {
            ctrl &= !PHY_CT_ANE;
        }
        phy.escribir(mii::BMCR, ctrl | PHY_CT_RESET)?;
        if self.cobre {
            // El anuncio y lo forzado son los de IEEE 802.3.
            mii::negociar(&mut phy, self.negociar, true)?;
        } else {
            // 1000BASE-X: dúplex y semidúplex, con las dos pausas.
            phy.escribir(mii::ANAR, 1 << 5 | 1 << 6 | 1 << 7 | 1 << 8)?;
            phy.escribir(mii::BMCR, PHY_CT_ANE | PHY_CT_RE_CFG | PHY_CT_DUP_MD)?;
        }
        phy.escribir(PHY_INT_MASK, if fijo { PHY_IS_NORMAL } else { PHY_IS_AN })
    }

    fn poner_mac(&self) {
        let m = self.mac;
        for base in [GM_SRC_ADDR_1, GM_SRC_ADDR_2] {
            for i in 0..3 {
                self.poner_gm(base + i * 4, u16::from_le_bytes([m[i * 2], m[i * 2 + 1]]));
            }
        }
    }

    fn aplicar_filtro(&self) {
        let mut tabla = [0u16; 4];
        if self.filtro.todos_los_grupos {
            tabla = [0xffff; 4];
        } else {
            for g in &self.filtro.grupos {
                let bit = (mac::crc_be(g) & 0x3f) as usize;
                tabla[bit / 16] |= 1 << (bit % 16);
            }
        }
        for (i, v) in tabla.into_iter().enumerate() {
            self.poner_gm(GM_MC_ADDR_H1 + i * 4, v);
        }
        let mut c = self.gm(GM_RX_CTRL) | GM_RXCR_UCF_ENA | GM_RXCR_MCF_ENA;
        if self.filtro.promiscuo || !self.filtro.direcciones.is_empty() {
            c &= !(GM_RXCR_UCF_ENA | GM_RXCR_MCF_ENA);
        }
        self.poner_gm(GM_RX_CTRL, c);
    }

    /// Reparte la memoria interna y deja la cola apuntando a su anillo.
    fn preparar_cola(&self, q: usize, desde: usize, largo: usize, anillo: u64) {
        let r = &self.regs;
        let (desde, n) = ((desde / 8) as u32, (largo / 8) as u32);
        r.escribir8(memoria(q, RB_CTRL), RB_RST_CLR);
        r.escribir32(memoria(q, RB_START), desde);
        r.escribir32(memoria(q, RB_WP), desde);
        r.escribir32(memoria(q, RB_RP), desde);
        r.escribir32(memoria(q, RB_END), desde + n.saturating_sub(1));
        if q == Q_R1 {
            r.escribir32(memoria(q, RB_RX_UTPP), desde + 2 * n / 3);
            r.escribir32(memoria(q, RB_RX_LTPP), desde + n / 3);
        } else {
            // El FIFO de envío es de 1 KiB: la trama entera espera en memoria.
            r.escribir8(memoria(q, RB_CTRL), RB_ENA_STFWD);
        }
        r.escribir8(memoria(q, RB_CTRL), RB_ENA_OP_MD);
        // Umbral de ráfaga, la mitad en PCI de 32 bits a 33 MHz.
        let umbral = if r.leer16(B0_CTST) & CS_BUS == 0 { 0x300 } else { 0x600 };
        r.escribir32(cola(q, Q_CSR), CSR_CLR_RESET);
        r.escribir32(cola(q, Q_F), umbral);
        r.escribir32(cola(q, Q_DA_H), (anillo >> 32) as u32);
        r.escribir32(cola(q, Q_DA_L), anillo as u32);
    }

    /// Devuelve al chip la casilla `i` de recepción.
    fn reponer(&self, i: usize) {
        let d = i * DESCRIPTOR;
        dma::publicar();
        self.rx.escribir(d, BMU_OWN | BMU_STF | BMU_IRQ_EOF | BMU_TCP_CHECK | largo_rx(self.mtu) as u32);
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.iniciar_mac()?;
        self.anillo.vaciar();
        self.rx_sig = 0;
        self.vigia.reiniciar();
        self.tx.poner_cero(0, self.tx.largo());
        self.rx.poner_cero(0, self.rx.largo());
        for i in 0..ENVIOS {
            self.tx.escribir(i * DESCRIPTOR + 4, self.tx.bus_en((i + 1) % ENVIOS * DESCRIPTOR) as u32);
        }
        for i in 0..RECEPCIONES {
            let d = i * DESCRIPTOR;
            let bus = self.bufer_rx.bus(i);
            self.rx.escribir(d + 4, self.rx.bus_en((i + 1) % RECEPCIONES * DESCRIPTOR) as u32);
            self.rx.escribir(d + 8, bus as u32);
            self.rx.escribir(d + 12, (bus >> 32) as u32);
            // Las dos sumas del chip empiezan tras la cabecera Ethernet.
            self.rx.escribir(d + 28, 14u32 | 14 << 16);
            self.reponer(i);
        }
        let trozo = (self.ram / (usize::from(self.puertos) * 2)) & !7;
        self.preparar_cola(Q_R1, 0, trozo, self.rx.bus());
        self.preparar_cola(Q_XA1, trozo, trozo, self.tx.bus());
        dma::publicar();
        self.regs.escribir8(cola(Q_R1, Q_CSR), CSR_START | CSR_IRQ_CL_F);
        self.aplicar_filtro();
        self.regs.escribir32(B0_IMSK, self.mascara);
        self.regs.asentar(B0_IMSK);
        Ok(())
    }

    fn parar(&mut self) {
        let r = &self.regs;
        r.escribir32(B0_IMSK, 0);
        r.asentar(B0_IMSK);
        r.escribir8(GMAC_IRQ_MSK, 0);
        self.poner_gm(GM_GP_CTRL, self.gm(GM_GP_CTRL) & !(GM_GPCR_TX_ENA | GM_GPCR_RX_ENA));
        r.escribir8(cola(Q_XA1, Q_CSR), CSR_STOP);
        r.escribir32(cola(Q_XA1, Q_CSR), CSR_SET_RESET);
        r.escribir8(memoria(Q_XA1, RB_CTRL), RB_RST_SET);
        r.escribir8(cola(Q_R1, Q_CSR), CSR_STOP);
        r.escribir8(memoria(Q_R1, RB_CTRL), RB_RST_SET | RB_DIS_OP_MD);
        r.escribir32(cola(Q_R1, Q_CSR), CSR_SET_RESET);
        r.escribir8(RX_GMF_CTRL_T, GMF_RST_SET as u8);
        r.escribir8(TX_GMF_CTRL_T, GMF_RST_SET as u8);
    }

    fn leer_enlace(&self) -> Result<EstadoEnlace, Fallo> {
        let s = Phy(&self.regs).leer(PHY_PHY_STAT)?;
        let resuelto = matches!(self.negociar, Negociar::Fijo(..)) || s & PHY_PS_RESUELTO != 0;
        if s == u16::MAX || s & PHY_PS_LINK_UP == 0 || !resuelto {
            return Ok(EstadoEnlace::default());
        }
        let velocidad = match s >> 14 {
            2 => 1000,
            1 => 100,
            _ => 10,
        };
        Ok(EstadoEnlace { arriba: true, velocidad, duplex: if s & PHY_PS_FULL != 0 { 2 } else { 1 } })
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
            // Sin pausa acordada, o a menos de 1000 en semidúplex, se apaga.
            let pausas = Phy(&self.regs).leer(PHY_PHY_STAT).is_ok_and(|s| s & PHY_PS_PAUSAS != 0);
            let con_pausa = pausas && (nuevo.velocidad >= 1000 || nuevo.duplex == 2);
            self.regs.escribir32(GMAC_CTRL, if con_pausa { GMC_PAUSE_ON } else { GMC_PAUSE_OFF });
            self.regs.escribir8(GMAC_IRQ_MSK, GM_IS_RX_FF_OR | GM_IS_TX_FF_UR);
            self.poner_gm(GM_GP_CTRL, self.gm(GM_GP_CTRL) | GM_GPCR_RX_ENA | GM_GPCR_TX_ENA);
            if let Err(f) = Phy(&self.regs).escribir(PHY_INT_MASK, PHY_IS_NORMAL) {
                self.diario.anotar(format!("armar el aviso del PHY: {}", f));
            }
        } else {
            self.poner_gm(GM_GP_CTRL, self.gm(GM_GP_CTRL) & !(GM_GPCR_RX_ENA | GM_GPCR_TX_ENA));
            if let Err(f) = self.iniciar_phy() {
                self.diario.avisar(format!("volver a preparar el PHY: {}", f));
            }
        }
        Some(nuevo)
    }

    fn reiniciar(&mut self, motivo: &str) {
        self.reinicios += 1;
        self.contadores.tx_errores += self.anillo.en_uso() as u64;
        self.diario.avisar(format!("{}: se reinicia la tarjeta", motivo));
        self.parar();
        if let Err(f) = self.reiniciar_chip().and_then(|()| self.arrancar()) {
            self.diario.avisar(format!("el reinicio falló: {}", f));
        }
        self.enlace = EstadoEnlace::default();
    }

    fn recoger_envios(&mut self) {
        self.regs.escribir8(cola(Q_XA1, Q_CSR), CSR_IRQ_CL_F);
        while let Some(i) = self.anillo.cola() {
            if self.tx.leer32(i * DESCRIPTOR) & BMU_OWN != 0 {
                break;
            }
            self.anillo.soltar();
        }
    }

    fn recibir(&mut self, tramas: &mut Vec<Trama>) -> bool {
        self.regs.escribir8(cola(Q_R1, Q_CSR), CSR_IRQ_CL_F);
        let mut quedan = true;
        for _ in 0..TRAMAS_POR_VUELTA.min(RECEPCIONES) {
            let d = self.rx_sig * DESCRIPTOR;
            let control = self.rx.leer32(d);
            if control & BMU_OWN != 0 {
                quedan = false;
                break;
            }
            dma::recoger();
            let estado = self.rx.leer32(d + 16);
            let largo = (control & 0xffff) as usize;
            let buena = control & (BMU_EOF | BMU_STF) == BMU_EOF | BMU_STF
                && (14..=self.mtu + 18).contains(&largo)
                && estado & GMR_FS_ERRORES == 0
                && estado & GMR_FS_RX_OK != 0
                && (estado >> 16) as usize == largo;
            if buena {
                let mut datos = Vec::with_capacity(largo);
                self.bufer_rx.leer(self.rx_sig, 0, largo, &mut datos);
                self.contadores.rx_tramas += 1;
                self.contadores.rx_bytes += datos.len() as u64;
                tramas.push(Trama { datos, suma: Suma::SinComprobar, vlan: None, cola: 0 });
            } else {
                self.contadores.rx_errores += 1;
            }
            self.reponer(self.rx_sig);
            self.rx_sig = (self.rx_sig + 1) % RECEPCIONES;
        }
        dma::publicar();
        self.regs.escribir8(cola(Q_R1, Q_CSR), CSR_START);
        quedan
    }

    fn errores_del_mac(&mut self) {
        let estado = self.regs.leer8(GMAC_IRQ_SRC);
        if estado & GM_IS_RX_FF_OR != 0 {
            self.contadores.rx_perdidas += 1;
            self.regs.escribir8(RX_GMF_CTRL_T, GMF_CLI_RX_FO as u8);
        }
        if estado & GM_IS_TX_FF_UR != 0 {
            self.contadores.tx_errores += 1;
            self.regs.escribir8(TX_GMF_CTRL_T, GMF_CLI_TX_FU as u8);
        }
    }

    fn error_de_hardware(&mut self) {
        let e = self.regs.leer32(B0_HWE_ISRC);
        self.diario.avisar(format!("error de hardware (HWE_ISRC {:#010x})", e));
        if e & 1 << 5 != 0 {
            self.regs.escribir16(B3_RI_CTRL, RI_CLR_RD_PERR);
        }
        if e & 1 << 4 != 0 {
            self.regs.escribir16(B3_RI_CTRL, RI_CLR_WR_PERR);
        }
        if e & 1 << 3 != 0 {
            self.regs.escribir8(TX_GMF_CTRL_T, GMF_CLI_TX_PE as u8);
        }
        if e & 1 << 1 != 0 {
            self.regs.escribir32(cola(Q_R1, Q_CSR), CSR_IRQ_CL_P);
        }
        self.reiniciar("error de bus o de paridad");
        // Si sigue puesto, se deja de avisar por él.
        if self.regs.leer32(B0_HWE_ISRC) & IS_IRQ_STAT != 0 {
            self.mascara &= !IS_HW_ERR;
            self.regs.escribir32(B0_IMSK, self.mascara);
        }
    }

    fn contador(&self, desde: usize) -> u64 {
        u64::from(self.gm(GM_MIB + desde)) | u64::from(self.gm(GM_MIB + desde + 4)) << 16
    }

    /// Deja el puerto a 10/100 con la unidad de despertar armada.
    fn armar_despertar(&mut self) -> Result<(), Fallo> {
        let r = &self.regs;
        r.escribir16(B0_CTST, u16::from(CS_RST_CLR));
        r.escribir16(GMAC_LINK_CTRL, GMLC_RST_CLR);
        r.escribir8(B0_POWER_CTRL, PC_VAUX_ENA | PC_VCC_ENA | PC_VAUX_ON | PC_VCC_OFF);
        if self.lite_a3() {
            r.cambiar32(B2_GP_IO, GP_IO_9, GP_DIR_9);
        }
        let gphy = GPC_DIS_SLEEP | GPC_MODO | GPC_ANEG_1;
        r.escribir32(GPHY_CTRL, gphy | GPC_RST_SET);
        r.escribir32(GPHY_CTRL, gphy | GPC_RST_CLR);
        r.escribir32(GMAC_CTRL, GMC_RST_CLR);
        let mut phy = Phy(r);
        phy.escribir(mii::ANAR, 1 << 0 | 1 << 5 | 1 << 6 | 1 << 7 | 1 << 8)?;
        phy.escribir(mii::GBCR, 0)?;
        phy.escribir(mii::BMCR, PHY_CT_RESET | PHY_CT_SP100 | PHY_CT_ANE | PHY_CT_RE_CFG | PHY_CT_DUP_MD)?;
        self.poner_gm(GM_GP_CTRL, GM_GPCR_SIN_PAUSA | GM_GPCR_TX_ENA | GM_GPCR_RX_ENA | GM_GPCR_DUP_FULL);
        r.copiar_a(WOL_MAC_ADDR, &self.mac);
        r.escribir16(WOL_CTRL_STAT, 1 << 12);
        // Cambio de enlace (11 y 5), paquete mágico (9 y 3); patrones apagados.
        let mut c = 1 << 6 | 1 << 0;
        c |= if self.despertar.enlace { 1 << 11 | 1 << 5 } else { 1 << 10 | 1 << 4 };
        c |= if self.despertar.magico { 1 << 9 | 1 << 3 } else { 1 << 8 | 1 << 2 };
        r.escribir16(WOL_CTRL_STAT, c);
        r.escribir8(RX_GMF_CTRL_T, GMF_RST_SET as u8);
        Ok(())
    }

    fn apagar_phy(&self) -> Result<(), Fallo> {
        let mut phy = Phy(&self.regs);
        let v = phy.leer(PHY_PHY_CTRL)?;
        phy.escribir(PHY_PHY_CTRL, v | PHY_PC_POL_R_DIS)?;
        let v = phy.leer(mii::BMCR)?;
        phy.escribir(mii::BMCR, v | PHY_CT_RESET)?;
        let v = phy.leer(mii::BMCR)?;
        phy.escribir(mii::BMCR, v | PHY_CT_PDOWN)?;
        self.regs.escribir8(GPHY_CTRL, GPC_RST_SET as u8);
        self.regs.escribir8(GMAC_CTRL, GMC_RST_SET as u8);
        Ok(())
    }
}

impl Drop for Skge {
    fn drop(&mut self) {
        if !self.ausente {
            self.parar();
        }
        let _ = self.aparato.bus_maestro(false);
    }
}

impl Comun for Skge {
    fn describir(&self) -> String {
        format!(
            "{} rev {}\nMAC {}; {}; MTU {}\ninterrupción {}; ISRC {:#010x}, HWE {:#010x}, GP_CTRL {:#06x}\nenvíos en cola {}; reinicios {}\n",
            self.nombre(),
            self.rev,
            mac::texto(&self.mac),
            self.enlace.texto(),
            self.mtu,
            self.vectores.as_ref().map_or("ninguna", |v| v.nombre()),
            self.regs.leer32(B0_ISRC),
            self.regs.leer32(B0_HWE_ISRC),
            self.gm(GM_GP_CTRL),
            self.anillo.en_uso(),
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
        self.parar();
        let _ = self.aparato.bus_maestro(false);
        let despierta = self.despertar.magico || self.despertar.enlace;
        let hecho = if despierta { self.armar_despertar() } else { self.apagar_phy() };
        if let Err(f) = hecho {
            notas.push(format!("preparar la tarjeta para dormir: {}", f));
        }
        if despierta {
            match energia::pme(&Pci::de(&self.aparato), true) {
                Ok(()) => notas.push(String::from("despertar por red armado")),
                Err(f) => notas.push(format!("despertar por red: {}", f)),
            }
        }
        notas.push(String::from("colas paradas y bus maestro apagado"));
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let perdidas = self.anillo.en_uso();
        Pci::de(&self.aparato).despertar()?;
        if self.regs.leer8(B2_CHIP_ID) != self.modelo {
            self.ausente = true;
            return Err(Fallo::ausente("reanudar"));
        }
        let _ = energia::pme(&Pci::de(&self.aparato), false);
        self.vectores = None;
        self.vectores = Some(pedir_vectores(&self.aparato, &self.avisos)?);
        self.enlace = EstadoEnlace::default();
        self.reiniciar_chip()?;
        self.aparato.bus_maestro(true).con("encender el bus maestro al reanudar")?;
        self.arrancar()?;
        self.suspendido = false;
        Ok(Reanudacion { retomado: true, perdidas, notas: alloc::vec![String::from("tarjeta reiniciada y vuelta a programar")] })
    }
}

impl ControladorRed for Skge {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn chip(&self) -> String {
        String::from(self.nombre())
    }

    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if self.suspendido || self.ausente {
            return None;
        }
        if self.regs.leer8(B2_CHIP_ID) != self.modelo {
            self.ausente = true;
            self.enlace = EstadoEnlace::default();
            return Some(self.enlace);
        }
        self.recoger_envios();
        let marca = self.anillo.cola().unwrap_or(0);
        if self.enlace.arriba && self.vigia.colgado(self.anillo.en_uso(), marca) {
            self.reiniciar("la cola de envío no avanza hace 5 s");
            return Some(self.enlace);
        }
        self.mirar_enlace()
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Novedades {
        let mut novedades = Novedades::default();
        if self.suspendido || self.ausente {
            return novedades;
        }
        // Leer este registro enmascara la línea hasta escribir `B0_IMSK`.
        let leido = self.regs.leer32(B0_SP_ISRC);
        if leido == u32::MAX && self.regs.leer8(B2_CHIP_ID) != self.modelo {
            self.ausente = true;
            return novedades;
        }
        let estado = leido & self.mascara;
        let mut quedan = false;
        if estado != 0 {
            self.contadores.interrupciones += 1;
        }
        if estado & IS_EXT_REG != 0 {
            let _ = Phy(&self.regs).leer(PHY_INT_STAT);
            novedades.enlace = self.mirar_enlace();
        }
        self.recoger_envios();
        quedan |= self.recibir(&mut novedades.tramas);
        if estado & IS_PA_TO_TX1 != 0 {
            self.regs.escribir16(B3_PA_CTRL, PA_CLR_TO_TX1);
        }
        if estado & IS_PA_TO_RX1 != 0 {
            self.contadores.rx_perdidas += 1;
            self.regs.escribir16(B3_PA_CTRL, PA_CLR_TO_RX1);
        }
        if estado & IS_MAC1 != 0 {
            self.errores_del_mac();
        }
        if estado & IS_HW_ERR != 0 {
            self.error_de_hardware();
        }
        self.regs.escribir32(B0_IMSK, self.mascara);
        self.regs.asentar(B0_IMSK);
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
        if envio.cola != 0 || envio.vlan.is_some() || envio.segmentar.is_some() || !cabeceras::envio_coherente(envio) {
            return Err(ErrorTx::NoSoportado);
        }
        let n = envio.datos.len();
        if n < 14 || n > self.mtu + 18 {
            return Err(ErrorTx::Medida);
        }
        let mut tipo = BMU_CHECK;
        let (mut escribir, mut desde) = (0u16, 0u16);
        if let Some(s) = envio.suma {
            // Al revés de lo que dicen los nombres, salvo UDP en la primera revisión.
            let udp = ethernet_comun::Cabeceras::de(envio.datos).is_some_and(|c| c.protocolo == 17);
            tipo = if udp && self.rev == 0 && self.modelo == CHIP_ID_YUKON { BMU_TCP_CHECK } else { BMU_UDP_CHECK };
            (escribir, desde) = (s.lugar, s.desde);
        }
        // La trama corta se rellena hasta los 60 bytes.
        let total = n.max(60);
        let trozos = total.div_ceil(BUFER_TX);
        self.recoger_envios();
        if self.anillo.libres() < trozos {
            return Err(ErrorTx::ColaLlena);
        }
        let mut primero = None;
        let mut hecho = 0;
        for t in 0..trozos {
            let parte = BUFER_TX.min(total - hecho);
            let i = self.anillo.tomar().ok_or(ErrorTx::ColaLlena)?;
            let copiar = parte.min(n.saturating_sub(hecho));
            self.bufer_tx.limpiar(i, parte);
            if copiar != 0 {
                self.bufer_tx.escribir(i, 0, &envio.datos[hecho..hecho + copiar]);
            }
            hecho += parte;
            let d = i * DESCRIPTOR;
            let bus = self.bufer_tx.bus(i);
            self.tx.escribir(d + 8, bus as u32);
            self.tx.escribir(d + 12, (bus >> 32) as u32);
            self.tx.escribir(d + 16, 0u32);
            self.tx.escribir(d + 20, 0u32);
            self.tx.escribir(d + 24, u32::from(escribir) | u32::from(desde) << 16);
            let mut control = BMU_SW | tipo | parte as u32;
            if t + 1 == trozos {
                control |= BMU_EOF | BMU_IRQ_EOF;
            }
            if t == 0 {
                // El primero se entrega al final, con los demás ya listos.
                primero = Some((d, control | BMU_STF));
            } else {
                self.tx.escribir(d, control | BMU_OWN);
            }
        }
        if let Some((d, control)) = primero {
            dma::publicar();
            self.tx.escribir(d, control | BMU_OWN);
        }
        dma::publicar();
        self.regs.escribir8(cola(Q_XA1, Q_CSR), CSR_START);
        self.contadores.tx_tramas += 1;
        self.contadores.tx_bytes += n as u64;
        Ok(())
    }

    fn capacidades(&self) -> Capacidades {
        let diez = velocidades::M10 | velocidades::M100;
        Capacidades {
            mtu_maximo: MTU_MAXIMO as u16,
            suma_envio: true,
            filtro: true,
            promiscuo: true,
            velocidades: if self.cobre { diez | velocidades::G1 } else { velocidades::G1 },
            despierta_magico: true,
            despierta_enlace: true,
            ..Capacidades::default()
        }
    }

    fn contadores(&self) -> Contadores {
        let mut c = self.contadores.clone();
        for (nombre, desde) in [
            ("CRC", 32),
            ("fragmentos", 88),
            ("demasiado largas", 152),
            ("charlas", 160),
            ("desbordes del FIFO", 176),
            ("colisiones tardías", 312),
            ("abortadas por colisiones", 320),
            ("faltas de datos al enviar", 344),
        ] {
            c.otros.push((String::from(nombre), self.contador(desde)));
        }
        c.otros.push((String::from("reinicios"), self.reinicios));
        c
    }

    fn fijar_mac(&mut self, m: [u8; 6]) -> Result<(), Fallo> {
        if !mac::valida(&m) {
            return Err(Fallo::no_soportado("usar como propia una dirección de grupo o vacía"));
        }
        self.mac = m;
        self.poner_mac();
        Ok(())
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        let mtu = usize::from(mtu);
        if !(68..=MTU_MAXIMO).contains(&mtu) {
            return Err(Fallo::no_soportado("ese MTU"));
        }
        self.parar();
        self.bufer_rx = Buferes::nuevos(&self.dma, RECEPCIONES, largo_rx(mtu))?;
        self.mtu = mtu;
        self.enlace = EstadoEnlace::default();
        self.arrancar()
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.filtro = filtro.clone();
        self.aplicar_filtro();
        Ok(())
    }

    fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        match vlan {
            None => Ok(()),
            Some(_) => Err(Fallo::no_soportado("quitar o filtrar etiquetas VLAN en el chip Yukon")),
        }
    }

    fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        if !self.cobre && !matches!(como, Negociar::Todo) {
            return Err(Fallo::no_soportado("elegir velocidad en una tarjeta de fibra"));
        }
        self.negociar = como;
        self.poner_gm(GM_GP_CTRL, self.control_general());
        self.enlace = EstadoEnlace::default();
        self.iniciar_phy()
    }

    fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        self.despertar = que;
        Ok(())
    }
}
