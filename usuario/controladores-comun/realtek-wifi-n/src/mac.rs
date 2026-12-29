//! La puesta en marcha del MAC: reparto de la memoria de tramas en páginas,
//! prioridad de las colas, tabla de registros, tiempos, ráfagas y filtros.

use alloc::format;

use controlador::espera::pausa_ms;
use controlador::fallo::{Causa, Fallo};

use crate::bus::{Bus, TipoBus, esperar, m8, m16, m32};
use crate::chip::{self, Chip, Variante};
use crate::regs as r;

/// Si el MAC ya estaba alimentado al tomar el chip: otro sistema lo dejó andando
/// (un USB conserva la corriente al reiniciar el equipo) y nada de lo suyo vale.
pub(crate) fn alimentado(bus: &dyn Bus, chip: Chip) -> bool {
    // Estos se reparten enteros al encender, vengan como vengan.
    if matches!(chip, Chip::R8188F | Chip::R8192E | Chip::R8723B) {
        return false;
    }
    bus.leer8(r::CR) != 0xea && u32::from(bus.leer16(r::SYS_CLKR)) & r::SYS_CLK_MAC_CLK_ENABLE != 0
}

/// Destinos de cada cola del MAC: VO, VI, BE, BK, gestión y alta.
fn colas(salidas: u8) -> [u32; 6] {
    let (baja, normal, alta) = (r::TRXDMA_QUEUE_LOW, r::TRXDMA_QUEUE_NORMAL, r::TRXDMA_QUEUE_HIGH);
    match salidas {
        3 => [alta, normal, baja, baja, alta, alta],
        // La segunda salida es la normal, la que tiene páginas reservadas.
        2 => [alta, alta, normal, normal, alta, alta],
        _ => [alta; 6],
    }
}

fn prioridad_colas(bus: &dyn Bus) {
    let [vo, vi, be, bk, mg, hi] = colas(bus.salidas().max(1));
    let mapa = (vo << r::TRXDMA_CTRL_VOQ_SHIFT)
        | (vi << r::TRXDMA_CTRL_VIQ_SHIFT)
        | (be << r::TRXDMA_CTRL_BEQ_SHIFT)
        | (bk << r::TRXDMA_CTRL_BKQ_SHIFT)
        | (mg << r::TRXDMA_CTRL_MGQ_SHIFT)
        | (hi << r::TRXDMA_CTRL_HIQ_SHIFT);
    let actual = bus.leer16(r::TRXDMA_CTRL) & 0x7;
    bus.escribir16(r::TRXDMA_CTRL, actual | mapa as u16);
}

/// Antes de cargar el firmware: páginas reservadas y colas (USB y SDIO).
pub(crate) fn paginas_y_colas(bus: &dyn Bus, v: &Variante) {
    if v.bus == TipoBus::Pci {
        return;
    }
    let p = chip::paginas(v.chip);
    // Cada cola propia existe solo si hay por dónde mandarla.
    let n = bus.salidas();
    let alta = if n >= 1 { u32::from(p.alta) } else { 0 };
    let normal = if n >= 2 { u32::from(p.normal) } else { 0 };
    let baja = if n >= 3 { u32::from(p.baja) } else { 0 };
    let publica = u32::from(p.total).saturating_sub(alta + baja + normal + 1);
    bus.escribir32(r::RQPN_NPQ, normal << r::RQPN_NPQ_SHIFT);
    let reparto = r::RQPN_LOAD
        | (alta << r::RQPN_HI_PQ_SHIFT)
        | (baja << r::RQPN_LO_PQ_SHIFT)
        | (publica << r::RQPN_PUB_PQ_SHIFT);
    bus.escribir32(r::RQPN, reparto);
    prioridad_colas(bus);
    bus.escribir16(r::TRXFF_BNDY + 2, chip::borde_recepcion(v.chip));
}

