//! L1: anillos de envío (TPD), de búferes libres (RFD) y de recibidas (RRD), un
//! bloque de estado que el chip escribe (CMB) y otro de contadores (SMB).

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::Fallo;
use controlador::familias::red::{
    Capacidades, Contadores, Despertar, Envio, ErrorTx, EstadoEnlace, Suma, Trama, velocidades,
};
use controlador::pci::{Anillo, Coherente, Dma, Registros, dma};
use ethernet_comun::mii::Mdio;
use ethernet_comun::{Buferes, Cabeceras, SOBRECARGA, TRAMAS_POR_VUELTA};

use crate::Motor;
use crate::regs::*;

const SRAM_RRD_LEN: usize = 0x150c;
const RFD_ADDR_LO: usize = 0x1544;
const RRD_ADDR_LO: usize = 0x1548;
const TPD_ADDR_LO: usize = 0x154c;
const CMB_ADDR_LO: usize = 0x1550;
const SMB_ADDR_LO: usize = 0x1554;
const RFD_RRD_SIZE: usize = 0x1558;
const TPD_SIZE: usize = 0x155c;
const TXQ_CTRL: usize = 0x1580;
const TXQ_EN: u32 = 1 << 5;
const TXQ_ENH: u32 = 1 << 6;
const TX_JUMBO_TH: usize = 0x1584;
const RXQ_CTRL: usize = 0x15a0;
const RXQ_CUT_THRU: u32 = 1 << 30;
const RXQ_EN: u32 = 1 << 31;
const RXQ_JMBOSZ: usize = 0x15a4;
const RXQ_RXF_PAUSE: usize = 0x15a8;
const RXQ_RRD_PAUSE: usize = 0x15ac;
/// Orden mejorado, ráfagas de 256 en los dos sentidos y motores encendidos.
const DMA_CTRL_VALOR: u32 = 2 | 1 << 4 | 1 << 7 | 1 << 10 | 1 << 11;
const CSMB_CTRL: usize = 0x15d0;
const CMB_WRITE_TH: usize = 0x15d4;
const CMB_WRITE_TIMER: usize = 0x15d8;
const SMB_TIMER: usize = 0x15e4;
const MAILBOX: usize = 0x15f0;

const ISR_DMA_TO: u32 = 1 << 10 | 1 << 11;
const ISR_CMB_RX: u32 = 1 << 20;
const ISR_CMB_TX: u32 = 1 << 21;

// Descriptor de envío, palabra 3.
const TPD_EOP: u32 = 1 << 0;
const TPD_INS_VLAN: u32 = 1 << 2;
const TPD_CUST_CSUM: u32 = 1 << 3;
const TPD_SEGMENTAR: u32 = 1 << 4;
const TPD_IPHL_SHIFT: u32 = 10;
const TPD_TCPHL_SHIFT: u32 = 14;
const TPD_HDRFLAG: u32 = 1 << 18;
const TPD_MSS_SHIFT: u32 = 19;
const TPD_CSUM_DESDE_SHIFT: u32 = 16;
const TPD_CSUM_LUGAR_SHIFT: u32 = 24;

// Banderas de una recibida.
const RX_VLAN: u16 = 0x0100;
const RX_ERR: u16 = 0x0200;
const RX_IPV4: u16 = 0x0400;
const RX_TCP_UDP: u16 = 0x0800 | 0x1000;
const ERR_SUMAS: u16 = 0x0040 | 0x0080;
const ERR_LARGO: u16 = 0x0100;

const ENVIOS: usize = 256;
const RECEPCIONES: usize = 256;
const BUFER_TX: usize = 2048;
const MTU_MAXIMO: usize = 10240 - SOBRECARGA;
/// Palabras del bloque de contadores, sin la marca de actualizado.
const SMB_N: usize = 49;

fn largo_rx(mtu: usize) -> usize {
    (mtu.max(1500) + SOBRECARGA).next_multiple_of(8)
}

pub struct L1 {
    tpd: Coherente,
    rfd: Coherente,
    rrd: Coherente,
    cmb: Coherente,
    smb: Coherente,
    bufer_rx: Buferes,
    bufer_tx: Buferes,
    tx: Anillo,
    rfd_prod: usize,
    rrd_sig: usize,
    smb_total: [u64; SMB_N],
}

