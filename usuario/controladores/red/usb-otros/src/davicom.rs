//! Davicom DM9601, DM9620 y compatibles: registros de un byte por pedidos de
//! fabricante y el PHY a través del registro compartido.

use red_usb::preludio::*;

const LEER_REGS: u8 = 0x00;
const ESCRIBIR_REGS: u8 = 0x01;
const ESCRIBIR_REG: u8 = 0x03;

const CONTROL: u16 = 0x00;
const RX_CTL: u16 = 0x05;
const COMPARTIDO_CTL: u16 = 0x0b;
const COMPARTIDO_DIR: u16 = 0x0c;
const COMPARTIDO_DATO: u16 = 0x0d;
const MAC: u16 = 0x10;
const TABLA: u16 = 0x16;
const GPR_CTL: u16 = 0x1e;
const GPR_DATO: u16 = 0x1f;
const ID_CHIP: u16 = 0x2c;
const MODO: u16 = 0x91;

const DM9620: u8 = 0x01;
/// Recepción en marcha, sin tramas largas ni con CRC malo.
const RX_BASE: u8 = 0x31;
const RX_PROMISCUO: u8 = 0x02;
const RX_TODOS_GRUPOS: u8 = 0x08;

pub struct Davicom {
    puntos: Puntos,
    mac: [u8; 6],
    rx_ctl: u8,
    dm9620: bool,
}

fn leer(usb: &Usb, reg: u16, b: &mut [u8]) -> Result<(), Fallo> {
    usb.leer_fab(LEER_REGS, 0, reg, b)
}

fn leer_byte(usb: &Usb, reg: u16) -> Result<u8, Fallo> {
    let mut b = [0u8; 1];
    leer(usb, reg, &mut b)?;
    Ok(b[0])
}

fn poner(usb: &Usb, reg: u16, v: u8) -> Result<(), Fallo> {
    usb.escribir_fab(ESCRIBIR_REG, u16::from(v), reg, &[])
}

/// El PHY interno, por el registro compartido.
struct Phy<'a>(&'a Usb);

impl Phy<'_> {
    fn operar(&self, reg: u8, orden: u8) -> Result<(), Fallo> {
        poner(self.0, COMPARTIDO_DIR, reg | 0x40)?;
        poner(self.0, COMPARTIDO_CTL, orden)?;
        let mut error = None;
        let listo = espera::hasta(100_000, || match leer_byte(self.0, COMPARTIDO_CTL) {
            Ok(v) => v & 1 == 0,
            Err(f) => {
                error = Some(f);
                true
            }
        });
        if let Some(f) = error {
            return Err(f);
        }
        if !listo {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("el PHY no terminó con su registro {}", reg)));
        }
        poner(self.0, COMPARTIDO_CTL, 0)
    }
}

impl mii::Mii for Phy<'_> {
    fn mii_leer(&mut self, reg: u8) -> Result<u16, Fallo> {
        self.operar(reg, 0x0c)?;
        let mut b = [0u8; 2];
        leer(self.0, COMPARTIDO_DATO, &mut b)?;
        Ok(u16::from_le_bytes(b))
    }

    fn mii_escribir(&mut self, reg: u8, valor: u16) -> Result<(), Fallo> {
        self.0.escribir_fab(ESCRIBIR_REGS, 0, COMPARTIDO_DATO, &valor.to_le_bytes())?;
        self.operar(reg, 0x1a)
    }
}

impl Davicom {
    pub fn iniciar(usb: &Usb, diario: &mut Diario) -> Result<Davicom, Fallo> {
        let (_, puntos) = usb.puntos_de(|_| true)?;
        let mut chip = Davicom { puntos, mac: [0; 6], rx_ctl: RX_BASE, dm9620: false };
        chip.encender(usb)?;
        let mut mac = [0u8; 6];
        leer(usb, MAC, &mut mac)?;
        chip.mac = mac_o_azar(Some(mac), diario);
        chip.programar(usb)?;
        chip.negociar_como(usb, Negociar::Todo)?;
        Ok(chip)
    }