/// La tabla de registros del MAC y lo que la sigue.
pub(crate) fn tras_la_tabla(bus: &dyn Bus, chip: Chip) {
    match chip {
        Chip::R8192C | Chip::R8723A => bus.escribir8(r::MAX_AGGR_NUM, 0x0a),
        Chip::R8188E => bus.escribir16(r::MAX_AGGR_NUM, 0x0707),
        _ => {}
    }
}

/// El interruptor de antena de los chips que la comparten con el Bluetooth.
pub(crate) fn antena(bus: &dyn Bus, v: &Variante) {
    if v.bus != TipoBus::Usb || !matches!(v.chip, Chip::R8188F | Chip::R8723B) {
        return;
    }
    m32(bus, r::PAD_CTRL1, (1 << 20) | (1 << 24), 0);
    m32(bus, r::GPIO_MUXCFG, 1 << 4, 1 << 3);
    m32(bus, r::LEDCFG0, 1 << 23, 1 << 24);
    m32(bus, r::RFE_BUFFER, 0, (1 << 0) | (1 << 1));
    bus.escribir8(r::RFE_CTRL_ANTA_SRC, 0x77);
    m32(bus, r::PWR_DATA, 0, r::PWR_DATA_EEPRPAD_RFE_CTRL_EN);
}

/// Conmutador de antena y amplificadores, ya con la radio programada.
pub(crate) fn tras_la_radio(bus: &dyn Bus, v: &Variante) {
    let primera = !matches!(v.chip, Chip::R8192E | Chip::R8188E | Chip::R8723B);
    if primera {
        bus.escribir32(r::FPGA0_TX_INFO, 3);
    }
    // Por USB todos lo llevan; en los demás transportes, solo los que lo piden.
    if primera || v.bus == TipoBus::Usb {
        let mut conmutador = r::FPGA0_RF_TRSW | r::FPGA0_RF_TRSWB | r::FPGA0_RF_ANTSW | r::FPGA0_RF_ANTSWB;
        conmutador |= (r::FPGA0_RF_ANTSW | r::FPGA0_RF_ANTSWB) << r::FPGA0_RF_BD_CTRL_SHIFT;
        // El 8188RU no conmuta su amplificador.
        if !v.alta_potencia {
            conmutador |= r::FPGA0_RF_PAPE | (r::FPGA0_RF_PAPE << r::FPGA0_RF_BD_CTRL_SHIFT);
        }
        bus.escribir32(r::FPGA0_XAB_RF_SW_CTRL, conmutador);
    }
    if !matches!(v.chip, Chip::R8192E | Chip::R8188E) {
        bus.escribir32(r::FPGA0_XA_RF_INT_OE, 0x66f6_0210);
    }
}

fn llt_escribir(bus: &dyn Bus, pagina: u8, sigue: u8) -> Result<(), Fallo> {
    bus.escribir32(r::LLT_INIT, r::LLT_OP_WRITE | (u32::from(pagina) << 8) | u32::from(sigue));
    esperar("la tabla de páginas del MAC no acepta escrituras (LLT)", 100, 2, || {
        bus.leer32(r::LLT_INIT) & r::LLT_OP_MASK == r::LLT_OP_INACTIVE
    })
}

/// La lista enlazada de páginas: hasta `borde` una cadena para las tramas y
/// después un anillo para las reservadas.
fn llt_a_mano(bus: &dyn Bus, borde: u8, ultima: u8) -> Result<(), Fallo> {
    for i in 0..borde.saturating_sub(1) {
        llt_escribir(bus, i, i + 1)?;
    }
    llt_escribir(bus, borde.saturating_sub(1), 0xff)?;
    for i in borde..ultima {
        llt_escribir(bus, i, i + 1)?;
    }
    llt_escribir(bus, ultima, borde)
}

