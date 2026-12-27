//! LAN7500 y LAN7505: USB 2.0 a gigabit con sumas de envío, TSO y filtros
//! exactos y por tabla.

use red_usb::preludio::*;

use crate::smsc::{self, cambiar, escribir, leer};

const ID_REV: u16 = 0x00;
const INT_STS: u16 = 0x0c;
const HW_CFG: u16 = 0x10;
const PMT_CTL: u16 = 0x14;
const BURST_CAP: u16 = 0x34;
const INT_EP_CTL: u16 = 0x38;
const BULK_IN_DLY: u16 = 0x3c;
const E2P_CMD: u16 = 0x40;
const E2P_DATO: u16 = 0x44;
const RFE_CTL: u16 = 0x60;
const FCT_RX_CTL: u16 = 0x90;
const FCT_TX_CTL: u16 = 0x94;
const FCT_RX_FIN: u16 = 0x98;
const FCT_TX_FIN: u16 = 0x9c;
const FCT_FLOW: u16 = 0xa0;
const MAC_CR: u16 = 0x100;
const MAC_RX: u16 = 0x104;
const MAC_TX: u16 = 0x108;
const FLOW: u16 = 0x10c;
const RX_ADDRH: u16 = 0x118;
const RX_ADDRL: u16 = 0x11c;
const MII_ACCESS: u16 = 0x120;
const MII_DATA: u16 = 0x124;
const WUCSR: u16 = 0x140;
const ADDR_FILTX: u16 = 0x300;

const HW_BIR: u32 = 0x80;
const HW_MEF: u32 = 0x10;
const HW_BCE: u32 = 0x04;
const HW_LRST: u32 = 0x02;
const PMT_DEV_RDY: u32 = 0x80;
const PMT_SUS_MODE: u32 = 0x60;
const PMT_PHY_RST: u32 = 0x10;
const PMT_WOL_EN: u32 = 0x08;
const PMT_WUPS: u32 = 0x03;
const FCT_EN: u32 = 0x8000_0000;
const MAC_ADD_ASD: u32 = 0x1000 | 0x800;
const RFE_DPF: u32 = 0x002;
const RFE_MHF: u32 = 0x008;
const RFE_AU: u32 = 0x100;
const RFE_AM: u32 = 0x200;
const RFE_AB: u32 = 0x400;
const WU_MPEN: u32 = 0x02;
const DIR_VALIDA: u32 = 0x8000_0000;

const TX_FCS: u32 = 0x0040_0000;
const TX_IPE_TPE: u32 = 0x0400_0000 | 0x0200_0000;
const TX_LSO: u32 = 0x0800_0000;
const RX_RED: u32 = 0x0040_0000;

const PHY_INTERNO: u8 = 1;
/// Dónde empieza la tabla de grupos dentro de la memoria de filtros.
const TABLA_GRUPOS: u32 = 128;
const MTU_MAXIMO: u16 = 9000;
const TSO_MAXIMO: usize = 8 * 1024;

pub struct Smsc75 {
    puntos: Puntos,
    mac: [u8; 6],
    id: u32,
    alta: bool,
    mtu: u16,
    rfe: u32,
    grupos: [u32; 16],
    magico: bool,
}

impl Smsc75 {
    pub fn iniciar(usb: &Usb, diario: &mut Diario) -> Result<Smsc75, Fallo> {
        let (_, puntos) = usb.puntos_de(|_| true)?;
        smsc::esperar(usb, PMT_CTL, PMT_DEV_RDY, PMT_DEV_RDY, "estar listo")?;
        let id = leer(usb, ID_REV)?;
        let previa = smsc::mac_de_registros(usb, RX_ADDRL, RX_ADDRH)?;
        let guardada = smsc::mac_de_eeprom(usb, E2P_CMD, E2P_DATO)?;
        let mut chip = Smsc75 {
            puntos,
            mac: mac_o_azar(guardada.or(previa), diario),
            id,
            alta: usb.aparato.velocidad() != controlador::buses::usb::Velocidad::Completa,
            mtu: 1500,
            rfe: RFE_AB | RFE_DPF,
            grupos: [0; 16],
            magico: false,
        };
        chip.encender(usb)?;
        diario.anotar(format!("chip {:#06x}, revisión {:#06x}", id >> 16, id & 0xffff));
        Ok(chip)
    }

