//! L1E y L2E: anillo de envío (TPD) y recibidas escritas seguidas en dos
//! páginas que se turnan; el chip avisa hasta dónde llenó cada una.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::familias::red::{
    Capacidades, Contadores, Despertar, Envio, ErrorTx, EstadoEnlace, Suma, Trama, velocidades,
};
use controlador::pci::{Anillo, Capacidades as Pci, Coherente, Dma, Registros, dma};
use controlador::{Fallo, espera};
use ethernet_comun::mii::{self, Mdio};
use ethernet_comun::{Buferes, Cabeceras, SOBRECARGA, TRAMAS_POR_VUELTA};

use crate::Motor;
use crate::regs::*;

const PCIE_PHYMISC: usize = 0x1000;
const PCIE_1008: usize = 0x1008;
const LTSSM_TEST_MODE: usize = 0x12fc;
const PHY_STATUS: usize = 0x1418;
const PHY_STATUS_100M: u32 = 1 << 17;
const IRQ_MODU_TIMER2: usize = 0x140a;
const PAGINA0_LO: usize = 0x1544;
const PAGINA1_LO: usize = 0x1548;
const TPD_ADDR_LO: usize = 0x154c;
const PAGINA_TAM: usize = 0x1558;
const TPD_SIZE: usize = 0x155c;
const TXQ_CTRL: usize = 0x1580;
const TX_EARLY_TH: usize = 0x1584;
const RXQ_CTRL: usize = 0x15a0;
const RXQ_JMBOSZ: usize = 0x15a4;
const RXQ_RXF_PAUSE: usize = 0x15a8;
const SMB_TIMER: usize = 0x15c4;
const TRIG_TPD_TH: usize = 0x15c8;
const TRIG_RRD_TH: usize = 0x15ca;
const TRIG_TXTIMER: usize = 0x15cc;
const TRIG_RXTIMER: usize = 0x15ce;
const MB_TPD_PROD: usize = 0x15f0;
const PAGINA0_VALIDA: usize = 0x15f4;
const PAGINA1_VALIDA: usize = 0x15f5;
const MIB_RX: usize = 0x1700;
const MIB_TX: usize = 0x1760;
const TPD_CONS: usize = 0x1804;
const ESCRITO0_LO: usize = 0x1820;
const ESCRITO1_LO: usize = 0x1824;

const MASTER_ITIMER2_EN: u32 = 1 << 5;
const MASTER_LED_MODE: u32 = 1 << 9;

/// PLL encendida, reinicio analógico aparte e hibernación permitida.
const GPHY_NORMAL: u16 = 0x2000 | 0x1000 | 0x0800 | 0x0400;
/// Lo mismo con el PHY apagado.
const GPHY_APAGADO: u16 = GPHY_NORMAL | 0x4000 | 0x0200 | 0x0080;
const GPHY_REINICIO: u16 = 1;

const ISR_MANUAL: u32 = 1 << 2;
const ISR_RXF_OV: u32 = 1 << 3 | 1 << 4;
const ISR_TXF_UN: u32 = 1 << 8;
const ISR_DMA_TO: u32 = 1 << 10 | 1 << 11;
const ISR_GPHY_LPW: u32 = 1 << 14;
const ISR_RX_PKT: u32 = 1 << 16;
const ISR_TX_PKT: u32 = 1 << 17;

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

const RX_VLAN: u16 = 0x0100;
const RX_ERR: u16 = 0x0200;
const RX_IPV4: u16 = 0x0400;
const RX_IPV6: u16 = 0x0010;
const RX_TCP_UDP: u16 = 0x0800 | 0x1000;
/// CRC, código, bits sueltos o truncada.
const ERR_GRAVE: u16 = 0x0001 | 0x0002 | 0x0004 | 0x0020;
const ERR_SUMAS: u16 = 0x0040 | 0x0080;

const ENVIOS: usize = 256;
const BUFER_TX: usize = 2048;
/// Lo que se le dice al chip que mide cada página; detrás queda lugar para la
/// trama que la desborde.
const PAGINA: usize = 32 * 1024;
const MTU_MAXIMO: usize = 0x2000 - SOBRECARGA;
const MIB_N: usize = 24 + 25;

#[derive(Clone, Copy, PartialEq)]
enum Variante {
    L1e,
    L2eA,
    L2eB,
}

pub struct L1e {
    variante: Variante,
    tpd: Coherente,
    paginas: [Coherente; 2],
    escrito: Coherente,
    bufer_tx: Buferes,
    tx: Anillo,
    pagina: usize,
    leido: usize,
    secuencia: u16,
    mib: [u64; MIB_N],
}