fn llt_sola(bus: &dyn Bus) -> Result<(), Fallo> {
    m32(bus, r::AUTO_LLT, 0, r::AUTO_LLT_INIT_LLT);
    esperar("el chip no terminó de armar su tabla de páginas", 500, 10, || {
        bus.leer32(r::AUTO_LLT) & r::AUTO_LLT_INIT_LLT == 0
    })
}

/// Los límites de las páginas en los cinco registros que los repiten.
fn bordes(bus: &dyn Bus, borde: u8) {
    bus.escribir8(r::TDECTRL + 1, borde);
    bus.escribir8(r::TXPKTBUF_BCNQ_BDNY, borde);
    bus.escribir8(r::TXPKTBUF_MGQ_BDNY, borde);
    bus.escribir8(r::TXPKTBUF_WMAC_LBK_BF_HD, borde);
}

/// Límites, tamaño de página y tabla de páginas.
pub(crate) fn limites(bus: &dyn Bus, v: &Variante) -> Result<(), Fallo> {
    if v.bus == TipoBus::Pci {
        return limites_pci(bus, v);
    }
    let p = chip::paginas(v.chip);
    let borde = p.total.saturating_add(1);
    bordes(bus, borde);
    bus.escribir8(r::TRXFF_BNDY, borde);
    if let Some(t) = chip::pagina(v) {
        bus.escribir8(r::PBP, ((t << r::PBP_PAGE_SIZE_RX_SHIFT) | (t << r::PBP_PAGE_SIZE_TX_SHIFT)) as u8);
    }
    if v.chip.llt_automatica() {
        llt_sola(bus)
    } else {
        llt_a_mano(bus, borde, if v.chip == Chip::R8188E { 175 } else { 255 })
    }
}

/// Las placas PCI Express reparten las páginas y las colas con sus valores.
fn limites_pci(bus: &dyn Bus, v: &Variante) -> Result<(), Fallo> {
    let pagina = |borde: u8, recepcion: u32, pbp: u8| {
        bus.escribir32(r::TRXFF_BNDY, (recepcion << 16) | u32::from(borde));
        bordes(bus, borde);
        bus.escribir8(r::PBP, pbp);
        bus.escribir8(r::RX_DRVINFO_SZ, 4);
    };
    let mapa: u16 = match v.chip {
        Chip::R8188E => {
            bus.escribir8(r::RQPN_NPQ, 0x01);
            bus.escribir32(r::RQPN, 0x8073_0d29);
            pagina(0xab, 0x25ff, 0x11);
            llt_a_mano(bus, 0xab, 0xaf)?;
            0xe771
        }
        Chip::R8723B => {
            pagina(245, 0x27ff, 0x31);
            llt_a_mano(bus, 245, 255)?;
            bus.escribir32(r::RQPN, 0x80e4_0808);
            bus.escribir8(r::RQPN_NPQ, 0);
            0xf5b1
        }
        Chip::R8192C => {
            bus.escribir16(r::RQPN_NPQ, 0);
            bus.escribir32(r::RQPN, 0x80b0_1c29);
            pagina(246, 0x27ff, 0x11);
            llt_a_mano(bus, 246, 255)?;
            0xf771
        }
        Chip::R8723A => {
            bus.escribir8(r::CR, 0x8b);
            bus.escribir16(r::RQPN_NPQ, 0);
            bus.escribir32(r::RQPN, 0x80ac_1c29);
            bus.escribir8(r::RQPN_NPQ, 0x03);
            pagina(246, 0x27ff, 0x11);
            llt_a_mano(bus, 246, 255)?;
            bus.escribir8(r::CR, 0xff);
            m8(bus, r::RQPN + 3, 0, 1 << 7);
            0xf771
        }
        Chip::R8192E => {
            bus.escribir32(r::RQPN, 0x80e6_0808);
            bus.escribir8(r::TRXFF_BNDY, 0xf7);
            bus.escribir16(r::TRXFF_BNDY + 2, 0x3d00 - 1);
            for reg in [r::TDECTRL + 1, r::DWBCN1_CTRL_8723B + 1, r::TXPKTBUF_BCNQ_BDNY, 0x0457] {
                bus.escribir8(reg, 0xf7);
            }
            bus.escribir8(r::TXPKTBUF_MGQ_BDNY, 0xf7);
            bus.escribir8(r::TXPKTBUF_WMAC_LBK_BF_HD, 0xf7);
            bus.escribir8(r::PBP, 0x31);
            bus.escribir8(r::RX_DRVINFO_SZ, 4);
            llt_sola(bus)?;
            0xf5b1
        }
        Chip::R8188F => return Err(Fallo::no_soportado("el 8188F no existe en PCI Express")),
    };
    let actual = bus.leer16(r::TRXDMA_CTRL) & 0x000f;
    bus.escribir16(r::TRXDMA_CTRL, actual | mapa);
    if v.chip != Chip::R8188E {
        bus.escribir8(r::FWHW_TXQ_CTRL + 1, 0x1f);
    }
    Ok(())
}