impl L1 {
    pub fn nuevo(dma: &Dma, dma32: &Dma) -> Result<L1, Fallo> {
        Ok(L1 {
            tpd: dma32.coherente(ENVIOS * 16)?,
            rfd: dma32.coherente(RECEPCIONES * 12)?,
            rrd: dma32.coherente(RECEPCIONES * 16)?,
            cmb: dma32.coherente(16)?,
            smb: dma32.coherente((SMB_N + 1) * 4)?,
            bufer_rx: Buferes::nuevos(dma, RECEPCIONES, largo_rx(1500))?,
            bufer_tx: Buferes::nuevos(dma, ENVIOS, BUFER_TX)?,
            tx: Anillo::nuevo(ENVIOS),
            rfd_prod: 0,
            rrd_sig: 0,
            smb_total: [0; SMB_N],
        })
    }

    /// El registro con los tres índices que se le dan al chip.
    fn buzon(&self) -> u32 {
        (self.rfd_prod as u32 & 0x7ff) | (self.rrd_sig as u32 & 0x7ff) << 11 | (self.tx.cabeza() as u32 & 0x3ff) << 22
    }
}

impl Motor for L1 {
    fn nombre(&self) -> &'static str {
        "Attansic L1"
    }

    fn gigabit(&self) -> bool {
        true
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            mtu_maximo: MTU_MAXIMO as u16,
            suma_envio: true,
            suma_recepcion: true,
            segmentacion: 0xffff,
            vlan: true,
            filtro: true,
            promiscuo: true,
            velocidades: velocidades::M10 | velocidades::M100 | velocidades::G1,
            despierta_magico: true,
            ..Capacidades::default()
        }
    }

    fn mascara(&self) -> u32 {
        ISR_SMB | ISR_GPHY | ISR_PHY_LINKDOWN | ISR_DMA_TO | ISR_CMB_TX | ISR_CMB_RX
    }

    fn errores(&self) -> u32 {
        ISR_DMA_TO | ISR_PHY_LINKDOWN
    }

    fn rearme(&self) -> u32 {
        // Sin más avisos de SMB ni de DMA pendientes.
        1 << 29 | 1 << 30
    }

    fn preparar_phy(&self, regs: &Registros, phy: &mut Phy<'_>) -> Result<(), Fallo> {
        regs.escribir16(PHY_ENABLE, 1);
        controlador::espera::pausa_ms(1);
        phy.escribir(PHY_IER, 0x0c00)?;
        // Sale del ahorro de energía del PHY.
        phy.escribir(29, 0x0029)?;
        phy.escribir(30, 0)
    }

    fn programar(&mut self, r: &Registros, _aparato: &Aparato, mtu: usize) -> Result<(), Fallo> {
        self.tx.vaciar();
        self.rrd_sig = 0;
        self.rfd_prod = RECEPCIONES - 1;
        for c in [&self.tpd, &self.rrd, &self.cmb, &self.smb] {
            c.poner_cero(0, c.largo());
        }
        for i in 0..RECEPCIONES {
            let bus = self.bufer_rx.bus(i);
            self.rfd.escribir(i * 12, bus as u32);
            self.rfd.escribir(i * 12 + 4, (bus >> 32) as u32);
            self.rfd.escribir(i * 12 + 8, largo_rx(mtu) as u32);
        }
        dma::publicar();

        r.escribir32(DESC_BASE_HI, (self.tpd.bus() >> 32) as u32);
        r.escribir32(RFD_ADDR_LO, self.rfd.bus() as u32);
        r.escribir32(RRD_ADDR_LO, self.rrd.bus() as u32);
        r.escribir32(TPD_ADDR_LO, self.tpd.bus() as u32);
        r.escribir32(CMB_ADDR_LO, self.cmb.bus() as u32);
        r.escribir32(SMB_ADDR_LO, self.smb.bus() as u32);
        r.escribir32(RFD_RRD_SIZE, (RECEPCIONES as u32) << 16 | RECEPCIONES as u32);
        r.escribir32(TPD_SIZE, ENVIOS as u32);
        r.escribir32(LOAD_PTR, 1);
        r.escribir32(MAILBOX, self.buzon());
        r.escribir32(MAC_IPG_IFG, IPG_VALOR);
        r.escribir32(MAC_HALF_DUPLX, HALF_DUPLX_VALOR);
        r.escribir16(IRQ_MODU_TIMER, 100);
        r.escribir32(MASTER_CTRL, MASTER_ITIMER_EN);
        r.escribir16(CMBDISDMA_TIMER, 50_000);
        let trama = mtu + SOBRECARGA;
        r.escribir32(MTU_REG, trama as u32);
        r.escribir32(RXQ_JMBOSZ, (largo_rx(mtu) / 8) as u32 | 1 << 11 | 16 << 16);
        // Pausas según la memoria interna de cada cola.
        let rxf = r.leer32(SRAM_RXF_LEN);
        let bajo = (rxf / 16).max(192);
        let alto = (rxf.saturating_mul(7) / 8).max(bajo + 16);
        r.escribir32(RXQ_RXF_PAUSE, (alto & 0xfff) << 16 | bajo & 0xfff);
        let rrd = r.leer32(SRAM_RRD_LEN);
        let bajo = (rrd / 8).max(2);
        let alto = (rrd.saturating_mul(7) / 8).max(bajo + 3);
        r.escribir32(RXQ_RRD_PAUSE, (alto & 0xfff) | (bajo & 0xfff) << 16);
        // Ráfaga de 4 TPD, umbral 16, ráfaga de 256 en la memoria.
        r.escribir32(TXQ_CTRL, 4 | 16 << 8 | 0x100 << 16 | TXQ_ENH | TXQ_EN);
        r.escribir32(TX_JUMBO_TH, trama.div_ceil(8) as u32 | 1 << 16);
        r.escribir32(RXQ_CTRL, 8 | 8 << 8 | 1 << 16 | RXQ_CUT_THRU | RXQ_EN);
        r.escribir32(DMA_CTRL, DMA_CTRL_VALOR);
        r.escribir32(CMB_WRITE_TH, (ENVIOS as u32) << 16 | 4);
        r.escribir32(CMB_WRITE_TIMER, 1 | 1 << 16);
        // Unos 200 ms.
        r.escribir32(SMB_TIMER, 100_000);
        r.escribir32(CSMB_CTRL, 4 | 8);
        Ok(())
    }

    fn mac_propio(&self, e: EstadoEnlace) -> u32 {
        (if e.velocidad == 1000 { 2 } else { 1 }) << MAC_SPEED_SHIFT
    }

    fn cambiar_mtu(&mut self, dma: &Dma, mtu: usize) -> Result<(), Fallo> {
        self.bufer_rx = Buferes::nuevos(dma, RECEPCIONES, largo_rx(mtu))?;
        Ok(())
    }

    fn pendientes(&self) -> (usize, usize) {
        (self.tx.en_uso(), self.tx.cola().unwrap_or(0))
    }

    fn recoger_envios(&mut self, _regs: &Registros) {
        // El consumidor de envío está en los 16 bits altos de la tercera palabra.
        let hasta = (self.cmb.leer32(8) >> 16) as usize;
        if hasta >= ENVIOS {
            return;
        }
        while self.tx.cola().is_some_and(|i| i != hasta) {
            self.tx.soltar();
        }
    }

    fn enviar(&mut self, r: &Registros, envio: &Envio<'_>, _mtu: usize) -> Result<(), ErrorTx> {
        let n = envio.datos.len();
        let mut palabra2 = 0u32;
        let mut palabra3 = 0u32;
        if let Some(v) = envio.vlan {
            palabra2 |= u32::from(vlan_al_chip(v)) << 16;
            palabra3 |= TPD_INS_VLAN;
        }
        let mut copia = Vec::new();
        let mut datos = envio.datos;
        let mut cabecera = 0;
        if let Some(mss) = envio.segmentar {
            // Solo parte TCP sobre IPv4 sin etiqueta dentro de la trama.
            let c = Cabeceras::de(datos).ok_or(ErrorTx::NoSoportado)?;
            copia.extend_from_slice(datos);
            if c.ipv6 || c.ip != 14 || mss > 0x1fff || !c.preparar_segmentacion(&mut copia) {
                return Err(ErrorTx::NoSoportado);
            }
            datos = &copia;
            cabecera = c.total;
            let iphl = ((c.transporte - c.ip) / 4) as u32;
            let tcphl = ((c.total - c.transporte) / 4) as u32;
            palabra3 |= TPD_SEGMENTAR | iphl << TPD_IPHL_SHIFT | tcphl << TPD_TCPHL_SHIFT | u32::from(mss) << TPD_MSS_SHIFT;
        } else if let Some(s) = envio.suma {
            if s.desde & 1 != 0 || s.desde > 0xff || s.lugar > 0xff {
                return Err(ErrorTx::NoSoportado);
            }
            palabra3 |= TPD_CUST_CSUM | u32::from(s.desde) << TPD_CSUM_DESDE_SHIFT | u32::from(s.lugar) << TPD_CSUM_LUGAR_SHIFT;
        }
        let trozos = (n - cabecera).div_ceil(BUFER_TX) + usize::from(cabecera != 0);
        if self.tx.libres() < trozos {
            return Err(ErrorTx::ColaLlena);
        }
        let mut hecho = 0;
        while hecho < n {
            let primero = hecho == 0;
            let tope = if primero && cabecera != 0 { cabecera } else { BUFER_TX };
            let parte = tope.min(n - hecho);
            let i = self.tx.tomar().ok_or(ErrorTx::ColaLlena)?;
            self.bufer_tx.escribir(i, 0, &datos[hecho..hecho + parte]);
            let mut p3 = palabra3;
            if primero && cabecera != 0 {
                p3 |= TPD_HDRFLAG;
            }
            hecho += parte;
            if hecho == n {
                p3 |= TPD_EOP;
            }
            self.tpd.escribir(i * 16, self.bufer_tx.bus(i));
            self.tpd.escribir(i * 16 + 8, palabra2 | parte as u32);
            self.tpd.escribir(i * 16 + 12, p3);
        }
        dma::publicar();
        r.escribir32(MAILBOX, self.buzon());
        Ok(())
    }

    fn recibir(&mut self, r: &Registros, mtu: usize, tramas: &mut Vec<Trama>, errores: &mut u64) -> bool {
        let mut hubo = false;
        let mut quedan = true;
        for _ in 0..TRAMAS_POR_VUELTA {
            let d = self.rrd_sig * 16;
            let valido = self.rrd.leer32(d + 4);
            if valido == 0 {
                quedan = false;
                break;
            }
            dma::recoger();
            let cabeza = self.rrd.leer32(d);
            let banderas = self.rrd.leer32(d + 8);
            let etiqueta = (self.rrd.leer32(d + 12) >> 16) as u16;
            self.rrd.escribir(d + 4, 0u32);
            self.rrd_sig = (self.rrd_sig + 1) % RECEPCIONES;
            hubo = true;
            let cuantos = (cabeza & 0xff) as usize;
            let i = (cabeza >> 16) as usize;
            if i >= RECEPCIONES {
                *errores += 1;
                continue;
            }
            let largo = (valido >> 16) as usize;
            let (flg, err) = (banderas as u16, (banderas >> 16) as u16);
            // Una suma mala se entrega sin comprobar; lo demás se descarta.
            let mala = flg & RX_ERR != 0 && (err & ERR_SUMAS == 0 || err & ERR_LARGO != 0);
            if cuantos == 1 && !mala && (18..=largo_rx(mtu)).contains(&largo) {
                let mut datos = Vec::with_capacity(largo - 4);
                self.bufer_rx.leer(i, 0, largo - 4, &mut datos);
                let comprobada = flg & RX_IPV4 != 0 && flg & RX_TCP_UDP != 0 && err & ERR_SUMAS == 0;
                let vlan = (flg & RX_VLAN != 0).then(|| vlan_del_chip(etiqueta));
                let suma = if comprobada { Suma::Bien } else { Suma::SinComprobar };
                tramas.push(Trama { datos, suma, vlan, cola: 0 });
            } else {
                *errores += 1;
            }
            // El último búfer consumido queda como el hueco del anillo.
            self.rfd_prod = (i + cuantos.clamp(1, RECEPCIONES) - 1) % RECEPCIONES;
        }
        if hubo {
            dma::publicar();
            r.escribir32(MAILBOX, self.buzon());
        }
        quedan
    }

    /// El chip escribe los contadores y los pone a cero: se suman al vuelo.
    fn sumar_estadisticas(&mut self, _regs: &Registros) {
        if self.smb.leer32(SMB_N * 4) == 0 {
            return;
        }
        dma::recoger();
        for (i, total) in self.smb_total.iter_mut().enumerate() {
            *total += u64::from(self.smb.leer32(i * 4));
        }
        self.smb.escribir(SMB_N * 4, 0u32);
    }

    fn reportar(&self, c: &mut Contadores) {
        let s = &self.smb_total;
        c.rx_perdidas = s[18] + s[19];
        for (nombre, i) in [
            ("CRC", 5),
            ("de largo erróneo", 6),
            ("desalineadas", 20),
            ("colisiones tardías", 41),
            ("abortadas por colisiones", 42),
            ("faltas de datos al enviar", 43),
        ] {
            c.otros.push((String::from(nombre), s[i]));
        }
    }

    fn dormir(&mut self, r: &Registros, despertar: Despertar, e: EstadoEnlace) -> Result<(), Fallo> {
        if !despertar.magico {
            r.escribir16(PHY_ENABLE, 0);
            return Ok(());
        }
        let mut c = MAC_RX_EN | MAC_BC_EN | 1 << MAC_SPEED_SHIFT | 7 << MAC_PRMLEN_SHIFT;
        if e.duplex == 2 {
            c |= MAC_DUPLX;
        }
        r.escribir32(MAC_CTRL, c);
        r.escribir32(WOL_CTRL, WOL_MAGIC);
        Ok(())
    }
}
