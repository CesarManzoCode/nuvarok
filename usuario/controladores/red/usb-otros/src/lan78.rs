//! LAN7800, 7850 y 7801: USB 3.0 a gigabit, con sumas de envío, TSO, VLAN,
//! filtros exactos y por tabla, agregación y contadores propios.

use red_usb::preludio::*;

use crate::smsc::{self, cambiar, escribir, leer};

const LEER_CONTADORES: u8 = 0xa2;

const ID_REV: u16 = 0x00;
const INT_STS: u16 = 0x0c;
const HW_CFG: u16 = 0x10;
const PMT_CTL: u16 = 0x14;
const E2P_CMD: u16 = 0x40;
const E2P_DATO: u16 = 0x44;
const USB_CFG0: u16 = 0x80;
const BURST_CAP: u16 = 0x90;
const BULK_IN_DLY: u16 = 0x94;
const RFE_CTL: u16 = 0xb0;
const FCT_RX_CTL: u16 = 0xc0;
const FCT_TX_CTL: u16 = 0xc4;
const FCT_RX_FIN: u16 = 0xc8;
const FCT_TX_FIN: u16 = 0xcc;
const FCT_FLOW: u16 = 0xd0;
const MAC_CR: u16 = 0x100;
const MAC_RX: u16 = 0x104;
const MAC_TX: u16 = 0x108;
const FLOW: u16 = 0x10c;
const RX_ADDRH: u16 = 0x118;
const RX_ADDRL: u16 = 0x11c;
const MII_ACC: u16 = 0x120;
const MII_DATA: u16 = 0x124;
const WUCSR: u16 = 0x140;
/// Filtros exactos: cada uno, alta en +0 y baja en +4.
const MAF: u16 = 0x400;
const FILTROS_EXACTOS: usize = 33;

const HW_CLK125: u32 = 0x0200_0000;
const HW_REFCLK25: u32 = 0x0100_0000;
const HW_MEF: u32 = 0x10;
const HW_LRST: u32 = 0x02;
const PMT_READY: u32 = 0x80;
const PMT_SUS_MODE: u32 = 0x60;
const PMT_SUS_MODE_3: u32 = 0x60;
const PMT_PHY_RST: u32 = 0x10;
const PMT_WOL_EN: u32 = 0x08;
const PMT_PHY_WAKE: u32 = 0x04;
const PMT_WUPS: u32 = 0x03;
const USB_BIR: u32 = 0x40;
const USB_BCE: u32 = 0x20;
const FCT_EN: u32 = 0x8000_0000;
const RFE_TABLA_GRUPOS: u32 = 0x008;
const RFE_EXACTOS: u32 = 0x002;
const RFE_VLAN_FILTRO: u32 = 0x020;
const RFE_VLAN_QUITAR: u32 = 0x080;
const RFE_UNI: u32 = 0x100;
const RFE_MULTI: u32 = 0x200;
const RFE_DIFUSION: u32 = 0x400;
const MAC_GMII: u32 = 0x0008_0000;
const MAC_EEE: u32 = 0x0002_0000;
const MAC_AUTO: u32 = 0x1000 | 0x800;
const MAC_COMPLETO: u32 = 0x08;
const MAC_VELOCIDAD: u32 = 0x06;
const MAC_100: u32 = 0x02;
const MAC_1000: u32 = 0x04;
const WU_MPEN: u32 = 0x02;
const DIR_VALIDA: u32 = 0x8000_0000;

const TX_LSO: u32 = 0x0800_0000;
const TX_IPE_TPE: u32 = 0x0400_0000 | 0x0200_0000;
const TX_VLAN: u32 = 0x0100_0000;
const TX_FCS: u32 = 0x0040_0000;
const RX_VLAN: u32 = 0x0080_0000;
const RX_RED: u32 = 0x0040_0000;
const RX_ERRORES_DUROS: u32 = 0x003f_0000;