/// Lo del enlace PCI Express, con los anillos ya anunciados.
pub(crate) fn enlace_pci(bus: &dyn Bus, v: &Variante) {
    bus.escribir32(r::INT_MIG, 0);
    bus.escribir32(r::MCUTST_1, 0);
    match v.chip {
        Chip::R8188E => bus.escribir8(0x0301, 0),
        Chip::R8723B => {
            m8(bus, 0x0303, 0, 0x77);
            bus.escribir8(r::SECONDARY_CCA_CTRL_8723B, 0x03);
            // Antena y conmutador para el WiFi.
            m32(bus, 0x0064, (1 << 20) | (1 << 24), 0);
            m32(bus, 0x0040, 1 << 4, 1 << 3);
            m32(bus, 0x004c, 3 << 23, 2 << 23);
            m32(bus, 0x0944, 3, 3);
            m32(bus, 0x0930, 0xff, 0x77);
            m32(bus, 0x0038, 0, 1 << 11);
            m8(bus, 0x0286, 1 << 2, 0);
        }
        Chip::R8192E => m8(bus, 0x0303, 0, 0xf7),
        Chip::R8192C => bus.escribir8(0x0303, if v.radios == 2 { 0x77 } else { 0x22 }),
        Chip::R8723A => bus.escribir8(0x0303, 0x74),
        Chip::R8188F => {}
    }
    if matches!(v.chip, Chip::R8192C | Chip::R8723A) {
        bus.escribir8(0x04d0, 0);
        m8(bus, r::APSD_CTRL, 1 << 6, 0);
        let _ = esperar("", 200, 10, || bus.leer8(r::APSD_CTRL) & (1 << 7) == 0);
    }
}

/// Qué deja pasar el filtro de recepción en funcionamiento normal.
pub(crate) fn filtro_base() -> u32 {
    r::RCR_ACCEPT_PHYS_MATCH
        | r::RCR_ACCEPT_MCAST
        | r::RCR_ACCEPT_BCAST
        | r::RCR_ACCEPT_MGMT_FRAME
        | r::RCR_HTC_LOC_CTRL
        | r::RCR_APPEND_PHYSTAT
        | r::RCR_APPEND_ICV
        | r::RCR_APPEND_MIC
}

/// Cómo está el envío, para el diario: con esto se ve si una trama llegó a salir.
pub(crate) fn estado_del_envio(bus: &dyn Bus) -> alloc::string::String {
    format!(
        "CR {:#06x}, colas {:#06x}, páginas {:#010x} y {:#010x}, pausa {:#04x}, control de envío {:#010x}, avisos {:#010x}, tasas de respuesta {:#010x}, patas {:#010x} y {:#010x}",
        bus.leer16(r::CR),
        bus.leer16(r::TRXDMA_CTRL),
        bus.leer32(r::RQPN),
        bus.leer32(r::RQPN_NPQ),
        bus.leer8(r::TXPAUSE),
        bus.leer32(r::FWHW_TXQ_CTRL),
        bus.leer32(r::HISR0),
        bus.leer32(r::RESPONSE_RATE_SET),
        bus.leer32(r::PAD_CTRL1),
        bus.leer32(r::GPIO_PIN_CTRL)
    )
}