impl L1e {
    pub fn nuevo(dma32: &Dma, regs: &Registros, revision: u8) -> Result<L1e, Fallo> {
        let variante = if revision >= 0xf0 {
            Variante::L2eB
        } else if regs.leer32(PHY_STATUS) & PHY_STATUS_100M != 0 {
            Variante::L1e
        } else {
            Variante::L2eA
        };
        let real = (PAGINA + MTU_MAXIMO + SOBRECARGA).next_multiple_of(32);
        Ok(L1e {
            variante,
            tpd: dma32.coherente(ENVIOS * 16)?,
            paginas: [dma32.coherente(real)?, dma32.coherente(real)?],
            escrito: dma32.coherente(8)?,
            bufer_tx: Buferes::nuevos(dma32, ENVIOS, BUFER_TX)?,
            tx: Anillo::nuevo(ENVIOS),
            pagina: 0,
            leido: 0,
            secuencia: 0,
            mib: [0; MIB_N],
        })
    }

    /// La página llena se devuelve al chip y se pasa a la otra.
    fn girar(&mut self, r: &Registros) {
        self.leido = 0;
        self.escrito.escribir(self.pagina * 4, 0u32);
        dma::publicar();
        r.escribir8(if self.pagina == 0 { PAGINA0_VALIDA } else { PAGINA1_VALIDA }, 1);
        self.pagina ^= 1;
    }
}