    fn encender(&mut self, usb: &Usb) -> Result<(), Fallo> {
        poner(usb, CONTROL, 1)?;
        espera::pausa_us(20);
        self.dm9620 = leer_byte(usb, ID_CHIP)? == DM9620;
        if self.dm9620 {
            // Sin las cabeceras ampliadas del DM9620.
            let v = leer_byte(usb, MODO)?;
            poner(usb, MODO, v & 0x7f)?;
        }
        // GPIO0 de salida en bajo: alimenta el PHY.
        poner(usb, GPR_CTL, 1)?;
        poner(usb, GPR_DATO, 0)?;
        espera::pausa_ms(20);
        use mii::Mii;
        Phy(usb).mii_escribir(mii::BMCR, 0x8000)?;
        espera::pausa_ms(20);
        Ok(())
    }

    fn programar(&self, usb: &Usb) -> Result<(), Fallo> {
        usb.escribir_fab(ESCRIBIR_REGS, 0, MAC, &self.mac)?;
        poner(usb, RX_CTL, self.rx_ctl)
    }

    fn negociar_como(&self, usb: &Usb, como: Negociar) -> Result<(), Fallo> {
        mii::negociar(&mut Phy(usb), como, false)
    }
}

impl Chip for Davicom {
    fn nombre(&self) -> String {
        String::from(if self.dm9620 { "Davicom DM9620" } else { "Davicom DM96xx" })
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn puntos(&self) -> Puntos {
        self.puntos
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades { filtro: true, promiscuo: true, velocidades: velocidades::M10 | velocidades::M100, ..Capacidades::default() }
    }

    fn medidas(&self) -> Medidas {
        Medidas { rx: 2048, rx_en_vuelo: 16, tx: 0 }
    }

    /// Dos bytes de largo; el total ha de ser par y no múltiplo del paquete.
    fn armar(&mut self, bufer: &mut Vec<u8>, envio: &Envio<'_>) -> Result<bool, ErrorTx> {
        if !bufer.is_empty() {
            return Ok(false);
        }
        let mut largo = envio.datos.len();
        while (largo + 2) % 2 != 0 || (largo + 2) % self.puntos.paquete == 0 {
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

    /// Estado, largo con el CRC, trama y CRC.
    fn desarmar(&mut self, b: &[u8], recibo: &mut Recibo) {
        let (Some(&estado), Some(largo)) = (b.first(), le16(b, 1)) else {
            recibo.errores += 1;
            return;
        };
        if estado & 0xbf != 0 {
            recibo.errores += 1;
            return;
        }
        match b.get(3..3 + usize::from(largo).saturating_sub(4)) {
            Some(t) => recibo.simple(t),
            None => recibo.errores += 1,
        }
    }

    fn leer_enlace(&mut self, usb: &Usb) -> Result<EstadoEnlace, Fallo> {
        mii::enlace(&mut Phy(usb), false)
    }

    fn fijar_mac(&mut self, usb: &Usb, mac: [u8; 6]) -> Result<(), Fallo> {
        self.mac = mac;
        self.programar(usb)
    }

    fn filtrar(&mut self, usb: &Usb, f: &Filtro) -> Result<(), Fallo> {
        let mut v = RX_BASE;
        if f.promiscuo || !f.direcciones.is_empty() {
            v |= RX_PROMISCUO;
        }
        if f.todos_los_grupos || f.grupos.len() > 64 {
            v |= RX_TODOS_GRUPOS;
        } else {
            let mut t = crate::tabla(&f.grupos);
            // La difusión.
            t[7] |= 0x80;
            usb.escribir_fab(ESCRIBIR_REGS, 0, TABLA, &t)?;
        }
        self.rx_ctl = v;
        poner(usb, RX_CTL, v)
    }

    fn negociar(&mut self, usb: &Usb, como: Negociar) -> Result<(), Fallo> {
        self.negociar_como(usb, como)
    }

    fn dormir(&mut self, usb: &Usb) -> Result<bool, Fallo> {
        self.detener(usb);
        Ok(false)
    }

    fn despertar(&mut self, usb: &mut Usb) -> Result<(), Fallo> {
        self.encender(usb)?;
        self.programar(usb)?;
        self.negociar_como(usb, Negociar::Todo)
    }

    fn detener(&mut self, usb: &Usb) {
        let _ = poner(usb, RX_CTL, 0);
    }
}
