//! Módulo de los Marvell Yukon-2 (88E80xx y las tarjetas SysKonnect y D-Link que
//! los llevan). Envía y recibe por listas de elementos de 8 bytes y el chip
//! informa de todo en una lista de estado. Se maneja el primer puerto.
//! Fuentes: investigación I-080.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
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
use controlador::{Avisos, Con, Contexto, Fallo, Regla};
use ethernet_comun::mii::Mdio;
use ethernet_comun::{Buferes, Cabeceras, SOBRECARGA, TRAMAS_POR_VUELTA, Vigia, cabeceras, energia, mac};

use chip::{Modelo, Phy};
use regs::*;

controlador::modulo! {
    nombre: "ctl-red-sky2",
    familia: Red,
    reglas: &[
        Regla::pci(0x1148, 0x9000), Regla::pci(0x1148, 0x9e00), Regla::pci(0x1148, 0x9e01),
        Regla::pci(0x1186, 0x4001), Regla::pci(0x1186, 0x4b00), Regla::pci(0x1186, 0x4b02),
        Regla::pci(0x1186, 0x4b03),
        Regla::pci(0x11ab, 0x4340), Regla::pci(0x11ab, 0x4341), Regla::pci(0x11ab, 0x4342),
        Regla::pci(0x11ab, 0x4343), Regla::pci(0x11ab, 0x4344), Regla::pci(0x11ab, 0x4345),
        Regla::pci(0x11ab, 0x4346), Regla::pci(0x11ab, 0x4347), Regla::pci(0x11ab, 0x4350),
        Regla::pci(0x11ab, 0x4351), Regla::pci(0x11ab, 0x4352), Regla::pci(0x11ab, 0x4353),
        Regla::pci(0x11ab, 0x4354), Regla::pci(0x11ab, 0x4355), Regla::pci(0x11ab, 0x4356),
        Regla::pci(0x11ab, 0x4357), Regla::pci(0x11ab, 0x435a), Regla::pci(0x11ab, 0x4360),
        Regla::pci(0x11ab, 0x4361), Regla::pci(0x11ab, 0x4362), Regla::pci(0x11ab, 0x4363),
        Regla::pci(0x11ab, 0x4364), Regla::pci(0x11ab, 0x4365), Regla::pci(0x11ab, 0x4366),
        Regla::pci(0x11ab, 0x4367), Regla::pci(0x11ab, 0x4368), Regla::pci(0x11ab, 0x4369),
        Regla::pci(0x11ab, 0x436a), Regla::pci(0x11ab, 0x436b), Regla::pci(0x11ab, 0x436c),
        Regla::pci(0x11ab, 0x436d), Regla::pci(0x11ab, 0x4370), Regla::pci(0x11ab, 0x4373),
        Regla::pci(0x11ab, 0x4380), Regla::pci(0x11ab, 0x4381), Regla::pci(0x11ab, 0x4382),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const ENVIOS: usize = 512;
const LISTA_RX: usize = 1024;
const RECEPCIONES: usize = 128;
const ESTADOS: usize = 2048;
const BUFER_TX: usize = 2048;

fn largo_rx(mtu: usize) -> usize {
    (mtu + SOBRECARGA).next_multiple_of(8)
}

/// Un elemento de lista: dirección o dato, largo, control y operación.
fn elemento(lista: &Coherente, i: usize, dato: u32, largo: u16, control: u8, operacion: u8) {
    lista.escribir(i * 8, dato);
    lista.escribir(i * 8 + 4, u32::from(largo) | u32::from(control) << 16 | u32::from(operacion | HW_OWNER) << 24);
}

struct Sky2 {
    regs: Registros,
    modelo: Modelo,
    pcie: bool,
    vectores: Option<Vectores>,
    aparato: Aparato,
    avisos: Avisos,
    diario: Diario,
    dma: Dma,
    lista_tx: Coherente,
    lista_rx: Coherente,
    estados: Coherente,
    bufer_tx: Buferes,
    bufer_rx: Buferes,
    tx: Anillo,
    rx_pon: usize,
    rx_sig: usize,
    estado_sig: usize,
    etiqueta: Option<u16>,
    mac: [u8; 6],
    enlace: EstadoEnlace,
    mtu: usize,
    errores_hw: u32,
    filtro: Filtro,
    vlan: Option<Vec<u16>>,
    negociar: Negociar,
    despertar: Despertar,
    vigia: Vigia,
    contadores: Contadores,
    reinicios: u64,
    suspendido: bool,
    ausente: bool,
}

fn pedir_vectores(aparato: &Aparato, avisos: &Avisos) -> Result<Vectores, Fallo> {
    Vectores::pedir_de(aparato, avisos, 0, 1, 1, &[ModoInterrupcion::Msi, ModoInterrupcion::Linea])
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let aparato = aparato.pci()?;
    let pci = Pci::de(&aparato);
    pci.despertar()?;
    let pcie = pci.tamanos_pcie()?.is_some();
    let regs = Registros::bar(&aparato, 0, 0x4000)?;
    if regs.leer8(B2_CHIP_ID) == u8::MAX {
        return Err(Fallo::ausente("leer el identificador del chip"));
    }
    regs.escribir8(B0_CTST, CS_RST_CLR);
    let modelo = Modelo::leer(&regs)?;
    let doble = regs.leer8(B2_Y2_HW_RES) & CFG_DUAL_MAC_MSK == CFG_DUAL_MAC_MSK
        && regs.leer8(B2_Y2_CLK_GATE) & Y2_STATUS_LNK2_INAC == 0;
    // Todo por debajo de 4 GiB: las listas no llevan la parte alta.
    let dma = Dma::nuevo(&aparato, 32)?;
    let vectores = pedir_vectores(&aparato, &avisos)?;
    let mut chip = Sky2 {
        vectores: Some(vectores),
        lista_tx: dma.coherente(ENVIOS * 8)?,
        lista_rx: dma.coherente(LISTA_RX * 8)?,
        estados: dma.coherente(ESTADOS * 8)?,
        bufer_tx: Buferes::nuevos(&dma, ENVIOS, BUFER_TX)?,
        bufer_rx: Buferes::nuevos(&dma, RECEPCIONES, largo_rx(1500))?,
        regs,
        modelo,
        pcie,
        aparato,
        avisos,
        diario: Diario::nuevo("sky2"),
        dma,
        tx: Anillo::nuevo(ENVIOS),
        rx_pon: 0,
        rx_sig: 0,
        estado_sig: 0,
        etiqueta: None,
        mac: [0; 6],
        enlace: EstadoEnlace::default(),
        mtu: 1500,
        errores_hw: 0,
        filtro: Filtro { todos_los_grupos: true, ..Filtro::default() },
        vlan: None,
        negociar: Negociar::Todo,
        despertar: Despertar::default(),
        vigia: Vigia::default(),
        contadores: Contadores::default(),
        reinicios: 0,
        suspendido: false,
        ausente: false,
    };
    chip.reiniciar_chip()?;
    for (i, b) in chip.mac.iter_mut().enumerate() {
        *b = chip.regs.leer8(B2_MAC_1 + i);
    }
    if !mac::valida(&chip.mac) {
        chip.mac = mac::al_azar();
        diario.avisar(format!("la tarjeta no trae una MAC válida: se usa {}", mac::texto(&chip.mac)));
    }
    diario.anotar(format!(
        "{} rev {}: MAC {}, {}, {} KiB de memoria",
        modelo.nombre(),
        modelo.rev,
        mac::texto(&chip.mac),
        if modelo.fibra { "fibra" } else { "cobre" },
        modelo.memoria_kib
    ));
    if doble {
        diario.avisar("la tarjeta tiene un segundo puerto que este módulo no maneja");
    }
    chip.diario = diario;
    chip.aparato.bus_maestro(true).con("encender el bus maestro")?;
    chip.arrancar()?;
    Ok(Box::new(chip))
}

impl Sky2 {
    fn gm(&self, registro: usize) -> u16 {
        self.regs.leer16(GMAC + registro)
    }

    fn poner_gm(&self, registro: usize, valor: u16) {
        self.regs.escribir16(GMAC + registro, valor);
    }

    /// Reinicia el chip y programa la lista de estado.
    fn reiniciar_chip(&mut self) -> Result<(), Fallo> {
        self.errores_hw = chip::reiniciar(&self.regs, &Pci::de(&self.aparato), &self.modelo, self.pcie)?;
        let r = &self.regs;
        // Silencia el MAC hasta programarlo.
        r.escribir8(GMAC_IRQ_MSK, 0);
        for i in 0..4 {
            self.poner_gm(GM_MC_ADDR_H1 + i * 4, 0);
        }
        self.estados.poner_cero(0, self.estados.largo());
        self.estado_sig = 0;
        dma::publicar();
        r.escribir32(STAT_CTRL, SC_STAT_RST_SET);
        r.escribir32(STAT_CTRL, SC_STAT_RST_CLR);
        r.escribir32(STAT_LIST_ADDR_LO, self.estados.bus() as u32);
        r.escribir32(STAT_LIST_ADDR_HI, (self.estados.bus() >> 32) as u32);
        r.escribir16(STAT_LAST_IDX, (ESTADOS - 1) as u16);
        r.escribir16(STAT_TX_IDX_TH, 10);
        r.escribir8(STAT_FIFO_WM, 16);
        r.escribir8(STAT_FIFO_ISR_WM, if self.modelo.id == YUKON_XL && self.modelo.rev == 0 { 4 } else { 16 });
        let mhz = self.modelo.mhz();
        r.escribir32(STAT_TX_TIMER_INI, mhz * 1000);
        r.escribir32(STAT_ISR_TIMER_INI, mhz * 20);
        r.escribir32(STAT_LEV_TIMER_INI, mhz * 100);
        r.escribir32(STAT_CTRL, SC_STAT_OP_ON);
        r.escribir8(STAT_TX_TIMER_CTRL, TIM_START);
        r.escribir8(STAT_LEV_TIMER_CTRL, TIM_START);
        r.escribir8(STAT_ISR_TIMER_CTRL, TIM_START);
        Ok(())
    }

    fn poner_mac(&self) {
        let m = self.mac;
        for base in [GM_SRC_ADDR_1, GM_SRC_ADDR_2] {
            for i in 0..3 {
                self.poner_gm(base + i * 4, u16::from_le_bytes([m[i * 2], m[i * 2 + 1]]));
            }
        }
    }

    /// Los chips que para las tramas grandes dejan de calcular sumas.
    fn sin_sumas(&self, mtu: usize) -> bool {
        self.modelo.id == YUKON_EC_U && mtu > 1500
    }

    fn iniciar_mac(&mut self) -> Result<(), Fallo> {
        let m = self.modelo;
        let r = &self.regs;
        let pci = Pci::de(&self.aparato);
        r.escribir8(GPHY_CTRL, GPC_RST_SET);
        r.escribir8(GPHY_CTRL, GPC_RST_CLR);
        r.escribir8(GMAC_CTRL, GMC_RST_CLR);
        r.leer16(GMAC_IRQ_SRC);
        r.escribir8(GMAC_IRQ_MSK, GM_IS_RX_FF_OR | GM_IS_TX_FF_UR);
        chip::encender_phy(r, &pci, &m)?;
        chip::iniciar_phy(r, &m, self.negociar, false)?;

        let previo = self.gm(GM_PHY_ADDR);
        self.poner_gm(GM_PHY_ADDR, previo | GM_PAR_MIB_CLR);
        for reg in (GM_MIB..=GM_MIB_FIN).step_by(4) {
            self.gm(reg);
        }
        self.poner_gm(GM_PHY_ADDR, previo);

        self.poner_gm(GM_TX_CTRL, GM_TXCR_VALOR);
        self.poner_gm(GM_RX_CTRL, GM_RXCR_UCF_ENA | GM_RXCR_CRC_DIS | GM_RXCR_MCF_ENA);
        self.poner_gm(GM_TX_FLOW_CTRL, 0xffff);
        self.poner_gm(GM_TX_PARAM, GM_TX_PARAM_VALOR);
        let mut modo = GM_SMOD_BASE | IPG_1000;
        if self.mtu > 1500 {
            modo |= GM_SMOD_JUMBO;
        }
        if m.id == YUKON_EC_U && m.rev == 5 {
            modo |= GM_NEW_FLOW_CTRL;
        }
        self.poner_gm(GM_SERIAL_MODE, modo);
        self.poner_mac();
        for reg in GM_IRQ_MASCARAS {
            self.poner_gm(reg, 0);
        }

        let r = &self.regs;
        r.escribir8(RX_GMF_CTRL_T, GMF_RST_CLR);
        let mut rx = GMF_OPER_ON | GMF_RX_F_FL_ON;
        if matches!(m.id, YUKON_EX | YUKON_FE_P) {
            rx |= GMF_RX_OVER_ON;
        }
        r.escribir32(RX_GMF_CTRL_T, rx);
        r.escribir16(RX_GMF_FL_MSK, if m.id == YUKON_XL { 0 } else { GMR_FS_ERRORES as u16 });
        r.escribir16(RX_GMF_FL_THR, if m.fe_p_a0() { 0x178 } else { RX_GMF_FL_THR_DEF + 1 });
        r.escribir8(TX_GMF_CTRL_T, GMF_RST_CLR);
        r.escribir16(TX_GMF_CTRL_T, GMF_OPER_ON as u16);
        if m.memoria_kib == 0 {
            // Sin memoria propia, las pausas salen del FIFO.
            r.escribir16(RX_GMF_UP_THR, if m.fe_p_a0() { 1568 / 8 } else { 1024 / 8 });
            r.escribir16(RX_GMF_LP_THR, 768 / 8);
            let adelante = m.id == YUKON_EX && m.rev != 1 || m.id >= YUKON_FE_P;
            if !adelante && self.mtu > 1500 {
                r.escribir32(TX_GMF_AE_THR, AE_THR_JUMBO);
                r.escribir32(TX_GMF_CTRL_T, TX_STFW_DIS);
            } else {
                r.escribir32(TX_GMF_CTRL_T, TX_STFW_ENA);
            }
        }
        if m.fe_p_a0() {
            r.cambiar16(TX_GMF_EA, TX_DYN_WM_ENA, 0);
        }
        Ok(())
    }

    /// Reparte la memoria del chip: dos tercios largos para recibir.
    fn repartir_memoria(&self) {
        let total = self.modelo.memoria_kib as u32;
        if total == 0 {
            return;
        }
        let rx = if total < 16 { total / 2 } else { 8 + 2 * (total - 16) / 3 };
        for (q, desde, largo) in [(Q_R1, 0, rx), (Q_XA1, rx, total - rx)] {
            let r = &self.regs;
            let (desde, n) = (desde * 128, largo * 128);
            r.escribir8(memoria(q, RB_CTRL), RB_RST_CLR);
            r.escribir32(memoria(q, RB_START), desde);
            r.escribir32(memoria(q, RB_END), desde.saturating_add(n).saturating_sub(1));
            r.escribir32(memoria(q, RB_WP), desde);
            r.escribir32(memoria(q, RB_RP), desde);
            if q == Q_R1 {
                r.escribir32(memoria(q, RB_RX_UTHP), n - n / 4);
                r.escribir32(memoria(q, RB_RX_LTHP), n / 2);
                r.escribir32(memoria(q, RB_RX_UTPP), n.saturating_sub(8192 / 8));
                r.escribir32(memoria(q, RB_RX_LTPP), n / 4);
            } else {
                r.escribir8(memoria(q, RB_CTRL), RB_ENA_STFWD);
            }
            r.escribir8(memoria(q, RB_CTRL), RB_ENA_OP_MD);
            r.leer8(memoria(q, RB_CTRL));
        }
        self.regs.escribir8(memoria(Q_XS1, RB_CTRL), RB_RST_SET);
    }

    fn iniciar_cola(&self, q: usize, lista: u64, ultimo: usize) {
        let r = &self.regs;
        r.escribir32(precarga(q, PREF_CTRL), PREF_RST_SET);
        r.escribir32(precarga(q, PREF_CTRL), PREF_RST_CLR);
        r.escribir32(precarga(q, PREF_ADDR_HI), (lista >> 32) as u32);
        r.escribir32(precarga(q, PREF_ADDR_LO), lista as u32);
        r.escribir16(precarga(q, PREF_LAST_IDX), ultimo as u16);
        r.escribir32(precarga(q, PREF_CTRL), PREF_OP_ON);
        r.leer32(precarga(q, PREF_CTRL));
    }

    fn preparar_cola(&self, q: usize) {
        let r = &self.regs;
        r.escribir32(cola(q, Q_CSR), BMU_CLR_RESET);
        r.escribir32(cola(q, Q_CSR), BMU_OPER_INIT);
        r.escribir32(cola(q, Q_CSR), BMU_FIFO_OP_ON);
        r.escribir32(cola(q, Q_WM), BMU_WM_DEFAULT);
    }

    /// Añade a la lista de recepción el búfer `i`.
    fn dar_bufer(&mut self, i: usize) {
        let bus = self.bufer_rx.bus(i) as u32;
        elemento(&self.lista_rx, self.rx_pon, bus, largo_rx(self.mtu) as u16, 0, OP_PACKET);
        self.rx_pon = (self.rx_pon + 1) % LISTA_RX;
    }

    fn avisar_recepcion(&self) {
        dma::publicar();
        self.regs.escribir16(precarga(Q_R1, PREF_PUT_IDX), self.rx_pon as u16);
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.iniciar_mac()?;
        self.repartir_memoria();
        let m = self.modelo;
        self.tx.vaciar();
        (self.rx_pon, self.rx_sig, self.etiqueta) = (0, 0, None);
        self.vigia.reiniciar();
        self.lista_tx.poner_cero(0, self.lista_tx.largo());
        self.lista_rx.poner_cero(0, self.lista_rx.largo());

        self.preparar_cola(Q_XA1);
        let r = &self.regs;
        if m.id == YUKON_EX && m.rev == 2 {
            r.escribir32(cola(Q_XA1, Q_TEST), F_TX_CHK_AUTO_OFF);
        }
        if m.id == YUKON_EC_U && m.rev == 1 {
            r.escribir16(cola(Q_XA1, Q_AL), ECU_TXFF_LEV);
        }
        self.iniciar_cola(Q_XA1, self.lista_tx.bus(), ENVIOS - 1);
        // La parte alta de las direcciones, que es cero en toda la lista.
        if let Some(i) = self.tx.tomar() {
            elemento(&self.lista_tx, i, 0, 0, 0, OP_ADDR64);
        }
        self.aplicar_vlan();

        self.preparar_cola(Q_R1);
        let r = &self.regs;
        if self.pcie {
            r.escribir32(cola(Q_R1, Q_WM), BMU_WM_PEX);
        }
        if m.id == YUKON_EC_U && m.rev > 1 {
            r.escribir32(cola(Q_R1, Q_TEST), F_M_RX_RAM_DIS);
        }
        self.iniciar_cola(Q_R1, self.lista_rx.bus(), LISTA_RX - 1);
        if !m.le_nuevos() {
            // La suma suelta de estos chips no se aprovecha.
            r.escribir32(cola(Q_R1, Q_CSR), BMU_DIS_RX_CHKSUM);
        }
        elemento(&self.lista_rx, 0, 0, 0, 0, OP_ADDR64);
        self.rx_pon = 1;
        for i in 0..RECEPCIONES {
            self.dar_bufer(i);
        }
        let r = &self.regs;
        let umbral = (largo_rx(self.mtu) - 8) / 4;
        if umbral > 0x1ff {
            r.escribir32(RX_GMF_CTRL_T, RX_TRUNC_OFF);
        } else {
            r.escribir16(RX_GMF_TR_THR, umbral as u16);
            r.escribir32(RX_GMF_CTRL_T, RX_TRUNC_ON);
        }
        self.avisar_recepcion();
        let r = &self.regs;
        if matches!(m.id, YUKON_EX | YUKON_SUPR) {
            r.escribir32(RX_GMF_CTRL_T, RX_MACSEC_FLUSH_OFF);
        }
        if m.id >= YUKON_SUPR {
            r.escribir16(RX_GMF_FL_CTRL, RX_IPV6_MOV);
            r.escribir32(cola(Q_XA1, Q_TEST), TBMU_TEST_ARREGLOS);
        }
        self.aplicar_filtro();
        self.regs.escribir32(B0_IMSK, self.mascara());
        self.regs.asentar(B0_IMSK);
        Ok(())
    }

    fn mascara(&self) -> u32 {
        Y2_IS_HW_ERR | Y2_IS_STAT_BMU | Y2_IS_IRQ_PHY1 | Y2_IS_IRQ_MAC1 | Y2_IS_CHK_RX1 | Y2_IS_CHK_TXA1
    }

    fn parar(&mut self) {
        let r = &self.regs;
        r.escribir32(B0_IMSK, 0);
        r.asentar(B0_IMSK);
        r.escribir8(GMAC_IRQ_MSK, 0);
        self.poner_gm(GM_GP_CTRL, self.gm(GM_GP_CTRL) & !(GM_GPCR_TX_ENA | GM_GPCR_RX_ENA));
        r.escribir32(cola(Q_XA1, Q_CSR), BMU_STOP);
        r.escribir32(cola(Q_R1, Q_CSR), BMU_STOP);
        for q in [Q_XA1, Q_R1] {
            r.escribir32(precarga(q, PREF_CTRL), PREF_RST_SET);
            r.escribir32(cola(q, Q_CSR), BMU_RST_SET);
            r.escribir8(memoria(q, RB_CTRL), RB_RST_SET);
        }
        r.escribir8(RX_GMF_CTRL_T, GMF_RST_SET);
        r.escribir8(TX_GMF_CTRL_T, GMF_RST_SET);
    }

    fn aplicar_vlan(&self) {
        let r = &self.regs;
        if self.modelo.fe_p_a0() {
            return;
        }
        r.escribir32(TX_GMF_CTRL_T, TX_VLAN_TAG_ON);
        r.escribir32(RX_GMF_CTRL_T, if self.vlan.is_some() { RX_VLAN_STRIP_ON } else { RX_VLAN_STRIP_OFF });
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

    fn leer_enlace(&self) -> Result<EstadoEnlace, Fallo> {
        let s = Phy(&self.regs).leer(PHY_PHY_STAT)?;
        let resuelto = matches!(self.negociar, Negociar::Fijo(..)) || s & PHY_PS_RESUELTO != 0;
        if s == u16::MAX || s & PHY_PS_LINK_UP == 0 || !resuelto {
            return Ok(EstadoEnlace::default());
        }
        let velocidad = match s >> 14 {
            2 if self.modelo.gigabit() => 1000,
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
            let separacion = if nuevo.velocidad > 100 { IPG_1000 } else { IPG_10_100 };
            self.poner_gm(GM_SERIAL_MODE, self.gm(GM_SERIAL_MODE) & !0x1f | separacion);
            let pausas = Phy(&self.regs).leer(PHY_PHY_STAT).is_ok_and(|s| s & PHY_PS_PAUSAS != 0);
            let con_pausa = pausas && (nuevo.velocidad >= 1000 || nuevo.duplex == 2);
            self.regs.escribir8(GMAC_CTRL, if con_pausa { GMC_PAUSE_ON } else { GMC_PAUSE_OFF });
            self.poner_gm(GM_GP_CTRL, self.gm(GM_GP_CTRL) | GM_GPCR_RX_ENA | GM_GPCR_TX_ENA);
            if let Err(f) = Phy(&self.regs).escribir(PHY_INT_MASK, PHY_IS_NORMAL) {
                self.diario.anotar(format!("armar el aviso del PHY: {}", f));
            }
        } else {
            self.poner_gm(GM_GP_CTRL, self.gm(GM_GP_CTRL) & !(GM_GPCR_RX_ENA | GM_GPCR_TX_ENA));
            if let Err(f) = chip::iniciar_phy(&self.regs, &self.modelo, self.negociar, false) {
                self.diario.avisar(format!("volver a preparar el PHY: {}", f));
            }
        }
        Some(nuevo)
    }

    fn reiniciar(&mut self, motivo: &str) {
        self.reinicios += 1;
        self.contadores.tx_errores += self.tx.en_uso() as u64;
        self.diario.avisar(format!("{}: se reinicia la tarjeta", motivo));
        self.parar();
        self.enlace = EstadoEnlace::default();
        if let Err(f) = self.reiniciar_chip().and_then(|()| self.arrancar()) {
            self.diario.avisar(format!("el reinicio falló: {}", f));
        }
    }

    /// Recorre la lista de estado: envíos terminados y tramas recibidas.
    fn atender_estados(&mut self, tramas: &mut Vec<Trama>) -> bool {
        let mut recibidas = 0;
        let mut repuestos = false;
        let mut quedan = true;
        for _ in 0..ESTADOS {
            if recibidas >= TRAMAS_POR_VUELTA.min(RECEPCIONES) {
                break;
            }
            let d = self.estado_sig * 8;
            let alta = self.estados.leer32(d + 4);
            let operacion = (alta >> 24) as u8;
            if operacion & HW_OWNER == 0 {
                quedan = false;
                break;
            }
            dma::recoger();
            let dato = self.estados.leer32(d);
            let largo = alta as u16;
            let css = (alta >> 16) as u8;
            self.estados.escribir(d + 4, 0u32);
            self.estado_sig = (self.estado_sig + 1) % ESTADOS;
            match operacion & !HW_OWNER {
                OP_RXSTAT => {
                    recibidas += 1;
                    self.recibir(largo, dato, css, tramas);
                    repuestos = true;
                }
                // La etiqueta llega en orden de red, antes de su trama.
                OP_RXVLAN | OP_RXCHKSVLAN => self.etiqueta = Some(largo.swap_bytes()),
                OP_RXCHKS | OP_RSS_HASH => {}
                OP_TXINDEXLE => {
                    let hasta = (dato & 0xfff) as usize;
                    if hasta < ENVIOS {
                        while self.tx.cola().is_some_and(|i| i != hasta) {
                            self.tx.soltar();
                        }
                    }
                }
                otra => self.diario.anotar(format!("elemento de estado desconocido {:#04x}", otra)),
            }
        }
        if repuestos {
            self.avisar_recepcion();
        }
        self.regs.escribir32(STAT_CTRL, SC_STAT_CLR_IRQ);
        quedan
    }

    fn recibir(&mut self, largo: u16, estado: u32, css: u8, tramas: &mut Vec<Trama>) {
        let i = self.rx_sig;
        self.rx_sig = (self.rx_sig + 1) % RECEPCIONES;
        let vlan = self.etiqueta.take();
        let n = usize::from(largo);
        let mut cuenta = (estado >> 16 & 0x7fff) as usize;
        if vlan.is_some() {
            cuenta = cuenta.saturating_sub(4);
        }
        // El FE+ A0 da estados falsos: ahí solo se mira el largo.
        let raro = self.modelo.fe_p_a0() && n != cuenta;
        let buena = (14..=largo_rx(self.mtu)).contains(&n)
            && (raro || estado & GMR_FS_ERRORES == 0 && estado & GMR_FS_RX_OK != 0 && n == cuenta);
        let admitida = match (&self.vlan, vlan) {
            (Some(lista), Some(v)) => lista.contains(&(v & 0xfff)),
            _ => true,
        };
        if !buena {
            self.contadores.rx_errores += 1;
        } else if admitida {
            let mut datos = Vec::with_capacity(n);
            self.bufer_rx.leer(i, 0, n, &mut datos);
            let comprobada = self.modelo.le_nuevos() && css & (CSS_IPV4 | CSS_IPV6) != 0 && css & CSS_TCPUDP_OK != 0;
            self.contadores.rx_tramas += 1;
            self.contadores.rx_bytes += n as u64;
            let suma = if comprobada { Suma::Bien } else { Suma::SinComprobar };
            tramas.push(Trama { datos, suma, vlan, cola: 0 });
        }
        self.dar_bufer(i);
    }

    fn errores_del_mac(&mut self) {
        let estado = self.regs.leer8(GMAC_IRQ_SRC);
        if estado & GM_IS_RX_FF_OR != 0 {
            self.contadores.rx_perdidas += 1;
            self.regs.escribir8(RX_GMF_CTRL_T, GMF_CLI_RX_FO);
        }
        if estado & GM_IS_TX_FF_UR != 0 {
            self.contadores.tx_errores += 1;
            self.regs.escribir8(TX_GMF_CTRL_T, GMF_CLI_TX_FU);
        }
    }

    fn contador(&self, desde: usize) -> u64 {
        u64::from(self.gm(GM_MIB + desde)) | u64::from(self.gm(GM_MIB + desde + 4)) << 16
    }

    fn armar_despertar(&mut self) -> Result<(), Fallo> {
        let r = &self.regs;
        let pci = Pci::de(&self.aparato);
        r.escribir16(B0_CTST, u16::from(CS_RST_CLR));
        r.escribir16(GMAC_LINK_CTRL, u16::from(GMLC_RST_CLR));
        r.escribir8(GPHY_CTRL, GPC_RST_CLR);
        r.escribir8(GMAC_CTRL, GMC_RST_CLR);
        chip::encender_phy(r, &pci, &self.modelo)?;
        chip::iniciar_phy(r, &self.modelo, Negociar::Todo, true)?;
        let gp = GM_GPCR_FC_TX_DIS | GM_GPCR_TX_ENA | GM_GPCR_RX_ENA | GM_GPCR_DUP_FULL | GM_GPCR_FC_RX_DIS
            | GM_GPCR_AU_FCT_DIS;
        self.poner_gm(GM_GP_CTRL, gp);
        r.copiar_a(WOL_MAC_ADDR, &self.mac);
        r.escribir16(WOL_CTRL_STAT, 1 << 12);
        // Cambio de enlace (11 y 5), paquete mágico (9 y 3); patrones apagados.
        let mut c = 1 << 6 | 1 << 0;
        c |= if self.despertar.enlace { 1 << 11 | 1 << 5 } else { 1 << 10 | 1 << 4 };
        c |= if self.despertar.magico { 1 << 9 | 1 << 3 } else { 1 << 8 | 1 << 2 };
        r.escribir16(WOL_CTRL_STAT, c);
        r.escribir16(B0_CTST, Y2_HW_WOL_OFF);
        r.escribir8(RX_GMF_CTRL_T, GMF_RST_SET);
        r.leer32(B0_CTST);
        Ok(())
    }
}

impl Drop for Sky2 {
    fn drop(&mut self) {
        if !self.ausente {
            self.parar();
        }
        let _ = self.aparato.bus_maestro(false);
    }
}

impl Comun for Sky2 {
    fn describir(&self) -> String {
        format!(
            "{} rev {}\nMAC {}; {}; MTU {}\ninterrupción {}; HWE {:#010x}, GP_CTRL {:#06x}, estado en {}\nelementos de envío en cola {}; reinicios {}\n",
            self.modelo.nombre(),
            self.modelo.rev,
            mac::texto(&self.mac),
            self.enlace.texto(),
            self.mtu,
            self.vectores.as_ref().map_or("ninguna", |v| v.nombre()),
            self.regs.leer32(B0_HWE_ISRC),
            self.gm(GM_GP_CTRL),
            self.regs.leer16(STAT_PUT_IDX),
            self.tx.en_uso(),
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
        let hecho = if despierta {
            self.armar_despertar()
        } else {
            chip::apagar_phy(&self.regs, &Pci::de(&self.aparato), &self.modelo)
        };
        if let Err(f) = hecho {
            notas.push(format!("preparar la tarjeta para dormir: {}", f));
        }
        chip::alimentacion_auxiliar(&self.regs, &self.modelo);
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
        let perdidas = self.tx.en_uso();
        Pci::de(&self.aparato).despertar()?;
        if self.regs.leer8(B2_CHIP_ID) != self.modelo.id {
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

impl ControladorRed for Sky2 {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn chip(&self) -> String {
        String::from(self.modelo.nombre())
    }

    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if self.suspendido || self.ausente {
            return None;
        }
        if self.regs.leer8(B2_CHIP_ID) != self.modelo.id {
            self.ausente = true;
            self.enlace = EstadoEnlace::default();
            return Some(self.enlace);
        }
        let marca = self.tx.cola().unwrap_or(0);
        if self.enlace.arriba && self.vigia.colgado(self.tx.en_uso(), marca) {
            self.reiniciar("la lista de envío no avanza hace 5 s");
            return Some(self.enlace);
        }
        self.mirar_enlace()
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Novedades {
        let mut novedades = Novedades::default();
        if self.suspendido || self.ausente {
            return novedades;
        }
        // Leer este registro enmascara hasta escribir `ICR`.
        let estado = self.regs.leer32(B0_Y2_SP_ISRC2);
        if estado == u32::MAX && self.regs.leer8(B2_CHIP_ID) != self.modelo.id {
            self.ausente = true;
            return novedades;
        }
        self.contadores.interrupciones += 1;
        if estado & Y2_IS_IRQ_PHY1 != 0 {
            let _ = Phy(&self.regs).leer(PHY_INT_STAT);
            novedades.enlace = self.mirar_enlace();
        }
        let quedan = self.atender_estados(&mut novedades.tramas);
        if estado & Y2_IS_IRQ_MAC1 != 0 {
            self.errores_del_mac();
        }
        if estado & (Y2_IS_HW_ERR | Y2_IS_CHK_RX1 | Y2_IS_CHK_TXA1) != 0 {
            let detalle = format!("error de hardware (estado {:#010x}, HWE {:#010x})", estado, self.regs.leer32(B0_HWE_ISRC));
            self.reiniciar(&detalle);
        }
        self.regs.leer32(B0_Y2_SP_LISR);
        self.regs.escribir32(B0_Y2_SP_ICR, 2);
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
        let m = self.modelo;
        if envio.cola != 0 || !cabeceras::envio_coherente(envio) || envio.vlan.is_some() && m.fe_p_a0() {
            return Err(ErrorTx::NoSoportado);
        }
        if envio.suma.is_some() && self.sin_sumas(self.mtu) {
            return Err(ErrorTx::NoSoportado);
        }
        let n = envio.datos.len();
        let maximo = if envio.segmentar.is_some() { 0xffff } else { self.mtu + 18 };
        if n < 14 || n > maximo {
            return Err(ErrorTx::Medida);
        }
        let tamano = match envio.segmentar {
            Some(mss) => {
                let c = Cabeceras::de(envio.datos).ok_or(ErrorTx::NoSoportado)?;
                if c.ipv6 || c.protocolo != 6 {
                    return Err(ErrorTx::NoSoportado);
                }
                // Los antiguos piden el largo del segmento con sus cabeceras.
                Some(u32::from(mss) + if m.le_nuevos() { 0 } else { c.total as u32 })
            }
            None => None,
        };
        let trozos = n.div_ceil(BUFER_TX);
        // Como mucho tres elementos de contexto delante.
        if self.tx.libres() < trozos + 3 {
            return Err(ErrorTx::ColaLlena);
        }
        if let Some(t) = tamano {
            let i = self.tx.tomar().ok_or(ErrorTx::ColaLlena)?;
            let op = if m.le_nuevos() { OP_MSS } else { OP_LRGLEN };
            elemento(&self.lista_tx, i, t, 0, 0, op);
        }
        let mut control = 0;
        if let Some(v) = envio.vlan {
            let i = self.tx.tomar().ok_or(ErrorTx::ColaLlena)?;
            elemento(&self.lista_tx, i, 0, v.swap_bytes(), 0, OP_VLAN);
            control |= LE_INS_VLAN;
        }
        if let Some(s) = envio.suma {
            control |= LE_CALSUM;
            if !m.suma_automatica() {
                control |= LE_SUMA_PROPIA;
                if Cabeceras::de(envio.datos).is_some_and(|c| c.protocolo == 17) {
                    control |= LE_UDPTCP;
                }
                let i = self.tx.tomar().ok_or(ErrorTx::ColaLlena)?;
                elemento(&self.lista_tx, i, u32::from(s.desde) << 16 | u32::from(s.lugar), 0, 1, OP_TCPLISW);
            }
        }
        for (t, trozo) in envio.datos.chunks(BUFER_TX).enumerate() {
            let i = self.tx.tomar().ok_or(ErrorTx::ColaLlena)?;
            self.bufer_tx.escribir(i, 0, trozo);
            let op = match t {
                0 if tamano.is_some() => OP_LARGESEND,
                0 => OP_PACKET,
                _ => OP_BUFFER,
            };
            let fin = if t + 1 == trozos { LE_EOP } else { 0 };
            elemento(&self.lista_tx, i, self.bufer_tx.bus(i) as u32, trozo.len() as u16, control | fin, op);
        }
        dma::publicar();
        self.regs.escribir16(precarga(Q_XA1, PREF_PUT_IDX), self.tx.cabeza() as u16);
        self.contadores.tx_tramas += 1;
        self.contadores.tx_bytes += n as u64;
        Ok(())
    }

    fn capacidades(&self) -> Capacidades {
        let m = self.modelo;
        let diez = velocidades::M10 | velocidades::M100;
        let sumas = !self.sin_sumas(self.mtu);
        Capacidades {
            mtu_maximo: if m.gigabit() { 9000 } else { 1500 },
            suma_envio: sumas,
            suma_recepcion: m.le_nuevos(),
            segmentacion: if sumas { 0xffff } else { 0 },
            vlan: !m.fe_p_a0(),
            filtro: true,
            promiscuo: true,
            velocidades: match (m.fibra, m.gigabit()) {
                (true, _) => velocidades::G1,
                (false, true) => diez | velocidades::G1,
                (false, false) => diez,
            },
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
        let maximo = if self.modelo.gigabit() { 9000 } else { 1500 };
        if !(68..=maximo).contains(&mtu) {
            return Err(Fallo::no_soportado("ese MTU"));
        }
        self.parar();
        self.bufer_rx = Buferes::nuevos(&self.dma, RECEPCIONES, largo_rx(mtu))?;
        self.mtu = mtu;
        self.enlace = EstadoEnlace::default();
        self.reiniciar_chip()?;
        self.arrancar()
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.filtro = filtro.clone();
        self.aplicar_filtro();
        Ok(())
    }

    fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        if vlan.is_some() && self.modelo.fe_p_a0() {
            return Err(Fallo::no_soportado("las VLAN en el chip Yukon FE+ A0"));
        }
        self.vlan = vlan.map(|v| v.to_vec());
        self.aplicar_vlan();
        Ok(())
    }

    fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        if self.modelo.fibra && !matches!(como, Negociar::Todo) {
            return Err(Fallo::no_soportado("elegir velocidad en una tarjeta de fibra"));
        }
        self.negociar = como;
        self.enlace = EstadoEnlace::default();
        chip::iniciar_phy(&self.regs, &self.modelo, como, false)
    }

    fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        self.despertar = que;
        Ok(())
    }
}