impl Motor for L1e {
    fn nombre(&self) -> &'static str {
        match self.variante {
            Variante::L1e => "Atheros L1E (AR8121/AR8113/AR8114)",
            Variante::L2eA => "Atheros L2E rev A",
            Variante::L2eB => "Atheros L2E rev B",
        }
    }

    fn gigabit(&self) -> bool {
        self.variante == Variante::L1e
    }

    fn capacidades(&self) -> Capacidades {
        let gigabit = if self.gigabit() { velocidades::G1 } else { 0 };
        Capacidades {
            mtu_maximo: MTU_MAXIMO as u16,
            suma_envio: true,
            suma_recepcion: true,
            segmentacion: 0xffff,
            vlan: true,
            filtro: true,
            promiscuo: true,
            velocidades: velocidades::M10 | velocidades::M100 | gigabit,
            despierta_magico: true,
            despierta_enlace: true,
            ..Capacidades::default()
        }
    }

    fn mascara(&self) -> u32 {
        ISR_SMB | ISR_TXF_UN | ISR_RXF_OV | ISR_MANUAL | ISR_GPHY | ISR_GPHY_LPW | ISR_DMA_TO
            | ISR_PHY_LINKDOWN | ISR_RX_PKT | ISR_TX_PKT
    }

    fn errores(&self) -> u32 {
        // El aviso manual es el que se levanta al perder la secuencia de páginas.
        ISR_DMA_TO | ISR_PHY_LINKDOWN | ISR_MANUAL
    }

    fn modo_reinicio(&self) -> u32 {
        MASTER_LED_MODE
    }

    fn preparar_phy(&self, r: &Registros, phy: &mut Phy<'_>) -> Result<(), Fallo> {
        r.escribir32(LTSSM_TEST_MODE, 0xe000);
        r.cambiar32(PCIE_1008, 0, 0x8000);
        r.escribir16(PHY_ENABLE, GPHY_NORMAL);
        espera::pausa_ms(2);
        r.escribir16(PHY_ENABLE, GPHY_NORMAL | GPHY_REINICIO);
        espera::pausa_ms(2);
        // Ajustes del PHY por sus registros de depuración.
        for (dir, dato) in [(0x0b, 0xbc00), (0x00, 0x02ef), (0x12, 0x4c04), (0x04, 0x8bbb), (0x05, 0x2c46)] {
            phy.escribir(PHY_DBG_DIR, dir)?;
            phy.escribir(PHY_DBG_DATO, dato)?;
        }
        espera::pausa_ms(1);
        phy.escribir(PHY_IER, 0x0c00)
    }

    fn programar(&mut self, r: &Registros, aparato: &Aparato, mtu: usize) -> Result<(), Fallo> {
        self.tx.vaciar();
        (self.pagina, self.leido, self.secuencia) = (0, 0, 0);
        self.tpd.poner_cero(0, self.tpd.largo());
        self.escrito.poner_cero(0, 8);
        for p in &self.paginas {
            p.poner_cero(0, p.largo());
        }
        dma::publicar();

        r.escribir32(WOL_CTRL, 0);
        r.escribir32(DESC_BASE_HI, (self.tpd.bus() >> 32) as u32);
        r.escribir32(TPD_ADDR_LO, self.tpd.bus() as u32);
        r.escribir32(TPD_SIZE, ENVIOS as u32);
        for (i, (lo, escrito, valida)) in
            [(PAGINA0_LO, ESCRITO0_LO, PAGINA0_VALIDA), (PAGINA1_LO, ESCRITO1_LO, PAGINA1_VALIDA)].into_iter().enumerate()
        {
            r.escribir32(lo, self.paginas[i].bus() as u32);
            r.escribir32(escrito, self.escrito.bus_en(i * 4) as u32);
            r.escribir8(valida, 1);
        }
        r.escribir32(PAGINA_TAM, PAGINA as u32);
        r.escribir32(LOAD_PTR, 1);
        r.escribir32(MB_TPD_PROD, 0);

        r.escribir32(MAC_IPG_IFG, IPG_VALOR);
        r.escribir32(MAC_HALF_DUPLX, HALF_DUPLX_VALOR);
        r.escribir16(IRQ_MODU_TIMER, 100);
        r.escribir16(IRQ_MODU_TIMER2, 100);
        r.escribir32(MASTER_CTRL, MASTER_LED_MODE | MASTER_ITIMER_EN | MASTER_ITIMER2_EN);
        r.escribir16(TRIG_RRD_TH, 1);
        r.escribir16(TRIG_TPD_TH, (ENVIOS / 2) as u16);
        r.escribir16(TRIG_RXTIMER, 4);
        r.escribir16(TRIG_TXTIMER, 133);
        r.escribir16(CMBDISDMA_TIMER, 50_000);
        let trama = mtu + SOBRECARGA;
        r.escribir32(MTU_REG, trama as u32);

        // Lo que PCIe permite por petición, con tope de 1024 bytes.
        let (carga, lectura) = Pci::de(aparato).tamanos_pcie()?.unwrap_or((128, 512));
        let codigo = |bytes: u32| (bytes / 128).max(1).ilog2().min(3);
        let (dmaw, dmar) = (codigo(carga), codigo(lectura));
        if self.variante != Variante::L2eB {
            let umbral = if mtu <= 1500 {
                trama
            } else if mtu < 6 * 1024 {
                trama * 2 / 3
            } else {
                trama / 2
            };
            r.escribir32(TX_EARLY_TH, umbral.div_ceil(8) as u32);
            r.escribir16(TXQ_CTRL + 2, 128 << dmar);
        }
        // Ráfaga de 5 TPD, modo mejorado y encendida.
        r.escribir16(TXQ_CTRL, 5 | 1 << 6 | 1 << 5);
        if self.variante != Variante::L2eB {
            r.escribir16(RXQ_JMBOSZ, (trama.div_ceil(8) & 0x7ff) as u16 | 1 << 11);
            let rxf = r.leer32(SRAM_RXF_LEN);
            r.escribir32(RXQ_RXF_PAUSE, (rxf.saturating_mul(4) / 5 & 0xfff) | (rxf / 5 & 0xfff) << 16);
        }
        // Comprueba sumas de IPv6, adelanta y enciende.
        r.escribir32(RXQ_CTRL, 1 << 7 | 1 << 30 | 1 << 31);
        // Escritura de recibidas, lecturas desordenadas y con prioridad.
        r.escribir32(DMA_CTRL, 1 << 21 | dmar << 4 | dmaw << 7 | 1 << 10 | 1 << 2 | 15 << 11 | 4 << 16);
        r.escribir32(SMB_TIMER, 200_000);
        Ok(())
    }

    fn mac_propio(&self, e: EstadoEnlace) -> u32 {
        (if e.velocidad == 1000 { 2 } else { 1 }) << MAC_SPEED_SHIFT
    }

    fn cambiar_mtu(&mut self, _dma: &Dma, _mtu: usize) -> Result<(), Fallo> {
        // Las páginas ya admiten la trama más grande.
        Ok(())
    }

    fn pendientes(&self) -> (usize, usize) {
        (self.tx.en_uso(), self.tx.cola().unwrap_or(0))
    }

    fn recoger_envios(&mut self, r: &Registros) {
        let hasta = usize::from(r.leer16(TPD_CONS));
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
            let c = Cabeceras::de(datos).ok_or(ErrorTx::NoSoportado)?;
            copia.extend_from_slice(datos);
            if c.ipv6 || c.ip != 14 || mss > 0x1fff || !c.preparar_segmentacion(&mut copia) {
                return Err(ErrorTx::NoSoportado);
            }
            // Este chip pide además el largo total de IP en cero.
            if let Some(largo) = copia.get_mut(c.ip + 2..c.ip + 4) {
                largo.fill(0);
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
        r.escribir32(MB_TPD_PROD, self.tx.cabeza() as u32);
        Ok(())
    }

    fn recibir(&mut self, r: &Registros, mtu: usize, tramas: &mut Vec<Trama>, errores: &mut u64) -> bool {
        for _ in 0..TRAMAS_POR_VUELTA {
            let escrito = self.escrito.leer32(self.pagina * 4) as usize;
            if self.leido >= escrito {
                return false;
            }
            dma::recoger();
            let p = &self.paginas[self.pagina];
            if self.leido + 16 > p.largo() {
                *errores += 1;
                self.girar(r);
                continue;
            }
            let numero = p.leer32(self.leido) as u16;
            let palabra = p.leer32(self.leido + 4);
            let banderas = p.leer32(self.leido + 8);
            let etiqueta = (p.leer32(self.leido + 12) >> 16) as u16;
            if numero != self.secuencia {
                // Se perdió la cuenta: el chip vuelve a empezar al reiniciarlo.
                *errores += 1;
                r.cambiar32(MASTER_CTRL, 0, 1 << 3);
                return false;
            }
            self.secuencia = self.secuencia.wrapping_add(1);
            let largo = (palabra >> 16 & 0x3fff) as usize;
            let (flg, err) = (banderas as u16, (banderas >> 16) as u16);
            let cabe = (18..=mtu.max(1500) + SOBRECARGA).contains(&largo) && self.leido + 16 + largo <= p.largo();
            if cabe && !(flg & RX_ERR != 0 && err & ERR_GRAVE != 0) {
                let mut datos = alloc::vec![0; largo - 4];
                p.copiar_de(self.leido + 16, &mut datos);
                let comprobada = flg & (RX_IPV4 | RX_IPV6) != 0 && flg & RX_TCP_UDP != 0 && err & ERR_SUMAS == 0;
                let vlan = (flg & RX_VLAN != 0).then(|| vlan_del_chip(etiqueta));
                let suma = if comprobada { Suma::Bien } else { Suma::SinComprobar };
                tramas.push(Trama { datos, suma, vlan, cola: 0 });
            } else {
                *errores += 1;
            }
            self.leido += (largo + 16).next_multiple_of(32);
            if self.leido >= PAGINA {
                self.girar(r);
            }
        }
        true
    }

    /// Los contadores del MAC se borran al leerlos.
    fn sumar_estadisticas(&mut self, r: &Registros) {
        for (i, total) in self.mib.iter_mut().enumerate() {
            let en = if i < 24 { MIB_RX + i * 4 } else { MIB_TX + (i - 24) * 4 };
            *total += u64::from(r.leer32(en));
        }
    }

    fn reportar(&self, c: &mut Contadores) {
        let m = &self.mib;
        // Desborde de la FIFO y de las páginas.
        c.rx_perdidas = m[18] + m[19];
        for (nombre, i) in [
            ("CRC", 5),
            ("de largo erróneo", 6),
            ("desalineadas", 20),
            ("colisiones tardías", 24 + 17),
            ("abortadas por colisiones", 24 + 18),
            ("faltas de datos al enviar", 24 + 19),
        ] {
            c.otros.push((String::from(nombre), m[i]));
        }
    }

    fn dormir(&mut self, r: &Registros, despertar: Despertar, _enlace: EstadoEnlace) -> Result<(), Fallo> {
        r.cambiar32(PCIE_PHYMISC, 0, 1 << 2);
        if !despertar.magico && !despertar.enlace {
            r.escribir32(WOL_CTRL, 0);
            r.escribir16(PHY_ENABLE, GPHY_APAGADO | GPHY_REINICIO);
            return Ok(());
        }
        // Dormido el enlace baja a 10 Mb.
        let mut phy = Phy(r);
        if self.gigabit() {
            phy.escribir(mii::GBCR, 0)?;
        }
        phy.escribir(mii::ANAR, 0x0021)?;
        phy.escribir(mii::BMCR, mii::BMCR_REINICIO | mii::BMCR_AUTONEGOCIAR | mii::BMCR_RENEGOCIAR)?;
        let mut wol = 0;
        let mut c = MAC_RX_EN | 1 << MAC_SPEED_SHIFT | 7 << MAC_PRMLEN_SHIFT;
        if despertar.magico {
            wol |= WOL_MAGIC;
            c |= MAC_BC_EN;
        }
        if despertar.enlace {
            wol |= WOL_ENLACE;
            phy.escribir(PHY_IER, 0x0400)?;
        }
        phy.leer(PHY_ISR)?;
        r.escribir32(WOL_CTRL, wol);
        r.escribir32(MAC_CTRL, c);
        Ok(())
    }
}
