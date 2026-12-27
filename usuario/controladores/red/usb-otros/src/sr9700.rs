//! CoreChip SR9700: 10 Mbit/s semidúplex, registros como los de Davicom y
//! varias tramas por transferencia.

use red_usb::preludio::*;

const LEER_REGS: u8 = 0x00;
const ESCRIBIR_REGS: u8 = 0x01;
const ESCRIBIR_REG: u8 = 0x03;

const NCR: u16 = 0x00;
const NSR: u16 = 0x01;
const RCR: u16 = 0x05;
const WCR: u16 = 0x0f;
const PAR: u16 = 0x10;
const PRR: u16 = 0x1f;

const NCR_REINICIO: u8 = 0x01;
const NCR_DESPERTAR: u8 = 0x40;
const NSR_ENLACE: u8 = 0x40;
const RCR_BASE: u8 = 0x01 | 0x10 | 0x20;
const RCR_PROMISCUO: u8 = 0x02;
const RCR_TODOS_GRUPOS: u8 = 0x08;
const WCR_MAGICO: u8 = 0x08;
const WCR_ENLACE: u8 = 0x20;
/// Marca que precede a cada trama recibida.
const MARCA_RX: u8 = 0x40;

pub struct Sr9700 {
    puntos: Puntos,
    mac: [u8; 6],
    rcr: u8,
    wcr: u8,
}

fn leer(usb: &Usb, reg: u16, b: &mut [u8]) -> Result<(), Fallo> {
    usb.leer_fab(LEER_REGS, 0, reg, b)
}

fn poner(usb: &Usb, reg: u16, v: u8) -> Result<(), Fallo> {
    usb.escribir_fab(ESCRIBIR_REG, u16::from(v), reg, &[])
}

impl Sr9700 {
    pub fn iniciar(usb: &Usb, diario: &mut Diario) -> Result<Sr9700, Fallo> {
        let (_, puntos) = usb.puntos_de(|_| true)?;
        let mut chip = Sr9700 { puntos, mac: [0; 6], rcr: RCR_BASE, wcr: 0 };
        poner(usb, NCR, NCR_REINICIO)?;
        espera::pausa_us(20);
        let mut mac = [0u8; 6];
        leer(usb, PAR, &mut mac)?;
        chip.mac = mac_o_azar(Some(mac), diario);
        chip.programar(usb)?;
        Ok(chip)
    }

    fn programar(&self, usb: &Usb) -> Result<(), Fallo> {
        usb.escribir_fab(ESCRIBIR_REGS, 0, PAR, &self.mac)?;
        poner(usb, PRR, 1)?;
        espera::pausa_ms(20);
        poner(usb, PRR, 0)?;
        espera::pausa_ms(2);
        poner(usb, RCR, self.rcr)
    }
}

impl Chip for Sr9700 {
    fn nombre(&self) -> String {
        String::from("CoreChip SR9700")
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
            velocidades: velocidades::M10,
            despierta_magico: true,
            despierta_enlace: true,
            ..Capacidades::default()
        }
    }

    fn medidas(&self) -> Medidas {
        Medidas { rx: 3072, rx_en_vuelo: 8, tx: 0 }
    }

    fn armar(&mut self, bufer: &mut Vec<u8>, envio: &Envio<'_>) -> Result<bool, ErrorTx> {
        if !bufer.is_empty() {
            return Ok(false);
        }
        let mut largo = envio.datos.len();
        // Un múltiplo del paquete se evita con un byte más.
        if (largo + 2) % self.puntos.paquete == 0 {
            largo += 1;
        }
        bufer.extend_from_slice(&(largo as u16).to_le_bytes());
        bufer.extend_from_slice(envio.datos);
        bufer.resize(largo + 2, 0);
        Ok(true)
    }

    fn cerrar(&mut self, _bufer: &mut Vec<u8>) -> bool {
        false
    }

    /// Por trama: marca, largo con el CRC, trama y CRC.
    fn desarmar(&mut self, mut b: &[u8], recibo: &mut Recibo) {
        while b.first() == Some(&MARCA_RX) {
            let Some(largo) = le16(b, 1).map(usize::from) else { break };
            let Some(t) = b.get(3..3 + largo.saturating_sub(4)).filter(|_| largo >= 4) else {
                recibo.errores += 1;
                return;
            };
            recibo.simple(t);
            b = b.get(3 + largo..).unwrap_or(&[]);
        }
    }

    fn interrupcion(&mut self, _usb: &Usb, _datos: &[u8]) -> bool {
        true
    }

    fn leer_enlace(&mut self, usb: &Usb) -> Result<EstadoEnlace, Fallo> {
        let mut b = [0u8; 1];
        leer(usb, NSR, &mut b)?;
        let arriba = b[0] & NSR_ENLACE != 0;
        Ok(EstadoEnlace { arriba, velocidad: if arriba { 10 } else { 0 }, duplex: u8::from(arriba) })
    }

    fn fijar_mac(&mut self, usb: &Usb, mac: [u8; 6]) -> Result<(), Fallo> {
        self.mac = mac;
        usb.escribir_fab(ESCRIBIR_REGS, 0, PAR, &self.mac)
    }

    fn filtrar(&mut self, usb: &Usb, f: &Filtro) -> Result<(), Fallo> {
        let mut v = RCR_BASE;
        if f.promiscuo || !f.direcciones.is_empty() {
            v |= RCR_PROMISCUO;
        }
        // Sin tabla por grupo: con alguno, todos.
        if f.todos_los_grupos || !f.grupos.is_empty() {
            v |= RCR_TODOS_GRUPOS;
        }
        self.rcr = v;
        poner(usb, RCR, v)
    }

    fn despertar_con(&mut self, _usb: &Usb, que: Despertar) -> Result<(), Fallo> {
        self.wcr = if que.magico { WCR_MAGICO } else { 0 } | if que.enlace { WCR_ENLACE } else { 0 };
        Ok(())
    }

    fn dormir(&mut self, usb: &Usb) -> Result<bool, Fallo> {
        if self.wcr != 0 {
            poner(usb, WCR, self.wcr)?;
            poner(usb, NCR, NCR_DESPERTAR)?;
            return Ok(true);
        }
        self.detener(usb);
        Ok(false)
    }

    fn despertar(&mut self, usb: &mut Usb) -> Result<(), Fallo> {
        poner(usb, NCR, NCR_REINICIO)?;
        espera::pausa_us(20);
        self.programar(usb)
    }

    fn detener(&mut self, usb: &Usb) {
        let _ = poner(usb, RCR, 0);
    }
}