fn informes_de_envio(bus: &dyn Bus, chip: Chip) {
    if !matches!(chip, Chip::R8188E | Chip::R8188F | Chip::R8723B) {
        return;
    }
    let extra = if chip == Chip::R8188E { 1 } else { 0 };
    m8(bus, r::TX_REPORT_CTRL, 0, extra | r::TX_REPORT_CTRL_TIMER_ENABLE);
    bus.escribir8(r::TX_REPORT_CTRL + 1, 0x02);
    bus.escribir16(r::TX_REPORT_TIME, 0xcdf0);
    m8(bus, 0x00a3, 0x07, 0);
}

fn interrupciones_del_mac(bus: &dyn Bus, v: &Variante) {
    // En PCI las pone el transporte; en SDIO se avisa por registros propios.
    if v.bus != TipoBus::Usb {
        return;
    }
    match v.chip {
        Chip::R8192E => {
            bus.escribir32(r::HIMR0, 0);
            bus.escribir32(r::HIMR1, 0);
        }
        Chip::R8188F => {
            bus.escribir32(r::HISR0, 0xffff_ffff);
            bus.escribir32(r::HISR1, 0xffff_ffff);
        }
        Chip::R8188E => {
            bus.escribir32(r::HISR0, 0xffff_ffff);
            bus.escribir32(r::HIMR0, r::IMR0_PSTIMEOUT | r::IMR0_TBDER | r::IMR0_CPWM | r::IMR0_CPWM2);
            bus.escribir32(r::HIMR1, r::IMR1_TXERR | r::IMR1_RXERR | r::IMR1_TXFOVW | r::IMR1_RXFOVW);
            m8(bus, r::USB_SPECIAL_OPTION, 0, r::USB_SPEC_INT_BULK_SELECT);
        }
        _ => {
            bus.escribir32(r::HISR, 0xffff_ffff);
            bus.escribir32(r::HIMR, 0xffff_ffff);
        }
    }
}

/// Ráfagas y agregación interna de los chips de segunda generación.
fn rafagas(bus: &dyn Bus, chip: Chip) {
    let (tiempo, reloj) = match chip {
        Chip::R8188F => (0x70, 0x28),
        Chip::R8723B => (0x5e, 0x50),
        _ => return,
    };
    let dma = u32::from(bus.leer8(r::RXDMA_PRO_8723B));
    let dma = (dma & !(r::RXDMA_PRO_DMA_BURST_SIZE | r::RXDMA_PRO_DMA_BURST_CNT))
        | (1 << r::RXDMA_PRO_DMA_BURST_SIZE.trailing_zeros())
        | (3 << r::RXDMA_PRO_DMA_BURST_CNT.trailing_zeros())
        | r::RXDMA_PRO_DMA_MODE;
    bus.escribir8(r::RXDMA_PRO_8723B, dma as u8);
    m8(bus, r::HT_SINGLE_AMPDU_8723B, 0, r::HT_SINGLE_AMPDU_ENABLE);
    bus.escribir16(r::MAX_AGGR_NUM, 0x0c14);
    bus.escribir8(r::AMPDU_MAX_TIME_8723B, tiempo);
    bus.escribir32(r::AGGLEN_LMT, 0xffff_ffff);
    bus.escribir8(r::RX_PKT_LIMIT, 0x18);
    bus.escribir8(r::PIFS, 0);
    if chip == Chip::R8188F {
        bus.escribir8(r::FWHW_TXQ_CTRL, r::FWHW_TXQ_CTRL_AMPDU_RETRY as u8);
        bus.escribir32(r::FAST_EDCA_CTRL, 0x0308_6666);
    }
    bus.escribir8(r::USTIME_TSF_8723B, reloj);
    bus.escribir8(r::USTIME_EDCA, reloj);
    m8(bus, r::RSV_CTRL, 0, r::RSV_CTRL_WLOCK_1C | r::RSV_CTRL_DIS_PRST);
}

