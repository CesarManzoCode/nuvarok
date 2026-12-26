//! Los registros del RTL815x: dos bloques (`PLA`, el MAC; `USB`) que se leen y
//! escriben de a palabras de 32 bits con una máscara de bytes, el PHY por una
//! ventana («OCP») y la memoria interna del PHY («SRAM») por dentro de él.

use core::cell::Cell;

use red_usb::preludio::*;

pub const PLA: u16 = 0x0100;
pub const USB: u16 = 0x0000;

const PEDIDO: u8 = 0x05;
const BYTES_TODOS: u16 = 0x00ff;
pub const BYTES_SEIS: u16 = 0x003f;

const BASE_PHY: u16 = 0xe86c;
const CMD_DIRECCION: u16 = 0xd5d6;
const CMD_DATO: u16 = 0xd5d8;
const CMD: u16 = 0xd5dc;
const TGPHY_DIRECCION: u16 = 0xd630;
const TGPHY_DATO: u16 = 0xd632;
const TGPHY_CMD: u16 = 0xd634;
const SRAM_DIRECCION: u16 = 0xa436;
const SRAM_DATO: u16 = 0xa438;

/// Acceso a los registros. El primer pedido que falla queda anotado y los que
/// siguen no se intentan: una secuencia larga se comprueba una sola vez con
/// `estado`.
pub struct Ocp<'a> {
    pub usb: &'a Usb,
    /// RTL8157 y 8159: el PHY se alcanza por su propio puerto.
    tgphy: bool,
    fallo: Cell<bool>,
    primero: core::cell::RefCell<Option<Fallo>>,
}

impl<'a> Ocp<'a> {
    pub fn nuevo(usb: &'a Usb, tgphy: bool) -> Ocp<'a> {
        Ocp { usb, tgphy, fallo: Cell::new(false), primero: core::cell::RefCell::new(None) }
    }

    fn anotar(&self, f: Fallo) {
        if !self.fallo.replace(true) {
            *self.primero.borrow_mut() = Some(f);
        }
    }

    /// El primer fallo desde la última vez que se preguntó.
    pub fn estado(&self, paso: &str) -> Result<(), Fallo> {
        self.fallo.set(false);
        match self.primero.borrow_mut().take() {
            Some(f) => Err(Fallo::nuevo(f.causa, format!("{}: {}", paso, f.texto))),
            None => Ok(()),
        }
    }

    pub fn leer_bloque(&self, tipo: u16, reg: u16, destino: &mut [u8]) {
        if self.fallo.get() {
            return;
        }
        if let Err(f) = self.usb.leer_fab(PEDIDO, reg, tipo, destino) {
            self.anotar(f);
        }
    }

    /// `datos`, múltiplo de 4, en trozos de 512.
    pub fn escribir_bloque(&self, tipo: u16, reg: u16, mascara: u16, datos: &[u8]) {
        let mut lugar = reg;
        for trozo in datos.chunks(512) {
            if self.fallo.get() {
                return;
            }
            if let Err(f) = self.usb.escribir_fab(PEDIDO, lugar, tipo | mascara, trozo) {
                self.anotar(f);
            }
            lugar = lugar.wrapping_add(trozo.len() as u16);
        }
    }

    pub fn leer32(&self, tipo: u16, reg: u16) -> u32 {
        let mut b = [0u8; 4];
        self.leer_bloque(tipo, reg & !3, &mut b);
        u32::from_le_bytes(b)
    }

    pub fn leer16(&self, tipo: u16, reg: u16) -> u16 {
        (self.leer32(tipo, reg) >> (8 * u32::from(reg & 2))) as u16
    }

    pub fn leer8(&self, tipo: u16, reg: u16) -> u8 {
        (self.leer32(tipo, reg) >> (8 * u32::from(reg & 3))) as u8
    }

    pub fn poner32(&self, tipo: u16, reg: u16, v: u32) {
        self.escribir_bloque(tipo, reg, BYTES_TODOS, &v.to_le_bytes());
    }

    pub fn poner16(&self, tipo: u16, reg: u16, v: u16) {
        let d = u32::from(reg & 2);
        self.escribir_bloque(tipo, reg & !3, 0x0033 << d, &(u32::from(v) << (8 * d)).to_le_bytes());
    }

    pub fn poner8(&self, tipo: u16, reg: u16, v: u8) {
        let d = u32::from(reg & 3);
        self.escribir_bloque(tipo, reg & !3, 0x0011 << d, &(u32::from(v) << (8 * d)).to_le_bytes());
    }

    /// Quita los bits de `quita` y pone los de `pone`.
    pub fn bits8(&self, tipo: u16, reg: u16, quita: u8, pone: u8) {
        let v = self.leer8(tipo, reg);
        self.poner8(tipo, reg, v & !quita | pone);
    }

    pub fn bits16(&self, tipo: u16, reg: u16, quita: u16, pone: u16) {
        let v = self.leer16(tipo, reg);
        self.poner16(tipo, reg, v & !quita | pone);
    }

    pub fn bits32(&self, tipo: u16, reg: u16, quita: u32, pone: u32) {
        let v = self.leer32(tipo, reg);
        self.poner32(tipo, reg, v & !quita | pone);
    }

    /// Espera a que `listo` sea cierto; el fallo dice qué no ocurrió.
    pub fn esperar(&self, que: &str, plazo_us: u64, mut listo: impl FnMut(&Ocp<'a>) -> bool) -> Result<(), Fallo> {
        let bien = espera::hasta(plazo_us, || self.fallo.get() || listo(self));
        self.estado(que)?;
        if !bien {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("no ocurrió a tiempo: {}", que)));
        }
        Ok(())
    }

