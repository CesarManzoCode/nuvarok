//! LAN9500, 9505, 9512/9514, 9730 y familia: USB 2.0 a 10/100 con suma de
//! envío y varias tramas por transferencia.

use red_usb::preludio::*;

use crate::smsc::{self, cambiar, escribir, leer};

const ID_REV: u16 = 0x00;
const INT_STS: u16 = 0x08;
const TX_CFG: u16 = 0x10;
const HW_CFG: u16 = 0x14;
const PM_CTRL: u16 = 0x20;
const LED_GPIO: u16 = 0x24;
const AFC_CFG: u16 = 0x2c;
const E2P_CMD: u16 = 0x30;
const E2P_DATO: u16 = 0x34;
const BURST_CAP: u16 = 0x38;
const INT_EP_CTL: u16 = 0x68;
const BULK_IN_DLY: u16 = 0x6c;
const MAC_CR: u16 = 0x100;
const ADDRH: u16 = 0x104;
const ADDRL: u16 = 0x108;
const HASHH: u16 = 0x10c;
const HASHL: u16 = 0x110;
const MII_ADDR: u16 = 0x114;
const MII_DATA: u16 = 0x118;
const FLOW: u16 = 0x11c;
const VLAN1: u16 = 0x120;
const WUCSR: u16 = 0x12c;
const COE_CR: u16 = 0x130;

const HW_BIR: u32 = 0x1000;
const HW_RXDOFF: u32 = 0x600;
const HW_MEF: u32 = 0x20;
const HW_LRST: u32 = 0x08;
const HW_BCE: u32 = 0x02;
const MAC_RCVOWN: u32 = 0x0080_0000;
const MAC_FDPX: u32 = 0x0010_0000;
const MAC_MCPAS: u32 = 0x0008_0000;
const MAC_PRMS: u32 = 0x0004_0000;
const MAC_HPFILT: u32 = 0x2000;
const MAC_TXEN: u32 = 0x08;
const MAC_RXEN: u32 = 0x04;
const PM_SUS_MODE: u32 = 0x60;
const PM_PHY_RST: u32 = 0x10;
const PM_WOL_EN: u32 = 0x08;
const PM_WUPS: u32 = 0x03;
const PM_WUPS_WOL: u32 = 0x02;
const WU_MPR: u32 = 0x20;
const WU_MPEN: u32 = 0x02;

const RX_ERROR: u32 = 0x8000;
const TX_PRIMERO: u32 = 0x2000;
const TX_ULTIMO: u32 = 0x1000;
const TX_B_SUMA: u32 = 0x4000;

const PHY_INTERNO: u8 = 1;

pub struct Smsc95 {
    puntos: Puntos,
    mac: [u8; 6],
    id: u32,
    alta: bool,
    /// Los bits de filtro de MAC_CR.
    filtro: u32,
    hash: [u32; 2],
    duplex_completo: bool,
    magico: bool,
}

impl Smsc95 {
    pub fn iniciar(usb: &Usb, diario: &mut Diario) -> Result<Smsc95, Fallo> {
        let (_, puntos) = usb.puntos_de(|_| true)?;
        let id = leer(usb, ID_REV)?;
        let alta = usb.aparato.velocidad() != controlador::buses::usb::Velocidad::Completa;
        let previa = smsc::mac_de_registros(usb, ADDRL, ADDRH)?;
        let guardada = smsc::mac_de_eeprom(usb, E2P_CMD, E2P_DATO)?;
        let mut chip = Smsc95 {
            puntos,
            mac: mac_o_azar(guardada.or(previa), diario),
            id,
            alta,
            filtro: 0,
            hash: [0; 2],
            duplex_completo: true,
            magico: false,
        };
        chip.encender(usb)?;
        diario.anotar(format!("chip {:#06x}, revisión {:#06x}", id >> 16, id & 0xffff));
        Ok(chip)
    }