const TABLA_VLAN: u32 = 0;
const TABLA_GRUPOS: u32 = 128;
const MTU_MAXIMO: u16 = 9000;

pub struct Lan78 {
    puntos: Puntos,
    mac: [u8; 6],
    id: u32,
    phy: u8,
    velocidad_usb: controlador::buses::usb::Velocidad,
    mtu: u16,
    rfe: u32,
    grupos: [u32; 16],
    exactos: Vec<[u8; 6]>,
    vlan: [u32; 128],
    enlace: EstadoEnlace,
    despertar: Despertar,
}

impl Lan78 {
    pub fn iniciar(usb: &Usb, diario: &mut Diario) -> Result<Lan78, Fallo> {
        let (_, puntos) = usb.puntos_de(|_| true)?;
        let id = leer(usb, ID_REV)?;
        // Antes del reinicio: los registros pueden traer la MAC de la OTP.
        let previa = smsc::mac_de_registros(usb, RX_ADDRL, RX_ADDRH)?;
        let guardada = match previa {
            Some(m) => Some(m),
            None => smsc::mac_de_eeprom(usb, E2P_CMD, E2P_DATO)?,
        };
        let mut chip = Lan78 {
            puntos,
            mac: mac_o_azar(guardada, diario),
            id,
            phy: 1,
            velocidad_usb: usb.aparato.velocidad(),
            mtu: 1500,
            rfe: RFE_DIFUSION | RFE_EXACTOS | RFE_VLAN_QUITAR,
            grupos: [0; 16],
            exactos: Vec::new(),
            vlan: [0; 128],
            enlace: EstadoEnlace::default(),
            despertar: Despertar::default(),
        };
        chip.encender(usb)?;
        diario.anotar(format!("chip {:#06x}, revisión {:#06x}, PHY en {}", id >> 16, id & 0xffff, chip.phy));
        Ok(chip)
    }

    /// El LAN7801 no trae PHY dentro.
    fn externo(&self) -> bool {
        self.id >> 16 == 0x7801
    }