/// Deja la recepción USB sin agregar: cada trama en su bloque.
fn sin_agregacion_usb(bus: &dyn Bus, v: &Variante) {
    if v.bus != TipoBus::Usb {
        return;
    }
    if matches!(v.chip, Chip::R8192C | Chip::R8723A | Chip::R8188E | Chip::R8192E) {
        m8(bus, r::USB_SPECIAL_OPTION, r::USB_SPEC_USB_AGG_ENABLE, 0);
        m8(bus, r::TRXDMA_CTRL, r::TRXDMA_CTRL_RXDMA_AGG_EN, 0);
        return;
    }
    if v.chip == Chip::R8188F {
        m32(bus, r::TDECTRL, 0x0000_00f0, 6 << 4);
        bus.escribir8(r::DWBCN1_CTRL_8723B, 6 << 1);
        m8(bus, r::RXDMA_PRO_8723B, 1 << 1, 0);
    }
    m8(bus, r::TRXDMA_CTRL, r::TRXDMA_CTRL_RXDMA_AGG_EN, 0);
    m32(bus, r::RXDMA_AGG_PG_TH, r::RXDMA_USB_AGG_ENABLE | 0xff0f, 0);
}

/// Los registros de protocolo y de tiempos.
pub(crate) fn ajustes(bus: &dyn Bus, v: &Variante) {
    informes_de_envio(bus, v.chip);
    bus.escribir8(r::RX_DRVINFO_SZ, 4);
    interrupciones_del_mac(bus, v);

    bus.escribir32(r::RCR, filtro_base());
    bus.escribir16(r::RXFLTMAP2, 0xffff);
    bus.escribir16(r::RXFLTMAP1, 0x0400);
    bus.escribir16(r::RXFLTMAP0, 0xffff);
    bus.escribir32(r::MAR, 0xffff_ffff);
    bus.escribir32(r::MAR + 4, 0xffff_ffff);

    m32(bus, r::RESPONSE_RATE_SET, r::RESPONSE_RATE_BITMAP_ALL, r::RESPONSE_RATE_RRSR_CCK_ONLY_1M);
    // Reintentos cortos y largos.
    let reintentos = (0x30 << r::RETRY_LIMIT_SHORT_SHIFT) | (0x30 << r::RETRY_LIMIT_LONG_SHIFT);
    bus.escribir16(r::RETRY_LIMIT, reintentos as u16);
    for reg in [r::SPEC_SIFS, r::MAC_SPEC_SIFS, r::SIFS_CCK, r::SIFS_OFDM] {
        bus.escribir16(reg, 0x100a);
    }
    bus.escribir32(r::EDCA_BE_PARAM, 0x005e_a42b);
    bus.escribir32(r::EDCA_BK_PARAM, 0x0000_a44f);
    bus.escribir32(r::EDCA_VI_PARAM, 0x005e_a324);
    bus.escribir32(r::EDCA_VO_PARAM, 0x002f_a226);
    bus.escribir32(r::DARFRC, 0);
    bus.escribir32(r::DARFRC + 4, 0x1008_0404);
    bus.escribir32(r::RARFRC, 0x0403_0201);
    bus.escribir32(r::RARFRC + 4, 0x0807_0605);
    m8(bus, r::FWHW_TXQ_CTRL, 0, r::FWHW_TXQ_CTRL_AMPDU_RETRY);
    bus.escribir8(r::ACKTO, 0x40);
    let baliza = r::BEACON_DISABLE_TSF_UPDATE;
    bus.escribir16(r::BEACON_CTRL, (baliza | (baliza << 8)) as u16);
    bus.escribir16(r::TBTT_PROHIBIT, 0x6404);
    if v.chip != Chip::R8188F {
        bus.escribir8(r::DRIVER_EARLY_INT, r::DRIVER_EARLY_INT_TIME as u8);
    }
    bus.escribir8(r::BEACON_DMA_TIME, r::BEACON_DMA_ATIME_INT_TIME as u8);
    bus.escribir16(r::BEACON_TCFG, 0x660f);
    rafagas(bus, v.chip);
    sin_agregacion_usb(bus, v);
    if matches!(v.chip, Chip::R8188E | Chip::R8188F) {
        bus.escribir16(r::PKT_VO_VI_LIFE_TIME, 0x0400);
        bus.escribir16(r::PKT_BE_BK_LIFE_TIME, 0x0400);
    }
    m32(bus, r::FPGA0_RF_MODE, 0, r::FPGA_RF_MODE_CCK | r::FPGA_RF_MODE_OFDM);
}

