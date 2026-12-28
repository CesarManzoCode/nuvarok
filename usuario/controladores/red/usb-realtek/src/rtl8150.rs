//! RTL8150 (USB 1.1, 10/100): registros por pedidos de control, una trama por
//! transferencia y cuatro bytes de estado tras cada trama recibida.

use red_usb::preludio::*;

const PEDIDO: u8 = 0x05;
const IDR: u16 = 0x0120;
const CR: u16 = 0x012e;
const TCR: u16 = 0x012f;
const RCR: u16 = 0x0130;
const MSR: u16 = 0x0137;
/// BMCR, BMSR, ANAR y ANLP del PHY, de dos en dos bytes desde aquí.
const BMCR: u16 = 0x0140;

const CR_REINICIO: u8 = 0x10;
const CR_EN_MARCHA: u8 = 0x0c;
const RCR_BASE: u8 = 0x9c;
const RCR_TODOS_GRUPOS: u8 = 0x02;
const RCR_PROMISCUO: u8 = 0x01;
const MSR_DUPLEX: u8 = 0x10;
const MSR_100: u8 = 0x08;
const MSR_ENLACE: u8 = 0x04;

pub struct Rtl8150 {
    puntos: Puntos,
    mac: [u8; 6],
    rcr: u8,
}

fn escribir(usb: &Usb, reg: u16, datos: &[u8]) -> Result<(), Fallo> {
    usb.escribir_fab(PEDIDO, reg, 0, datos)
}

fn leer8(usb: &Usb, reg: u16) -> Result<u8, Fallo> {
    let mut b = [0u8; 1];
    usb.leer_fab(PEDIDO, reg, 0, &mut b)?;
    Ok(b[0])
}

struct Phy<'a>(&'a Usb);

impl Phy<'_> {
    /// Solo BMCR, BMSR, ANAR y ANLPAR (registros 0, 1, 4 y 5).
    fn lugar(reg: u8) -> Result<u16, Fallo> {
        match reg {
            0 | 1 => Ok(BMCR + 2 * u16::from(reg)),
            4 | 5 => Ok(BMCR + 2 * u16::from(reg - 2)),
            _ => Err(Fallo::no_soportado("ese registro del PHY del RTL8150")),
        }
    }
}

impl mii::Mii for Phy<'_> {
    fn mii_leer(&mut self, reg: u8) -> Result<u16, Fallo> {
        let mut b = [0u8; 2];
        self.0.leer_fab(PEDIDO, Self::lugar(reg)?, 0, &mut b)?;
        Ok(u16::from_le_bytes(b))
    }

    fn mii_escribir(&mut self, reg: u8, valor: u16) -> Result<(), Fallo> {
        escribir(self.0, Self::lugar(reg)?, &valor.to_le_bytes())
    }
}

impl Rtl8150 {
    pub fn iniciar(usb: &Usb, diario: &mut Diario) -> Result<Rtl8150, Fallo> {
        let (_, puntos) = usb.puntos_de(|_| true)?;
        let mut m = [0u8; 6];
        let leida = usb.leer_fab(PEDIDO, IDR, 0, &mut m).is_ok().then_some(m);
        let chip = Rtl8150 { puntos, mac: mac_o_azar(leida, diario), rcr: RCR_BASE | RCR_TODOS_GRUPOS };
        chip.programar(usb)?;
        mii::negociar(&mut Phy(usb), Negociar::Todo, false)?;
        Ok(chip)
    }

    fn programar(&self, usb: &Usb) -> Result<(), Fallo> {
        escribir(usb, CR, &[CR_REINICIO])?;
        let mut ultimo = Ok(0);
        if !espera::hasta(1_000_000, || {
            ultimo = leer8(usb, CR);
            matches!(ultimo, Ok(v) if v & CR_REINICIO == 0)
        }) {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("el RTL8150 no terminó de reiniciarse (CR: {:?})", ultimo)));
        }
        escribir(usb, IDR, &self.mac)?;
        escribir(usb, RCR, &[self.rcr])?;
        escribir(usb, TCR, &[0xd8])?;
        escribir(usb, CR, &[CR_EN_MARCHA])
    }
}

impl Chip for Rtl8150 {
    fn nombre(&self) -> String {
        String::from("Realtek RTL8150")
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
        Medidas { rx: 2048, rx_en_vuelo: 8, tx: 2048 }
    }

    fn armar(&mut self, bufer: &mut Vec<u8>, envio: &Envio<'_>) -> Result<bool, ErrorTx> {
        if !bufer.is_empty() {
            return Ok(false);
        }
        bufer.extend_from_slice(envio.datos);
        if bufer.len() < 60 {
            bufer.resize(60, 0);
        }
        Ok(true)
    }

    fn cerrar(&mut self, bufer: &mut Vec<u8>) -> bool {
        // El chip pide un byte más, no un paquete vacío, para cerrar.
        if bufer.len().is_multiple_of(self.puntos.paquete) {
            bufer.push(0);
        }
        false
    }

    fn desarmar(&mut self, datos: &[u8], recibo: &mut Recibo) {
        match datos.len().checked_sub(4) {
            Some(n) => recibo.simple(datos.get(..n).unwrap_or(&[])),
            None => recibo.errores += 1,
        }
    }

    fn leer_enlace(&mut self, usb: &Usb) -> Result<EstadoEnlace, Fallo> {
        let msr = leer8(usb, MSR)?;
        if msr & MSR_ENLACE == 0 {
            return Ok(EstadoEnlace::default());
        }
        Ok(EstadoEnlace {
            arriba: true,
            velocidad: if msr & MSR_100 != 0 { 100 } else { 10 },
            duplex: if msr & MSR_DUPLEX != 0 { 2 } else { 1 },
        })
    }

    fn fijar_mac(&mut self, usb: &Usb, mac: [u8; 6]) -> Result<(), Fallo> {
        escribir(usb, IDR, &mac)?;
        self.mac = mac;
        Ok(())
    }

    fn filtrar(&mut self, usb: &Usb, filtro: &Filtro) -> Result<(), Fallo> {
        let mut rcr = RCR_BASE;
        if filtro.todos_los_grupos || !filtro.grupos.is_empty() {
            rcr |= RCR_TODOS_GRUPOS;
        }
        if filtro.promiscuo || !filtro.direcciones.is_empty() {
            rcr |= RCR_PROMISCUO;
        }
        escribir(usb, RCR, &[rcr])?;
        self.rcr = rcr;
        Ok(())
    }

    fn negociar(&mut self, usb: &Usb, como: Negociar) -> Result<(), Fallo> {
        mii::negociar(&mut Phy(usb), como, false)
    }

    fn despertar(&mut self, usb: &mut Usb) -> Result<(), Fallo> {
        usb.exigir_configuracion(1)?;
        self.programar(usb)?;
        mii::negociar(&mut Phy(usb), Negociar::Todo, false)
    }

    fn detener(&mut self, usb: &Usb) {
        let _ = escribir(usb, CR, &[0]);
    }
}