    fn phy<'a>(&self, usb: &'a Usb) -> smsc::Phy<'a> {
        smsc::Phy { usb, acceso: MII_ACC, dato: MII_DATA, dir: self.phy }
    }

    /// Bytes de cada ráfaga y el tamaño de paquete en que se cuentan.
    fn rafaga(&self) -> (usize, usize) {
        use controlador::buses::usb::Velocidad;
        match self.velocidad_usb {
            Velocidad::Super | Velocidad::SuperPlus => (32 * 1024, 1024),
            Velocidad::Alta => (16 * 1024, 512),
            _ => (10 * 1024, 64),
        }
    }

    fn encender(&mut self, usb: &Usb) -> Result<(), Fallo> {
        cambiar(usb, HW_CFG, 0, HW_LRST)?;
        smsc::esperar(usb, HW_CFG, HW_LRST, 0, "reiniciar")?;
        self.poner_mac(usb)?;
        cambiar(usb, USB_CFG0, 0, USB_BIR)?;
        let (bytes, paquete) = self.rafaga();
        escribir(usb, BURST_CAP, (bytes / paquete) as u32)?;
        escribir(usb, BULK_IN_DLY, 0x2000)?;
        cambiar(usb, HW_CFG, 0, HW_MEF | HW_CLK125 | HW_REFCLK25)?;
        cambiar(usb, USB_CFG0, 0, USB_BCE)?;
        escribir(usb, FCT_RX_FIN, (12 * 1024 - 512) / 512)?;
        escribir(usb, FCT_TX_FIN, (12 * 1024 - 512) / 512)?;
        escribir(usb, INT_STS, u32::MAX)?;
        escribir(usb, FLOW, 0)?;
        escribir(usb, FCT_FLOW, 0)?;
        self.poner_filtro(usb)?;
        smsc::puerto_datos(usb, TABLA_VLAN, &self.vlan)?;
        cambiar(usb, PMT_CTL, 0, PMT_PHY_RST)?;
        smsc::esperar(usb, PMT_CTL, PMT_PHY_RST | PMT_READY, PMT_READY, "reiniciar el PHY")?;
        let quitar = MAC_AUTO | MAC_EEE | if self.externo() { MAC_GMII } else { 0 };
        cambiar(usb, MAC_CR, quitar, 0)?;
        if self.externo() {
            self.buscar_phy(usb)?;
        }
        use mii::Mii;
        self.phy(usb).mii_escribir(mii::BMCR, 0x8000)?;
        espera::pausa_ms(50);
        mii::negociar(&mut self.phy(usb), Negociar::Todo, true)?;
        self.enlace = EstadoEnlace::default();
        self.parar_mac(usb)?;
        self.marchar_mac(usb)
    }

    fn buscar_phy(&mut self, usb: &Usb) -> Result<(), Fallo> {
        for dir in 0..32 {
            self.phy = dir;
            use mii::Mii;
            // PHYID1.
            let id = self.phy(usb).mii_leer(2)?;
            if id != 0 && id != 0xffff {
                return Ok(());
            }
        }
        Err(Fallo::nuevo(Causa::Protocolo, "el LAN7801 no encuentra su PHY externo en ninguna dirección"))
    }

    fn parar_mac(&self, usb: &Usb) -> Result<(), Fallo> {
        cambiar(usb, MAC_RX, 1, 0)?;
        cambiar(usb, MAC_TX, 1, 0)
    }

    fn marchar_mac(&self, usb: &Usb) -> Result<(), Fallo> {
        // Cabecera, VLAN y CRC.
        let largo = u32::from(self.mtu) + 22;
        cambiar(usb, MAC_RX, 0x3fff_0000, largo << 16 & 0x3fff_0000)?;
        cambiar(usb, MAC_TX, 0, 1)?;
        cambiar(usb, FCT_TX_CTL, 0, FCT_EN)?;
        cambiar(usb, MAC_RX, 0, 1)?;
        cambiar(usb, FCT_RX_CTL, 0, FCT_EN)
    }

    fn poner_mac(&self, usb: &Usb) -> Result<(), Fallo> {
        let (baja, alta) = smsc::palabras(&self.mac);
        escribir(usb, RX_ADDRL, baja)?;
        escribir(usb, RX_ADDRH, alta)?;
        escribir(usb, MAF + 4, baja)?;
        escribir(usb, MAF, alta | DIR_VALIDA)
    }

    fn poner_filtro(&self, usb: &Usb) -> Result<(), Fallo> {
        smsc::puerto_datos(usb, TABLA_GRUPOS, &self.grupos)?;
        // El 0 es la dirección propia.
        for i in 1..FILTROS_EXACTOS {
            let reg = MAF + 8 * i as u16;
            escribir(usb, reg, 0)?;
            if let Some(d) = self.exactos.get(i - 1) {
                let (baja, alta) = smsc::palabras(d);
                escribir(usb, reg + 4, baja)?;
                escribir(usb, reg, alta | DIR_VALIDA)?;
            }
        }
        escribir(usb, RFE_CTL, self.rfe)
    }
}

impl Chip for Lan78 {
    fn nombre(&self) -> String {
        format!("Microchip LAN{:04x}", self.id >> 16)
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn puntos(&self) -> Puntos {
        self.puntos
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            mtu_maximo: MTU_MAXIMO,
            suma_envio: true,
            segmentacion: self.rafaga().0.saturating_sub(22) as u32,
            vlan: true,
            filtro: true,
            promiscuo: true,
            velocidades: velocidades::M10 | velocidades::M100 | velocidades::G1,
            despierta_magico: true,
            despierta_enlace: true,
            ..Capacidades::default()
        }
    }