    fn phy<'a>(&self, usb: &'a Usb) -> smsc::Phy<'a> {
        smsc::Phy { usb, acceso: MII_ADDR, dato: MII_DATA, dir: PHY_INTERNO }
    }

    fn rafaga(&self) -> usize {
        if self.alta { 16 * 1024 + 5 * 512 } else { 6 * 1024 + 33 * 64 }
    }

    fn encender(&mut self, usb: &Usb) -> Result<(), Fallo> {
        escribir(usb, HW_CFG, HW_LRST)?;
        smsc::esperar(usb, HW_CFG, HW_LRST, 0, "reiniciar")?;
        self.poner_mac(usb)?;
        cambiar(usb, HW_CFG, 0, HW_BIR)?;
        escribir(usb, BURST_CAP, (self.rafaga() / if self.alta { 512 } else { 64 }) as u32)?;
        escribir(usb, BULK_IN_DLY, 0x2000)?;
        cambiar(usb, HW_CFG, HW_RXDOFF, HW_MEF | HW_BCE)?;
        escribir(usb, INT_STS, u32::MAX)?;
        // Luces de velocidad, enlace y dúplex.
        escribir(usb, LED_GPIO, 0x0111_0000)?;
        // Control de flujo por pausas.
        escribir(usb, FLOW, 0xffff_0002)?;
        escribir(usb, AFC_CFG, 0x00f8_30a1)?;
        escribir(usb, VLAN1, 0x8100)?;
        // Solo la suma de envío.
        cambiar(usb, COE_CR, 0x0001_0003, 0x0001_0000)?;
        use mii::Mii;
        self.phy(usb).mii_escribir(mii::BMCR, 0x8000)?;
        espera::pausa_ms(50);
        mii::negociar(&mut self.phy(usb), Negociar::Todo, false)?;
        cambiar(usb, INT_EP_CTL, 0, 0x8000)?;
        self.poner_filtro(usb)?;
        cambiar(usb, MAC_CR, 0, MAC_TXEN)?;
        escribir(usb, TX_CFG, 0x04)?;
        cambiar(usb, MAC_CR, 0, MAC_RXEN)
    }

    fn poner_mac(&self, usb: &Usb) -> Result<(), Fallo> {
        let (baja, alta) = smsc::palabras(&self.mac);
        escribir(usb, ADDRL, baja)?;
        escribir(usb, ADDRH, alta)
    }

    fn poner_filtro(&self, usb: &Usb) -> Result<(), Fallo> {
        escribir(usb, HASHL, self.hash[0])?;
        escribir(usb, HASHH, self.hash[1])?;
        let duplex = if self.duplex_completo { MAC_FDPX } else { MAC_RCVOWN };
        cambiar(usb, MAC_CR, MAC_MCPAS | MAC_PRMS | MAC_HPFILT | MAC_FDPX | MAC_RCVOWN, self.filtro | duplex)
    }
}

/// La suma en programa, para las tramas que el chip no sabe sumar.
fn sumar(trama: &mut [u8], desde: usize, lugar: usize) -> Option<()> {
    let mut s: u32 = 0;
    for par in trama.get(desde..)?.chunks(2) {
        s += u32::from(u16::from_be_bytes([par[0], par.get(1).copied().unwrap_or(0)]));
    }
    while s >> 16 != 0 {
        s = (s & 0xffff) + (s >> 16);
    }
    let v = match !(s as u16) {
        0 => 0xffff,
        v => v,
    };
    trama.get_mut(lugar..lugar + 2)?.copy_from_slice(&v.to_be_bytes());
    Some(())
}

impl Chip for Smsc95 {
    fn nombre(&self) -> String {
        format!("SMSC LAN95xx ({:04x})", self.id >> 16)
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn puntos(&self) -> Puntos {
        self.puntos
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            suma_envio: true,
            filtro: true,
            promiscuo: true,
            velocidades: velocidades::M10 | velocidades::M100,
            despierta_magico: true,
            ..Capacidades::default()
        }
    }

    fn medidas(&self) -> Medidas {
        Medidas { rx: self.rafaga(), rx_en_vuelo: 8, tx: 0 }
    }

    /// Dos órdenes de 4 bytes; con suma en el chip, otros 4 delante de la trama.
    fn armar(&mut self, bufer: &mut Vec<u8>, envio: &Envio<'_>) -> Result<bool, ErrorTx> {
        if !bufer.is_empty() {
            return Ok(false);
        }
        let largo = envio.datos.len();
        // El chip solo suma IPv4 y falla con tramas muy cortas o con el campo
        // pegado al final.
        let en_chip = envio.suma.filter(|s| {
            let (desde, lugar) = (usize::from(s.desde), usize::from(s.lugar));
            !s.ipv6 && largo > 45 && lugar >= desde && lugar - desde < largo.saturating_sub(desde + 5)
        });
        let total = (largo + if en_chip.is_some() { 4 } else { 0 }) as u32;
        let b = total | if en_chip.is_some() { TX_B_SUMA } else { 0 };
        bufer.extend_from_slice(&(total | TX_PRIMERO | TX_ULTIMO).to_le_bytes());
        bufer.extend_from_slice(&b.to_le_bytes());
        if let Some(s) = en_chip {
            bufer.extend_from_slice(&(u32::from(s.lugar) << 16 | u32::from(s.desde)).to_le_bytes());
        }
        let inicio = bufer.len();
        bufer.extend_from_slice(envio.datos);
        if let (Some(s), None) = (envio.suma, en_chip) {
            let hecho = bufer.get_mut(inicio..).and_then(|t| sumar(t, usize::from(s.desde), usize::from(s.lugar)));
            if hecho.is_none() {
                bufer.clear();
                return Err(ErrorTx::Medida);
            }
        }
        Ok(true)
    }