/// Lo del 8723B por SDIO que no comparte con los demás transportes.
pub(crate) fn propios_sdio(bus: &dyn Bus, v: &Variante) {
    if v.bus != TipoBus::Sdio {
        return;
    }
    // El control de envío del propio SDIO, a cero.
    for r in 0..4 {
        bus.escribir_local8(r, 0);
    }
    // Agregación única, sin cortar ráfagas.
    m8(bus, 0x04c7, 0, 1 << 7);
    bus.escribir8(r::RX_PKT_LIMIT, 0x18);
    bus.escribir8(r::MAX_AGGR_NUM, 0x1f);
    bus.escribir8(r::PIFS, 0);
    m8(bus, r::FWHW_TXQ_CTRL, 1 << 7, 0);
    bus.escribir8(r::AMPDU_MAX_TIME_8723B, 0x70);
    bus.escribir8(r::SECONDARY_CCA_CTRL_8723B, 0x03);
    bus.escribir8(0x0976, 0);
    bus.escribir16(r::PKT_VO_VI_LIFE_TIME, 0x0400);
    bus.escribir16(r::PKT_BE_BK_LIFE_TIME, 0x0400);
    // Antena: el conmutador lo gobierna la banda base.
    m8(bus, r::LEDCFG2, 0, r::LEDCFG2_DPDT_SELECT);
    // Recepción agregada por el DMA: 6 páginas o su plazo.
    bus.escribir8(r::RXDMA_AGG_PG_TH + 1, 0x06);
    bus.escribir8(r::RXDMA_AGG_PG_TH, 0x06);
    m8(bus, r::TRXDMA_CTRL, 0, r::TRXDMA_CTRL_RXDMA_AGG_EN);
    bus.escribir8(r::RXDMA_PRO_8723B, ((1 << 1) | (3 << 2)) as u8);
    m32(bus, r::FWHW_TXQ_CTRL, 0, 1 << 12);
}

/// Los últimos registros, ya con la radio programada.
pub(crate) fn finales(bus: &dyn Bus, v: &Variante) {
    bus.escribir8(r::HWSEQ_CTRL, 0xff);
    bus.escribir32(r::BAR_MODE_CTRL, 0x0201_ffff);
    if !matches!(v.chip, Chip::R8188F | Chip::R8188E) {
        bus.escribir16(r::FAST_EDCA_CTRL, 0);
    }
    if !matches!(v.chip, Chip::R8192E | Chip::R8188F | Chip::R8192C) {
        m8(bus, r::LEDCFG2, 0, r::LEDCFG2_DPDT_SELECT);
    }
    estadisticas(bus, v.chip);
    match v.chip {
        Chip::R8192E => {
            m8(bus, r::QUEUE_CTRL, 1 << 3, 0);
            bus.escribir8(r::ACLK_MON, 0);
        }
        Chip::R8188F | Chip::R8188E => {
            m8(bus, r::GPIO_MUXCFG, r::GPIO_MUXCFG_IO_SEL_ENBT, 0);
            if v.chip == Chip::R8188F {
                bus.escribir8(r::CCK_PD_THRESH, r::CCK_PD_TYPE1_LV1_TH as u8);
            }
        }
        _ => {}
    }
}