    fn medidas(&self) -> Medidas {
        let bytes = self.rafaga().0;
        Medidas { rx: bytes, rx_en_vuelo: 8, tx: bytes }
    }

    /// Dos órdenes y la trama; varias por transferencia, cada una a 4 bytes.
    fn armar(&mut self, bufer: &mut Vec<u8>, envio: &Envio<'_>) -> Result<bool, ErrorTx> {
        let inicio = bufer.len().next_multiple_of(4);
        if !bufer.is_empty() && inicio + 8 + envio.datos.len() > self.rafaga().0 {
            return Ok(false);
        }
        bufer.resize(inicio, 0);
        let mut a = (envio.datos.len() as u32 & 0x000f_ffff) | TX_FCS;
        let mut b = 0;
        if envio.suma.is_some() {
            a |= TX_IPE_TPE;
        }
        if let Some(mss) = envio.segmentar {
            a |= TX_LSO;
            b |= u32::from(mss.max(8)) << 16 & 0x3fff_0000;
        }
        if let Some(etiqueta) = envio.vlan {
            a |= TX_VLAN;
            b |= u32::from(etiqueta);
        }
        bufer.extend_from_slice(&a.to_le_bytes());
        bufer.extend_from_slice(&b.to_le_bytes());
        bufer.extend_from_slice(envio.datos);
        Ok(true)
    }

    /// Por trama: órdenes de 4, 4 y 2 bytes, trama con CRC y relleno.
    fn desarmar(&mut self, mut b: &[u8], recibo: &mut Recibo) {
        while let (Some(a), Some(c_b)) = (le32(b, 0), le32(b, 4)) {
            let largo = (a & 0x3fff) as usize;
            let Some(t) = b.get(10..10 + largo).filter(|_| largo >= 4) else {
                recibo.errores += 1;
                return;
            };
            if a & RX_RED != 0 && a & RX_ERRORES_DUROS != 0 {
                recibo.errores += 1;
            } else {
                let vlan = (a & RX_VLAN != 0).then_some(c_b as u16);
                recibo.entregar(t.get(..largo - 4).unwrap_or(&[]), Suma::SinComprobar, vlan);
            }
            b = b.get(10 + largo + (4 - (largo + 2) % 4) % 4..).unwrap_or(&[]);
        }
    }

    fn leer_enlace(&mut self, usb: &Usb) -> Result<EstadoEnlace, Fallo> {
        let e = mii::enlace(&mut self.phy(usb), true)?;
        if e.arriba && e != self.enlace {
            let mut v = if e.duplex == 2 { MAC_COMPLETO } else { 0 };
            v |= match e.velocidad {
                1000 => MAC_1000,
                100 => MAC_100,
                _ => 0,
            };
            self.parar_mac(usb)?;
            cambiar(usb, MAC_CR, MAC_VELOCIDAD | MAC_COMPLETO, v)?;
            self.marchar_mac(usb)?;
        }
        self.enlace = e;
        Ok(e)
    }

    fn contadores(&self, usb: &Usb, c: &mut Contadores) {
        // 47 contadores de 32 bits.
        let mut b = [0u8; 188];
        if usb.leer_fab(LEER_CONTADORES, 0, 0, &mut b).is_err() {
            return;
        }
        for (i, nombre) in [
            (0, "errores de CRC recibidos"),
            (1, "errores de alineación"),
            (4, "tramas cortas"),
            (5, "tramas largas"),
            (6, "tramas tiradas por el chip"),
            (13, "pausas recibidas"),
            (23, "errores de CRC enviados"),
            (25, "pérdidas de portadora"),
            (29, "colisiones excesivas"),
            (30, "colisiones tardías"),
            (37, "pausas enviadas"),
        ] {
            c.otros.push((String::from(nombre), u64::from(le32(&b, i * 4).unwrap_or(0))));
        }
    }

