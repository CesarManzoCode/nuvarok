//! La memoria de fábrica de estos chips es una 93C46 o 93C66 en serie, que se
//! lee moviendo sus patas a mano desde el registro EEPROM_CMD.

use controlador::espera::pausa_us;

use crate::bus::Tarjeta;
use crate::regs as r;

/// Orden de lectura: bit de inicio y código 10.
const LEER: u32 = 0x06;

pub struct Eeprom<'a> {
    t: &'a dyn Tarjeta,
    /// Bits de dirección: 6 (93C46) u 8 (93C66).
    ancho: u32,
}

impl<'a> Eeprom<'a> {
    pub fn nueva(t: &'a dyn Tarjeta) -> Eeprom<'a> {
        let ancho = if t.leer32(r::RX_CONF) & (1 << 6) != 0 { 8 } else { 6 };
        Eeprom { t, ancho }
    }

    fn poner(&self, patas: u8) {
        self.t.escribir8(r::EEPROM_CMD, r::EEPROM_PROGRAMAR | patas);
        if self.t.es_pci() {
            let _ = self.t.leer8(r::EEPROM_CMD);
        }
        pausa_us(10);
    }

    /// Un ciclo de reloj con las patas dadas.
    fn pulso(&self, patas: u8) {
        self.poner(patas | r::EEPROM_RELOJ);
        self.poner(patas);
    }

    pub fn leer(&self, palabra: u8) -> u16 {
        let cs = r::EEPROM_SELECCION;
        self.poner(cs);
        self.pulso(cs);
        let orden = (LEER << self.ancho) | u32::from(palabra);
        for i in (0..3 + self.ancho).rev() {
            let dato = if orden & (1 << i) != 0 { r::EEPROM_ESCRIBE } else { 0 };
            self.poner(cs | dato);
            self.pulso(cs | dato);
        }
        self.poner(cs);
        let mut v = 0u16;
        for i in (0..16).rev() {
            self.poner(cs | r::EEPROM_RELOJ);
            if self.t.leer8(r::EEPROM_CMD) & r::EEPROM_LEE != 0 {
                v |= 1 << i;
            }
            self.poner(cs);
        }
        self.poner(0);
        self.pulso(0);
        v
    }

    /// La dirección MAC, guardada en las palabras 7 a 9.
    pub fn direccion(&self) -> [u8; 6] {
        let mut mac = [0u8; 6];
        for (i, par) in mac.chunks_exact_mut(2).enumerate() {
            par.copy_from_slice(&self.leer(7 + i as u8).to_le_bytes());
        }
        mac
    }
}
