//! CoreChip SR9800: USB 2.0 a 10/100, con pedidos como los del AX88772.

use red_usb::preludio::*;

const SW_MII: u8 = 0x06;
const LEER_MII: u8 = 0x07;
const ESCRIBIR_MII: u8 = 0x08;
const HW_MII: u8 = 0x0a;
const ESCRIBIR_RX_CTL: u8 = 0x10;
const ESCRIBIR_IPG: u8 = 0x12;
const LEER_MAC: u8 = 0x13;
const ESCRIBIR_MAC: u8 = 0x14;
const TABLA_MULTIDIFUSION: u8 = 0x16;
const LEER_PHY: u8 = 0x19;
const ESCRIBIR_MEDIO: u8 = 0x1b;
const ESCRIBIR_MONITOR: u8 = 0x1d;
const GPIO: u8 = 0x1f;
const REINICIO: u8 = 0x20;
const ELEGIR_PHY: u8 = 0x22;
const RAFAGA: u8 = 0x2a;
const LUCES: u8 = 0x70;

const R_CLEAR: u16 = 0x00;
const R_PRTE: u16 = 0x04;
const R_PRL: u16 = 0x08;
const R_IPRL: u16 = 0x20;
const R_IPPD: u16 = 0x40;

const RX_BASE: u16 = 0x80 | 0x08 | 0x100;
const RX_PROMISCUO: u16 = 0x01;
const RX_TODOS_GRUPOS: u16 = 0x02;
const RX_TABLA: u16 = 0x10;

const M_FD: u16 = 0x02;
const M_AC: u16 = 0x04;
const M_PAUSAS: u16 = 0x30;
const M_RE: u16 = 0x100;
const M_PS: u16 = 0x200;

const MON_ENLACE: u16 = 0x02;
const MON_MAGICO: u16 = 0x04;

pub struct Sr9800 {
    puntos: Puntos,
    phy: u8,
    interno: bool,
    mac: [u8; 6],
    rx_ctl: u16,
    monitor: u16,
}

fn orden(usb: &Usb, pedido: u8, valor: u16) -> Result<(), Fallo> {
    usb.escribir_fab(pedido, valor, 0, &[])
}

struct Phy<'a> {
    usb: &'a Usb,
    dir: u8,
}

impl mii::Mii for Phy<'_> {
    fn mii_leer(&mut self, reg: u8) -> Result<u16, Fallo> {
        orden(self.usb, SW_MII, 0)?;
        let mut b = [0u8; 2];
        let r = self.usb.leer_fab(LEER_MII, u16::from(self.dir), u16::from(reg), &mut b);
        orden(self.usb, HW_MII, 0)?;
        r.map(|()| u16::from_le_bytes(b))
    }

    fn mii_escribir(&mut self, reg: u8, valor: u16) -> Result<(), Fallo> {
        orden(self.usb, SW_MII, 0)?;
        let r = self.usb.escribir_fab(ESCRIBIR_MII, u16::from(self.dir), u16::from(reg), &valor.to_le_bytes());
        orden(self.usb, HW_MII, 0)?;
        r
    }
}

impl Sr9800 {
    pub fn iniciar(usb: &Usb, diario: &mut Diario) -> Result<Sr9800, Fallo> {
        let (_, puntos) = usb.puntos_de(|_| true)?;
        let mut b = [0u8; 2];
        usb.leer_fab(LEER_PHY, 0, 0, &mut b)?;
        let phy = b[1];
        let mut chip =
            Sr9800 { puntos, phy: phy & 0x1f, interno: phy & 0x1f == 0x10, mac: [0; 6], rx_ctl: RX_BASE, monitor: 0 };
        chip.encender(usb)?;
        let mut mac = [0u8; 6];
        usb.leer_fab(LEER_MAC, 0, 0, &mut mac)?;
        chip.mac = mac_o_azar(Some(mac), diario);
        chip.programar(usb)?;
        chip.negociar_como(usb, Negociar::Todo)?;
        Ok(chip)
    }

    fn encender(&self, usb: &Usb) -> Result<(), Fallo> {
        usb.escribir_fab(LUCES, 0x4080, 0x4001, &[])?;
        // GPIO: RSE, GPO_2 y GPO2EN.
        orden(usb, GPIO, 0x80 | 0x20 | 0x10)?;
        espera::pausa_ms(5);
        orden(usb, ELEGIR_PHY, u16::from(self.interno))?;
        orden(usb, REINICIO, R_IPPD | R_PRL)?;
        espera::pausa_ms(150);
        orden(usb, REINICIO, R_CLEAR)?;
        espera::pausa_ms(150);
        orden(usb, REINICIO, if self.interno { R_IPRL } else { R_PRTE })?;
        espera::pausa_ms(150);
        orden(usb, ESCRIBIR_RX_CTL, 0)?;
        orden(usb, REINICIO, R_PRL)?;
        espera::pausa_ms(150);
        orden(usb, REINICIO, R_IPRL | R_PRL)?;
        espera::pausa_ms(150);
        use mii::Mii;
        Phy { usb, dir: self.phy }.mii_escribir(mii::BMCR, 0x8000)?;
        espera::pausa_ms(20);
        Ok(())
    }

