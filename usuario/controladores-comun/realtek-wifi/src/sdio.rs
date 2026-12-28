//! El chip por SDIO (familia 802.11ac): los registros del MAC y los locales de
//! SDIO se llaman por dirección de bus en los bits 16:13, y las colas de envío y
//! de recepción son puertos en ese mismo espacio.

use alloc::boxed::Box;
use alloc::vec::Vec;

use controlador::Avisos;
use controlador::buses::sdio::AparatoSdio;
use controlador::fallo::{Causa, Fallo};

/// Registros locales de SDIO y registros del MAC, como se nombran en el chip.
pub const LOCAL: u32 = 0x1025_0000;
pub const MAC: u32 = 0x1026_0000;
pub const HIMR: u32 = LOCAL + 0x14;
pub const HISR: u32 = LOCAL + 0x18;
pub const RX0_REQ_LEN: u32 = LOCAL + 0x1c;
pub const FREE_TXPG: u32 = LOCAL + 0x20;
pub const TX_CTRL: u32 = LOCAL;
pub const HSUS_CTRL: u32 = LOCAL + 0x86;
pub const HRPWM1: u32 = LOCAL + 0x80;
/// Bits de `HIMR`/`HISR`.
pub const INT_RX: u32 = 1 << 0;
pub const INT_C2H: u32 = 1 << 17;
pub const INT_CPWM1: u32 = 1 << 18;

/// Las colas de salida del chip, con el número de puerto de cada una.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fifo {
    Alta = 4,
    Normal = 5,
    Baja = 6,
    Extra = 7,
}

const BLOQUE: u16 = 512;

pub struct Sdio {
    pub aparato: Box<dyn AparatoSdio>,
    secuencia_rx: u32,
}

impl Sdio {
    pub fn nuevo(aparato: Box<dyn AparatoSdio>, avisos: &Avisos, aviso: u32) -> Result<Sdio, Fallo> {
        aparato.habilitar(1000).map_err(|f| f.en("habilitar la función SDIO"))?;
        aparato.fijar_bloque(BLOQUE.min(aparato.bloque_maximo())).map_err(|f| f.en("tamaño de bloque SDIO"))?;
        aparato.vincular_interrupcion(avisos, aviso).map_err(|f| f.en("interrupción SDIO"))?;
        Ok(Sdio { aparato, secuencia_rx: 0 })
    }

    /// La dirección de bus de un registro: los locales llevan puerto 0 y los del
    /// MAC puerto 8.
    fn direccion(dir: u32) -> u32 {
        if dir & 0xffff_0000 == LOCAL { dir & 0x0fff } else { (dir & 0xffff) | (8 << 13) }
    }

    /// Byte a byte (CMD52), que vale encendido o apagado el chip.
    pub fn leer(&self, dir: u32, ancho: usize) -> Result<u32, Fallo> {
        let base = Sdio::direccion(dir);
        let mut v = 0u32;
        for i in 0..ancho.min(4) as u32 {
            v |= u32::from(self.aparato.leer8(base + i)?) << (8 * i);
        }
        Ok(v)
    }

    pub fn escribir(&self, dir: u32, ancho: usize, valor: u32) -> Result<(), Fallo> {
        let base = Sdio::direccion(dir);
        for (i, b) in valor.to_le_bytes().iter().take(ancho.min(4)).enumerate() {
            self.aparato.escribir8(base + i as u32, *b)?;
        }
        Ok(())
    }

    /// Manda un paquete (descriptor y datos) a una cola. El llamante ya vio que
    /// hay páginas libres.
    pub fn enviar(&self, fifo: Fifo, mut paquete: Vec<u8>) -> Result<(), Fallo> {
        let palabras = u32::try_from(paquete.len().div_ceil(4)).unwrap_or(u32::MAX);
        if palabras > 0x1fff {
            return Err(Fallo::nuevo(Causa::Argumento, "paquete demasiado largo para SDIO"));
        }
        let dir = ((fifo as u32) << 13) + palabras;
        let bloque = usize::from(BLOQUE);
        let relleno = if paquete.len() > bloque { paquete.len().next_multiple_of(bloque) } else { paquete.len().next_multiple_of(4) };
        paquete.resize(relleno, 0);
        self.aparato.escribir(dir, &paquete, false)
    }

    /// Lee lo que el chip tiene para entregar (`largo` de `RX0_REQ_LEN`).
    pub fn recibir(&mut self, largo: usize) -> Result<Vec<u8>, Fallo> {
        let bloque = usize::from(BLOQUE);
        let pedir = if largo > bloque { largo.next_multiple_of(bloque) } else { largo.next_multiple_of(4) };
        let mut datos = alloc::vec![0u8; pedir];
        let dir = 0x0e000 | (self.secuencia_rx & 3);
        self.secuencia_rx = self.secuencia_rx.wrapping_add(1);
        self.aparato.leer(dir, &mut datos, false)?;
        datos.truncate(largo);
        Ok(datos)
    }
}