    fn phy<'a>(&self, usb: &'a Usb) -> smsc::Phy<'a> {
        smsc::Phy { usb, acceso: MII_ACCESS, dato: MII_DATA, dir: PHY_INTERNO }
    }

    fn rafaga(&self) -> usize {
        if self.alta { 16 * 1024 + 5 * 512 } else { 6 * 1024 + 33 * 64 }
    }

    fn encender(&mut self, usb: &Usb) -> Result<(), Fallo> {
        cambiar(usb, HW_CFG, 0, HW_LRST)?;
        smsc::esperar(usb, HW_CFG, HW_LRST, 0, "reiniciar")?;
        cambiar(usb, PMT_CTL, 0, PMT_PHY_RST)?;
        smsc::esperar(usb, PMT_CTL, PMT_PHY_RST | PMT_DEV_RDY, PMT_DEV_RDY, "reiniciar el PHY")?;
        self.poner_mac(usb)?;
        cambiar(usb, HW_CFG, 0, HW_BIR)?;
        escribir(usb, BURST_CAP, (self.rafaga() / if self.alta { 512 } else { 64 }) as u32)?;
        escribir(usb, BULK_IN_DLY, 0x2000)?;
        cambiar(usb, HW_CFG, 0, HW_MEF | HW_BCE)?;
        escribir(usb, FCT_RX_FIN, (20 * 1024 - 512) / 512)?;
        escribir(usb, FCT_TX_FIN, (12 * 1024 - 512) / 512)?;
        escribir(usb, INT_STS, u32::MAX)?;
        escribir(usb, FLOW, 0)?;
        escribir(usb, FCT_FLOW, 0)?;
        self.poner_filtro(usb)?;
        use mii::Mii;
        self.phy(usb).mii_escribir(mii::BMCR, 0x8000)?;
        espera::pausa_ms(50);
        mii::negociar(&mut self.phy(usb), Negociar::Todo, true)?;
        cambiar(usb, INT_EP_CTL, 0, 1 << 17)?;
        // El MAC toma velocidad y dúplex del PHY.
        cambiar(usb, MAC_CR, 0, MAC_ADD_ASD)?;
        cambiar(usb, MAC_TX, 0, 1)?;
        cambiar(usb, FCT_TX_CTL, 0, FCT_EN)?;
        self.poner_largo(usb)?;
        cambiar(usb, FCT_RX_CTL, 0, FCT_EN)
    }

    /// El largo máximo se cambia con la recepción parada.
    fn poner_largo(&self, usb: &Usb) -> Result<(), Fallo> {
        cambiar(usb, MAC_RX, 1, 0)?;
        // Cabecera, VLAN y CRC.
        let largo = u32::from(self.mtu) + 22;
        cambiar(usb, MAC_RX, 0x3fff_0000, largo << 16 & 0x3fff_0000)?;
        cambiar(usb, MAC_RX, 0, 1)
    }

    fn poner_mac(&self, usb: &Usb) -> Result<(), Fallo> {
        let (baja, alta) = smsc::palabras(&self.mac);
        escribir(usb, RX_ADDRH, alta)?;
        escribir(usb, RX_ADDRL, baja)?;
        escribir(usb, ADDR_FILTX, alta | DIR_VALIDA)?;
        escribir(usb, ADDR_FILTX + 4, baja)
    }

    fn poner_filtro(&self, usb: &Usb) -> Result<(), Fallo> {
        smsc::puerto_datos(usb, TABLA_GRUPOS, &self.grupos)?;
        escribir(usb, RFE_CTL, self.rfe)
    }
}