    fn fijar_mac(&mut self, usb: &Usb, mac: [u8; 6]) -> Result<(), Fallo> {
        self.mac = mac;
        self.poner_mac(usb)
    }

    fn fijar_mtu(&mut self, usb: &Usb, mtu: u16) -> Result<(), Fallo> {
        self.mtu = mtu;
        self.parar_mac(usb)?;
        self.marchar_mac(usb)
    }

    fn filtrar(&mut self, usb: &Usb, f: &Filtro) -> Result<(), Fallo> {
        let mut v = self.rfe & RFE_VLAN_FILTRO | RFE_DIFUSION | RFE_EXACTOS | RFE_VLAN_QUITAR;
        self.grupos = [0; 16];
        self.exactos = f.direcciones.iter().copied().take(FILTROS_EXACTOS - 1).collect();
        if f.promiscuo {
            v |= RFE_UNI | RFE_MULTI;
        }
        // Las que no caben en los filtros exactos obligan a aceptar todo.
        if f.direcciones.len() > FILTROS_EXACTOS - 1 {
            v |= RFE_UNI;
        }
        if f.todos_los_grupos {
            v |= RFE_MULTI;
        } else {
            let mut sobran = Vec::new();
            for &g in &f.grupos {
                if self.exactos.len() < FILTROS_EXACTOS - 1 {
                    self.exactos.push(g);
                } else {
                    sobran.push(g);
                }
            }
            if !sobran.is_empty() {
                self.grupos = smsc::tabla512(&sobran);
                v |= RFE_TABLA_GRUPOS;
            }
        }
        self.rfe = v;
        self.poner_filtro(usb)
    }

    fn filtrar_vlan(&mut self, usb: &Usb, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        self.vlan = [0; 128];
        for &v in vlan.unwrap_or(&[]) {
            if let Some(p) = self.vlan.get_mut(usize::from(v >> 5)) {
                *p |= 1 << (v & 31);
            }
        }
        smsc::puerto_datos(usb, TABLA_VLAN, &self.vlan)?;
        self.rfe = self.rfe & !RFE_VLAN_FILTRO | if vlan.is_some() { RFE_VLAN_FILTRO } else { 0 };
        escribir(usb, RFE_CTL, self.rfe)
    }

    fn negociar(&mut self, usb: &Usb, como: Negociar) -> Result<(), Fallo> {
        mii::negociar(&mut self.phy(usb), como, true)
    }

    fn despertar_con(&mut self, _usb: &Usb, que: Despertar) -> Result<(), Fallo> {
        self.despertar = que;
        Ok(())
    }

    fn dormir(&mut self, usb: &Usb) -> Result<bool, Fallo> {
        let d = self.despertar;
        if !d.magico && !d.enlace {
            self.detener(usb);
            return Ok(false);
        }
        let mut pmt = PMT_WOL_EN;
        if d.enlace {
            pmt |= PMT_PHY_WAKE;
        }
        // Con paquete mágico, el modo de suspensión 3; solo enlace, el 0.
        if d.magico {
            pmt |= PMT_SUS_MODE_3;
        }
        escribir(usb, WUCSR, if d.magico { WU_MPEN } else { 0 })?;
        cambiar(usb, PMT_CTL, PMT_SUS_MODE | PMT_PHY_RST, pmt)?;
        cambiar(usb, PMT_CTL, 0, PMT_WUPS)?;
        Ok(true)
    }

    fn despertar(&mut self, usb: &mut Usb) -> Result<(), Fallo> {
        smsc::esperar(usb, PMT_CTL, PMT_READY, PMT_READY, "estar listo tras dormir")?;
        escribir(usb, WUCSR, 0)?;
        cambiar(usb, PMT_CTL, PMT_WOL_EN | PMT_PHY_WAKE, PMT_WUPS)?;
        self.encender(usb)
    }

    fn detener(&mut self, usb: &Usb) {
        let _ = self.parar_mac(usb);
    }
}
