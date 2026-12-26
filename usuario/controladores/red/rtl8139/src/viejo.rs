//! El modo original del 8139: un anillo de recepción de 32 KiB en el que el chip
//! escribe cabecera y trama seguidas, y cuatro búferes de envío por turnos.

use alloc::vec;
use alloc::vec::Vec;

use controlador::fallo::Fallo;
use controlador::familias::red::{Suma, Trama};
use controlador::pci::{Coherente, Dma, Registros, dma};

use crate::regs::*;

const ANILLO: usize = 32 * 1024;
/// El chip puede pasarse del final (`WRAP`): 16 bytes y una trama más.
const RELLENO: usize = 16 + 2048;
const ENVIOS: usize = 4;
const BUFER: usize = 2048;
/// La trama más larga que este modo envía y recibe.
pub const TRAMA_MAXIMA: usize = 1792;
/// Con cuántos bytes en la FIFO empieza a salir (256), en unidades de 32.
const UMBRAL_INICIAL: u32 = 8 << 16;
const UMBRAL_TOPE: u32 = 0x30 << 16;

const TX_PROPIO_DEL_PROCESADOR: u32 = 1 << 13;
const TX_FALTA_DATO: u32 = 1 << 14;
const TX_BIEN: u32 = 1 << 15;
const TX_ABORTADO: u32 = 1 << 30;

pub struct Viejo {
    rx: Coherente,
    tx: Coherente,
    leido: usize,
    puestos: usize,
    hechos: usize,
    largos: [u32; ENVIOS],
    umbral: u32,
}

/// Lo que dejó una vuelta por los envíos o la recepción.
#[derive(Default)]
pub struct Vuelta {
    pub tramas: u64,
    pub bytes: u64,
    pub errores: u64,
    /// Hay que reiniciar la recepción: perdió el hilo del anillo.
    pub perdida: bool,
}

impl Viejo {
    pub fn nuevo(dma: &Dma) -> Result<Viejo, Fallo> {
        Ok(Viejo {
            rx: dma.coherente(ANILLO + RELLENO)?,
            tx: dma.coherente(ENVIOS * BUFER)?,
            leido: 0,
            puestos: 0,
            hechos: 0,
            largos: [0; ENVIOS],
            umbral: UMBRAL_INICIAL,
        })
    }

    pub fn en_vuelo(&self) -> usize {
        self.puestos.wrapping_sub(self.hechos)
    }

    /// Programa direcciones y enciende envío y recepción (ya reiniciado).
    pub fn arrancar(&mut self, r: &Registros) {
        self.leido = 0;
        self.puestos = 0;
        self.hechos = 0;
        r.escribir32(RX_BUF, self.rx.bus() as u32);
        // Envío y recepción van encendidos antes de fijar los umbrales.
        r.escribir8(CHIP_CMD, CMD_RX | CMD_TX);
        r.escribir32(TX_CONFIG, 3 << 24 | 6 << 8 | 8 << 4);
        r.escribir32(RX_CONFIG, RX_BASE);
        for i in 0..ENVIOS {
            r.escribir32(TX_DIR + 4 * i, self.tx.bus_en(i * BUFER) as u32);
        }
        r.escribir32(RX_PERDIDAS, 0);
        r.escribir16(MULTI_INTR, r.leer16(MULTI_INTR) & 0xf000);
        r.escribir16(CAPR, 0xfff0);
    }

    pub fn enviar(&mut self, r: &Registros, datos: &[u8]) -> bool {
        if self.en_vuelo() >= ENVIOS || datos.len() > TRAMA_MAXIMA {
            return false;
        }
        let i = self.puestos % ENVIOS;
        self.tx.copiar_a(i * BUFER, datos);
        self.largos[i] = datos.len() as u32;
        dma::publicar();
        // Escribir sin el bit de dueño lo entrega al chip.
        r.escribir32(TX_ESTADO + 4 * i, self.umbral | datos.len() as u32);
        self.puestos = self.puestos.wrapping_add(1);
        true
    }

    pub fn recoger_envios(&mut self, r: &Registros) -> Vuelta {
        let mut v = Vuelta::default();
        while self.en_vuelo() != 0 {
            let i = self.hechos % ENVIOS;
            let e = r.leer32(TX_ESTADO + 4 * i);
            if e & (TX_BIEN | TX_FALTA_DATO | TX_ABORTADO) == 0 {
                break;
            }
            if e & TX_FALTA_DATO != 0 && self.umbral < UMBRAL_TOPE {
                self.umbral += 2 << 16;
            }
            if e & TX_ABORTADO != 0 {
                v.errores += 1;
                r.cambiar32(TX_CONFIG, 0, 1);
            } else if e & TX_BIEN != 0 {
                v.tramas += 1;
                v.bytes = v.bytes.wrapping_add(u64::from(self.largos[i]));
            } else if e & TX_PROPIO_DEL_PROCESADOR != 0 {
                v.errores += 1;
            }
            self.hechos = self.hechos.wrapping_add(1);
        }
        v
    }

    /// Hasta `tope` tramas. Cada una: 2 bytes de estado, 2 de largo (con CRC).
    pub fn recibir(&mut self, r: &Registros, tope: usize, tramas: &mut Vec<Trama>) -> Vuelta {
        let mut v = Vuelta::default();
        for _ in 0..tope {
            if r.leer8(CHIP_CMD) & CMD_VACIO != 0 {
                break;
            }
            dma::recoger();
            let cabecera = self.rx.leer32(self.leido);
            let largo = (cabecera >> 16) as usize;
            // El chip todavía la está copiando.
            if largo == 0xfff0 {
                break;
            }
            if cabecera & 1 == 0 || largo < 8 || largo > TRAMA_MAXIMA + 4 {
                v.errores += 1;
                v.perdida = true;
                break;
            }
            let mut datos = vec![0u8; largo - 4];
            self.rx.copiar_de(self.leido + 4, &mut datos);
            tramas.push(Trama { datos, suma: Suma::SinComprobar, vlan: None, cola: 0 });
            self.leido = ((self.leido + largo + 4 + 3) & !3) % ANILLO;
            r.escribir16(CAPR, (self.leido as u16).wrapping_sub(16));
        }
        v
    }

    /// Reinicia solo la recepción.
    pub fn reiniciar_rx(&mut self, r: &Registros) {
        let aceptado = r.leer32(RX_CONFIG);
        r.escribir8(CHIP_CMD, CMD_TX);
        self.leido = 0;
        r.escribir8(CHIP_CMD, CMD_RX | CMD_TX);
        r.escribir32(RX_CONFIG, aceptado);
        r.escribir32(RX_BUF, self.rx.bus() as u32);
        r.escribir16(CAPR, 0xfff0);
    }
}
