//! Lo que comparten los SMSC y Microchip LAN95xx, LAN75xx y LAN78xx: registros
//! de 32 bits por pedidos de fabricante, el PHY por MII y la EEPROM.

use red_usb::preludio::*;

const ESCRIBIR_REG: u8 = 0xa0;
const LEER_REG: u8 = 0xa1;

const MII_OCUPADO: u32 = 0x01;
const MII_ESCRIBIR: u32 = 0x02;

const E2P_OCUPADA: u32 = 0x8000_0000;
const E2P_SIN_RESPUESTA: u32 = 0x400;
/// Dónde está la MAC en la EEPROM.
const E2P_MAC: u32 = 1;

pub fn leer(usb: &Usb, reg: u16) -> Result<u32, Fallo> {
    let mut b = [0u8; 4];
    usb.leer_fab(LEER_REG, 0, reg, &mut b)?;
    Ok(u32::from_le_bytes(b))
}

pub fn escribir(usb: &Usb, reg: u16, v: u32) -> Result<(), Fallo> {
    usb.escribir_fab(ESCRIBIR_REG, 0, reg, &v.to_le_bytes())
}

/// Quita los bits de `quitar` y pone los de `poner`.
pub fn cambiar(usb: &Usb, reg: u16, quitar: u32, poner: u32) -> Result<(), Fallo> {
    let v = leer(usb, reg)?;
    escribir(usb, reg, v & !quitar | poner)
}

/// Espera a que `reg & mascara == valor`.
pub fn esperar(usb: &Usb, reg: u16, mascara: u32, valor: u32, que: &str) -> Result<(), Fallo> {
    for _ in 0..1000 {
        if leer(usb, reg)? & mascara == valor {
            return Ok(());
        }
        espera::pausa_ms(1);
    }
    Err(Fallo::nuevo(Causa::PlazoVencido, format!("el chip no terminó: {} (registro {:#05x})", que, reg)))
}

/// Los dos registros por los que se llega al PHY.
pub struct Phy<'a> {
    pub usb: &'a Usb,
    pub acceso: u16,
    pub dato: u16,
    pub dir: u8,
}

impl Phy<'_> {
    fn orden(&self, reg: u8) -> u32 {
        u32::from(self.dir & 0x1f) << 11 | u32::from(reg & 0x1f) << 6 | MII_OCUPADO
    }

    fn libre(&self) -> Result<(), Fallo> {
        esperar(self.usb, self.acceso, MII_OCUPADO, 0, "el bus del PHY")
    }
}

impl mii::Mii for Phy<'_> {
    fn mii_leer(&mut self, reg: u8) -> Result<u16, Fallo> {
        self.libre()?;
        escribir(self.usb, self.acceso, self.orden(reg))?;
        self.libre()?;
        Ok(leer(self.usb, self.dato)? as u16)
    }

    fn mii_escribir(&mut self, reg: u8, valor: u16) -> Result<(), Fallo> {
        self.libre()?;
        escribir(self.usb, self.dato, u32::from(valor))?;
        escribir(self.usb, self.acceso, self.orden(reg) | MII_ESCRIBIR)?;
        self.libre()
    }
}

/// La MAC guardada en la EEPROM, si hay una; `e2p` y `dato` son sus registros.
pub fn mac_de_eeprom(usb: &Usb, e2p: u16, dato: u16) -> Result<Option<[u8; 6]>, Fallo> {
    let mut mac = [0u8; 6];
    esperar(usb, e2p, E2P_OCUPADA, 0, "la EEPROM")?;
    for (i, byte) in mac.iter_mut().enumerate() {
        escribir(usb, e2p, E2P_OCUPADA | (E2P_MAC + i as u32))?;
        esperar(usb, e2p, E2P_OCUPADA, 0, "leer la EEPROM")?;
        // Sin EEPROM la orden vence.
        if leer(usb, e2p)? & E2P_SIN_RESPUESTA != 0 {
            return Ok(None);
        }
        *byte = leer(usb, dato)? as u8;
    }
    Ok(Some(mac).filter(mac_valida))
}

/// La MAC como la quieren los registros de dirección: (baja, alta).
pub fn palabras(mac: &[u8; 6]) -> (u32, u32) {
    let [a, b, c, d, e, f] = *mac;
    (u32::from_le_bytes([a, b, c, d]), u32::from(u16::from_le_bytes([e, f])))
}

/// La MAC que ya está en los registros de dirección.
pub fn mac_de_registros(usb: &Usb, baja: u16, alta: u16) -> Result<Option<[u8; 6]>, Fallo> {
    let (l, h) = (leer(usb, baja)?.to_le_bytes(), leer(usb, alta)?.to_le_bytes());
    Ok(Some([l[0], l[1], l[2], l[3], h[0], h[1]]).filter(|m| mac_valida(m) && *m != [0xff; 6]))
}

/// La tabla de multidifusión de 512 bits: los 9 bits altos del CRC.
pub fn tabla512(grupos: &[[u8; 6]]) -> [u32; 16] {
    let mut t = [0u32; 16];
    for g in grupos {
        let i = (crc32_be(g) >> 23) as usize & 0x1ff;
        if let Some(p) = t.get_mut(i / 32) {
            *p |= 1 << (i % 32);
        }
    }
    t
}

/// La memoria interna de filtros de LAN75xx y LAN78xx, a la que se llega por
/// un puerto de datos.
pub fn puerto_datos(usb: &Usb, desde: u32, palabras: &[u32]) -> Result<(), Fallo> {
    const DP_SEL: u16 = 0x24;
    const DP_CMD: u16 = 0x28;
    const DP_DIR: u16 = 0x2c;
    const DP_DATO: u16 = 0x30;
    const LISTO: u32 = 0x8000_0000;
    const MEMORIA_VLAN_DA: u32 = 0x1;

    esperar(usb, DP_SEL, LISTO, LISTO, "el puerto de datos")?;
    cambiar(usb, DP_SEL, 0x0f, MEMORIA_VLAN_DA)?;
    for (i, &p) in palabras.iter().enumerate() {
        escribir(usb, DP_DIR, desde + i as u32)?;
        escribir(usb, DP_DATO, p)?;
        escribir(usb, DP_CMD, 1)?;
        esperar(usb, DP_SEL, LISTO, LISTO, "escribir por el puerto de datos")?;
    }
    Ok(())
}