    fn programar(&self, usb: &Usb) -> Result<(), Fallo> {
        usb.escribir_fab(ESCRIBIR_IPG, 0x0c15, 0x12, &[])?;
        // Ráfagas de recepción de 2 KiB.
        usb.escribir_fab(RAFAGA, 0x8000, 0x8001, &[])?;
        usb.escribir_fab(ESCRIBIR_MAC, 0, 0, &self.mac)?;
        orden(usb, ESCRIBIR_MEDIO, M_FD | M_AC | M_PAUSAS | M_RE | M_PS)?;
        orden(usb, ESCRIBIR_RX_CTL, self.rx_ctl)
    }

    fn negociar_como(&self, usb: &Usb, como: Negociar) -> Result<(), Fallo> {
        mii::negociar(&mut Phy { usb, dir: self.phy }, como, false)
    }
}

impl Chip for Sr9800 {
    fn nombre(&self) -> String {
        String::from("CoreChip SR9800")
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn puntos(&self) -> Puntos {
        self.puntos
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            filtro: true,
            promiscuo: true,
            velocidades: velocidades::M10 | velocidades::M100,
            despierta_magico: true,
            despierta_enlace: true,
            ..Capacidades::default()
        }
    }

    fn medidas(&self) -> Medidas {
        Medidas { rx: 2048, rx_en_vuelo: 24, tx: 0 }
    }

    /// Largo y su complemento; relleno si la suma es múltiplo del paquete.
    fn armar(&mut self, bufer: &mut Vec<u8>, envio: &Envio<'_>) -> Result<bool, ErrorTx> {
        if !bufer.is_empty() {
            return Ok(false);
        }
        let largo = u32::from(envio.datos.len() as u16);
        bufer.extend_from_slice(&((largo ^ 0xffff) << 16 | largo).to_le_bytes());
        bufer.extend_from_slice(envio.datos);
        if bufer.len() % self.puntos.paquete == 0 {
            bufer.extend_from_slice(&0xffff_0000u32.to_le_bytes());
        }
        Ok(true)
    }

    fn cerrar(&mut self, _bufer: &mut Vec<u8>) -> bool {
        false
    }

    fn desarmar(&mut self, mut b: &[u8], recibo: &mut Recibo) {
        while let Some(c) = le32(b, 0) {
            let largo = (c & 0x7ff) as usize;
            if largo != (!c >> 16 & 0x7ff) as usize {
                recibo.errores += 1;
                return;
            }
            let Some(t) = b.get(4..4 + largo) else {
                recibo.errores += 1;
                return;
            };
            recibo.simple(t);
            b = b.get(4 + largo.next_multiple_of(2)..).unwrap_or(&[]);
        }
    }

    fn interrupcion(&mut self, _usb: &Usb, _datos: &[u8]) -> bool {
        true
    }

    fn leer_enlace(&mut self, usb: &Usb) -> Result<EstadoEnlace, Fallo> {
        let e = mii::enlace(&mut Phy { usb, dir: self.phy }, false)?;
        if e.arriba {
            let mut m = M_AC | M_RE;
            if e.duplex == 2 {
                m |= M_FD | M_PAUSAS;
            }
            if e.velocidad == 100 {
                m |= M_PS;
            }
            orden(usb, ESCRIBIR_MEDIO, m)?;
        }
        Ok(e)
    }

    fn fijar_mac(&mut self, usb: &Usb, mac: [u8; 6]) -> Result<(), Fallo> {
        self.mac = mac;
        usb.escribir_fab(ESCRIBIR_MAC, 0, 0, &self.mac)
    }

    fn filtrar(&mut self, usb: &Usb, f: &Filtro) -> Result<(), Fallo> {
        let mut v = RX_BASE;
        if f.promiscuo || !f.direcciones.is_empty() {
            v |= RX_PROMISCUO;
        }
        if f.todos_los_grupos || f.grupos.len() > 64 {
            v |= RX_TODOS_GRUPOS;
        } else if !f.grupos.is_empty() {
            usb.escribir_fab(TABLA_MULTIDIFUSION, 0, 0, &crate::tabla(&f.grupos))?;
            v |= RX_TABLA;
        }
        self.rx_ctl = v;
        orden(usb, ESCRIBIR_RX_CTL, v)
    }

    fn negociar(&mut self, usb: &Usb, como: Negociar) -> Result<(), Fallo> {
        self.negociar_como(usb, como)
    }

    fn despertar_con(&mut self, _usb: &Usb, que: Despertar) -> Result<(), Fallo> {
        self.monitor = if que.enlace { MON_ENLACE } else { 0 } | if que.magico { MON_MAGICO } else { 0 };
        Ok(())
    }

    fn dormir(&mut self, usb: &Usb) -> Result<bool, Fallo> {
        if self.monitor != 0 {
            orden(usb, ESCRIBIR_MONITOR, self.monitor)?;
            return Ok(true);
        }
        self.detener(usb);
        Ok(false)
    }

    fn despertar(&mut self, usb: &mut Usb) -> Result<(), Fallo> {
        orden(usb, ESCRIBIR_MONITOR, 0)?;
        self.encender(usb)?;
        self.programar(usb)?;
        self.negociar_como(usb, Negociar::Todo)
    }

    fn detener(&mut self, usb: &Usb) {
        let _ = orden(usb, ESCRIBIR_RX_CTL, 0);
    }
}