    /// Por trama: estado de 4 bytes, trama con CRC y relleno a 4.
    fn desarmar(&mut self, mut b: &[u8], recibo: &mut Recibo) {
        while let Some(estado) = le32(b, 0) {
            let largo = (estado >> 16 & 0x3fff) as usize;
            let Some(t) = b.get(4..4 + largo).filter(|_| largo >= 4) else {
                recibo.errores += 1;
                return;
            };
            if estado & RX_ERROR != 0 {
                recibo.errores += 1;
            } else {
                recibo.simple(t.get(..largo - 4).unwrap_or(&[]));
            }
            b = b.get((4 + largo).next_multiple_of(4)..).unwrap_or(&[]);
        }
    }

    fn leer_enlace(&mut self, usb: &Usb) -> Result<EstadoEnlace, Fallo> {
        // Limpia lo que dejó la interrupción.
        escribir(usb, INT_STS, u32::MAX)?;
        let e = mii::enlace(&mut self.phy(usb), false)?;
        if e.arriba && (e.duplex == 2) != self.duplex_completo {
            self.duplex_completo = e.duplex == 2;
            self.poner_filtro(usb)?;
        }
        Ok(e)
    }

    fn fijar_mac(&mut self, usb: &Usb, mac: [u8; 6]) -> Result<(), Fallo> {
        self.mac = mac;
        self.poner_mac(usb)
    }

    fn filtrar(&mut self, usb: &Usb, f: &Filtro) -> Result<(), Fallo> {
        let mut v = 0;
        self.hash = [0; 2];
        if f.promiscuo || !f.direcciones.is_empty() {
            v |= MAC_PRMS;
        }
        if f.todos_los_grupos {
            v |= MAC_MCPAS;
        } else if !f.grupos.is_empty() {
            let t = crate::tabla(&f.grupos);
            self.hash = [le32(&t, 0).unwrap_or(0), le32(&t, 4).unwrap_or(0)];
            v |= MAC_HPFILT;
        }
        self.filtro = v;
        self.poner_filtro(usb)
    }

    fn negociar(&mut self, usb: &Usb, como: Negociar) -> Result<(), Fallo> {
        mii::negociar(&mut self.phy(usb), como, false)
    }

    fn despertar_con(&mut self, _usb: &Usb, que: Despertar) -> Result<(), Fallo> {
        if que.enlace {
            return Err(Fallo::no_soportado("despertar por enlace en LAN95xx"));
        }
        self.magico = que.magico;
        Ok(())
    }

    fn dormir(&mut self, usb: &Usb) -> Result<bool, Fallo> {
        if !self.magico {
            self.detener(usb);
            return Ok(false);
        }
        cambiar(usb, WUCSR, 0, WU_MPR | WU_MPEN)?;
        cambiar(usb, MAC_CR, 0, MAC_RXEN)?;
        cambiar(usb, PM_CTRL, PM_SUS_MODE | PM_WUPS | PM_PHY_RST, PM_WOL_EN)?;
        // Escribir el bit limpia el estado anterior.
        cambiar(usb, PM_CTRL, PM_WUPS, PM_WUPS_WOL)?;
        Ok(true)
    }

    fn despertar(&mut self, usb: &mut Usb) -> Result<(), Fallo> {
        cambiar(usb, WUCSR, WU_MPEN, WU_MPR)?;
        cambiar(usb, PM_CTRL, PM_WOL_EN, PM_WUPS)?;
        self.duplex_completo = true;
        self.encender(usb)
    }

    fn detener(&mut self, usb: &Usb) {
        let _ = cambiar(usb, MAC_CR, MAC_RXEN | MAC_TXEN, 0);
    }
}