/// Umbrales del medidor de ocupación de los chips que lo tienen.
fn estadisticas(bus: &dyn Bus, chip: Chip) {
    let (periodo, bajo, alto) = match chip {
        Chip::R8188F => (0xc350, 0xffff_ff50, 1 << 8),
        Chip::R8723B => (0x2710, 0xffff_ff52, 7 << 8),
        _ => return,
    };
    bus.escribir16(r::NHM_TIMER_8723B + 2, periodo);
    bus.escribir16(r::NHM_TH9_TH10_8723B + 2, 0xffff);
    bus.escribir32(r::NHM_TH3_TO_TH0_8723B, bajo);
    bus.escribir32(r::NHM_TH7_TO_TH4_8723B, 0xffff_ffff);
    m32(bus, r::FPGA0_IQK, 0, 0xff);
    m32(bus, r::NHM_TH9_TH10_8723B, 7 << 8, alto);
    m32(bus, r::OFDM0_FA_RSTC, 0, 1 << 7);
}

/// Medidor de temperatura, límite de la reserva de canal y detalles que van
/// después de las calibraciones. Devuelve el tipo de informe de señal CCK.
pub(crate) fn tras_calibrar(bus: &dyn Bus, v: &Variante) -> bool {
    let nav = (30_000 + r::NAV_UPPER_UNIT - 1) / r::NAV_UPPER_UNIT;
    bus.escribir8(r::NAV_UPPER, nav as u8);
    if v.chip == Chip::R8723A && bus.leer32(r::FPGA0_RF_MODE) & 0xff00_0000 != 0x8300_0000 {
        m32(bus, r::FPGA0_RF_MODE, 0, r::FPGA_RF_MODE_CCK);
    }
    if matches!(v.chip, Chip::R8192E | Chip::R8188E) {
        if v.bus == TipoBus::Usb {
            bus.escribir8(r::USB_HRPWM, 0);
        }
        m32(bus, r::FWHW_TXQ_CTRL, 0, r::FWHW_TXQ_CTRL_XMIT_MGMT_ACK);
    }
    if v.chip != Chip::R8192E {
        return false;
    }
    let afe = bus.leer32(r::AFE_MISC);
    bus.escribir8(r::R8192E_LDOV12_CTRL, 0x75);
    bus.escribir32(r::AFE_MISC, (afe & 0xfff0_0fff) | 0x0007_e000);
    let alto = bus.leer32(r::FPGA0_XA_HSSI_PARM2) & r::FPGA0_HSSI_PARM2_CCK_HIGH_PWR != 0;
    let bit = |quiere: bool, m: u32| if quiere { m } else { 0 };
    m32(
        bus,
        r::FPGA0_XB_HSSI_PARM2,
        r::FPGA0_HSSI_PARM2_CCK_HIGH_PWR,
        bit(alto, r::FPGA0_HSSI_PARM2_CCK_HIGH_PWR),
    );
    m32(bus, r::AGC_RPT, r::AGC_RPT_CCK, bit(alto, r::AGC_RPT_CCK));
    alto
}

/// Comprueba que el MAC contesta antes de seguir.
pub(crate) fn comprobar(bus: &dyn Bus, etapa: &str) -> Result<(), Fallo> {
    if let Some(f) = bus.tomar_error() {
        return Err(f.en(etapa));
    }
    pausa_ms(1);
    if bus.leer32(r::SYS_CFG) == 0xffff_ffff {
        return Err(Fallo::nuevo(Causa::Ausente, format!("{}: el chip contesta todo unos", etapa)));
    }
    Ok(())
}