    fn puerto_listo(&self, reg: u16) {
        if !espera::hasta(20_000, || self.fallo.get() || self.leer16(USB, reg) & 0x0001 == 0) {
            self.anotar(Fallo::nuevo(Causa::PlazoVencido, format!("el puerto de comandos {:#06x} siguió ocupado", reg)));
        }
    }

    pub fn phy_leer(&self, reg: u16) -> u16 {
        if self.tgphy {
            self.puerto_listo(TGPHY_CMD);
            self.poner16(USB, TGPHY_DIRECCION, reg);
            self.poner16(USB, TGPHY_CMD, 0x0001);
            self.puerto_listo(TGPHY_CMD);
            self.leer16(USB, TGPHY_DATO)
        } else {
            self.poner16(PLA, BASE_PHY, reg & 0xf000);
            self.leer16(PLA, (reg & 0x0fff) | 0xb000)
        }
    }

    pub fn phy_poner(&self, reg: u16, v: u16) {
        if self.tgphy {
            self.puerto_listo(TGPHY_CMD);
            self.poner16(USB, TGPHY_DATO, v);
            self.poner16(USB, TGPHY_DIRECCION, reg);
            self.poner16(USB, TGPHY_CMD, 0x0003);
            self.puerto_listo(TGPHY_CMD);
        } else {
            self.poner16(PLA, BASE_PHY, reg & 0xf000);
            self.poner16(PLA, (reg & 0x0fff) | 0xb000, v);
        }
    }

    pub fn phy_bits(&self, reg: u16, quita: u16, pone: u16) {
        let v = self.phy_leer(reg);
        self.phy_poner(reg, v & !quita | pone);
    }

    pub fn sram_leer(&self, dir: u16) -> u16 {
        self.phy_poner(SRAM_DIRECCION, dir);
        self.phy_leer(SRAM_DATO)
    }

    pub fn sram_poner(&self, dir: u16, v: u16) {
        self.phy_poner(SRAM_DIRECCION, dir);
        self.phy_poner(SRAM_DATO, v);
    }

    /// Un registro de 32 bits de los bloques internos del 8157/8159:
    /// `bloque` 0 es el de colas («BMU»), 4 el «IP».
    pub fn cmd_bits(&self, dir: u16, bloque: u16, quita: u32, pone: u32) {
        self.puerto_listo(CMD);
        self.poner16(USB, CMD_DIRECCION, dir);
        self.poner16(USB, CMD, bloque | 0x0001);
        self.puerto_listo(CMD);
        let v = self.leer32(USB, CMD_DATO);
        self.poner32(USB, CMD_DATO, v & !quita | pone);
        self.poner16(USB, CMD_DIRECCION, dir);
        self.poner16(USB, CMD, bloque | 0x0003);
    }
}