impl Chip for Smsc75 {
    fn nombre(&self) -> String {
        format!("SMSC LAN75xx ({:04x})", self.id >> 16)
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
            segmentacion: TSO_MAXIMO as u32,
            filtro: true,
            promiscuo: true,
            velocidades: velocidades::M10 | velocidades::M100 | velocidades::G1,
            despierta_magico: true,
            ..Capacidades::default()
        }
    }

    fn medidas(&self) -> Medidas {
        // Una trama jumbo no cabe en la ráfaga de velocidad completa.
        Medidas { rx: self.rafaga(), rx_en_vuelo: 8, tx: 0 }
    }

    fn armar(&mut self, bufer: &mut Vec<u8>, envio: &Envio<'_>) -> Result<bool, ErrorTx> {
        if !bufer.is_empty() {
            return Ok(false);
        }
        let mut a = (envio.datos.len() as u32 & 0x000f_ffff) | TX_FCS;
        let mut b = 0;
        if envio.suma.is_some() {
            a |= TX_IPE_TPE;
        }
        if let Some(mss) = envio.segmentar {
            a |= TX_LSO;
            b |= u32::from(mss.max(8)) << 16 & 0x3fff_0000;
        }
        bufer.extend_from_slice(&a.to_le_bytes());
        bufer.extend_from_slice(&b.to_le_bytes());
        bufer.extend_from_slice(envio.datos);
        Ok(true)
    }

    /// Por trama: dos órdenes, 2 bytes de relleno, trama con CRC y relleno a 4.
    fn desarmar(&mut self, mut b: &[u8], recibo: &mut Recibo) {
        while let Some(a) = le32(b, 0) {
            let total = (a & 0x3fff) as usize;
            let Some(largo) = total.checked_sub(2).filter(|&l| l >= 4) else {
                recibo.errores += 1;
                return;
            };
            let Some(t) = b.get(10..10 + largo) else {
                recibo.errores += 1;
                return;
            };
            if a & RX_RED != 0 {
                recibo.errores += 1;
            } else {
                recibo.simple(t.get(..largo - 4).unwrap_or(&[]));
            }
            b = b.get(10 + largo + (4 - (largo + 2) % 4) % 4..).unwrap_or(&[]);
        }
    }

    fn leer_enlace(&mut self, usb: &Usb) -> Result<EstadoEnlace, Fallo> {
        escribir(usb, INT_STS, u32::MAX)?;
        mii::enlace(&mut self.phy(usb), true)
    }

    fn fijar_mac(&mut self, usb: &Usb, mac: [u8; 6]) -> Result<(), Fallo> {
        self.mac = mac;
        self.poner_mac(usb)
    }

    fn fijar_mtu(&mut self, usb: &Usb, mtu: u16) -> Result<(), Fallo> {
        self.mtu = mtu;
        self.poner_largo(usb)
    }

    fn filtrar(&mut self, usb: &Usb, f: &Filtro) -> Result<(), Fallo> {
        let mut v = RFE_AB | RFE_DPF;
        self.grupos = [0; 16];
        if f.promiscuo || !f.direcciones.is_empty() {
            v |= RFE_AU | RFE_AM;
        }
        if f.todos_los_grupos {
            v |= RFE_AM;
        } else if !f.grupos.is_empty() {
            self.grupos = smsc::tabla512(&f.grupos);
            v |= RFE_MHF;
        }
        self.rfe = v;
        self.poner_filtro(usb)
    }

    fn negociar(&mut self, usb: &Usb, como: Negociar) -> Result<(), Fallo> {
        mii::negociar(&mut self.phy(usb), como, true)
    }

    fn despertar_con(&mut self, _usb: &Usb, que: Despertar) -> Result<(), Fallo> {
        if que.enlace {
            return Err(Fallo::no_soportado("despertar por enlace en LAN75xx"));
        }
        self.magico = que.magico;
        Ok(())
    }

    fn dormir(&mut self, usb: &Usb) -> Result<bool, Fallo> {
        if !self.magico {
            self.detener(usb);
            return Ok(false);
        }
        cambiar(usb, WUCSR, 0, WU_MPEN)?;
        cambiar(usb, PMT_CTL, PMT_SUS_MODE | PMT_PHY_RST, PMT_WOL_EN | PMT_WUPS)?;
        Ok(true)
    }

    fn despertar(&mut self, usb: &mut Usb) -> Result<(), Fallo> {
        smsc::esperar(usb, PMT_CTL, PMT_DEV_RDY, PMT_DEV_RDY, "estar listo tras dormir")?;
        cambiar(usb, WUCSR, WU_MPEN, 0)?;
        cambiar(usb, PMT_CTL, PMT_WOL_EN, PMT_WUPS)?;
        self.encender(usb)
    }

    fn detener(&mut self, usb: &Usb) {
        let _ = cambiar(usb, MAC_RX, 1, 0);
        let _ = cambiar(usb, MAC_TX, 1, 0);
    }
}
