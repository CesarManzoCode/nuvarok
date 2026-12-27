//! El envío y la recepción por registros (PIO), para cuando el DMA falla en el
//! equipo: las tramas pasan palabra por palabra por las colas del núcleo.
//! Hasta la revisión 7 de a 16 bits; desde la 8, de a 32.

use alloc::vec;
use alloc::vec::Vec;

use controlador::espera;

use crate::d11::{D11, MACCTL, MAC_BIG_ENDIAN, shm};
use crate::dma;

pub const COLAS: usize = 5;
/// Tramas sin terminar por cola.
const TRAMAS: usize = 32;

const TX_CONTROL: usize = 0x00;
const TX_DATO_16: usize = 0x02;
const TX_TAMANO: usize = 0x04;
const TX_DATO_32: usize = 0x04;
const RX_CONTROL: usize = 0x00;
const RX_DATO_16: usize = 0x02;
const RX_DATO_32: usize = 0x04;

const C16_BYTES: u16 = 0x0003;
const C16_BYTE_ALTO: u16 = 0x0002;
const C16_FIN: u16 = 0x0004;
const C16_TRAMA: u16 = 0x0008;
const C16_SUSPENDER: u16 = 0x0080;
const C32_BYTES: u32 = 0x0000_000F;
const C32_FIN: u32 = 0x0000_0010;
const C32_TRAMA: u32 = 0x0000_0080;
const C32_SUSPENDER: u32 = 0x0000_0100;
const RX_HAY_TRAMA: u32 = 0x0001;
const RX_HAY_DATOS: u32 = 0x0002;
/// Lo más largo que puede anunciar una trama recibida.
const RECIBIDA_MAXIMA: usize = 0x700;

struct Cola {
    base: usize,
    capacidad: usize,
    usada: usize,
    /// Cookie y bytes de cada trama en vuelo.
    en_vuelo: Vec<(u16, usize)>,
}

pub struct Pio {
    ancha: bool,
    colas: Vec<Cola>,
    base_rx: usize,
}

/// La base de las colas `n` según la revisión del núcleo: (envío, recepción).
fn bases(rev: u8, n: usize) -> (usize, usize) {
    if rev >= 11 {
        (0x200 + 0x40 * n + 0x18, 0x200 + 0x40 * n + 0x38)
    } else {
        (0x300 + 0x10 * n, 0x300 + 0x10 * n + 8)
    }
}

impl Pio {
    pub fn nuevas(d: &D11) -> Result<Pio, controlador::Fallo> {
        d.ms32(MACCTL, !MAC_BIG_ENDIAN, 0);
        d.escribir_compartida(shm::RELLENO_RX, 0);
        let ancha = d.rev() >= 8;
        let colas = (0..COLAS)
            .map(|n| {
                let base = bases(d.rev(), n).0;
                let capacidad = if ancha { 1920 } else { usize::from(d.r16(base + TX_TAMANO)).saturating_sub(80) };
                Cola { base, capacidad, usada: 0, en_vuelo: Vec::new() }
            })
            .collect();
        dma::recibir_por_pio(d, true)?;
        Ok(Pio { ancha, colas, base_rx: bases(d.rev(), 0).1 })
    }

    pub fn cabe(&self, cola: usize, largo: usize) -> bool {
        self.colas.get(cola).is_some_and(|c| c.en_vuelo.len() < TRAMAS && c.usada + largo.next_multiple_of(4) <= c.capacidad)
    }

    /// El largo de trama más grande que la cola admite alguna vez.
    pub fn maximo(&self, cola: usize) -> usize {
        self.colas.get(cola).map_or(0, |c| c.capacidad)
    }

    pub fn enviar(&mut self, d: &D11, cola: usize, cabecera: &[u8], trama: &[u8], cookie: u16) -> bool {
        let largo = cabecera.len() + trama.len();
        if !self.cabe(cola, largo) {
            return false;
        }
        let ancha = self.ancha;
        let Some(c) = self.colas.get_mut(cola) else { return false };
        let base = c.base;
        if ancha {
            let mut ctl = (d.r32(base + TX_CONTROL) | C32_TRAMA) & !C32_FIN;
            for parte in [cabecera, trama] {
                ctl |= C32_BYTES;
                d.w32(base + TX_CONTROL, ctl);
                let mut palabras = parte.chunks_exact(4);
                for p in palabras.by_ref() {
                    d.w32(base + TX_DATO_32, u32::from_le_bytes([p[0], p[1], p[2], p[3]]));
                }
                let resto = palabras.remainder();
                if !resto.is_empty() {
                    // Solo se habilitan los bytes que quedan.
                    ctl = (ctl & !C32_BYTES) | ((1u32 << resto.len()) - 1);
                    d.w32(base + TX_CONTROL, ctl);
                    let mut cola_final = [0u8; 4];
                    cola_final[..resto.len()].copy_from_slice(resto);
                    d.w32(base + TX_DATO_32, u32::from_le_bytes(cola_final));
                }
            }
            d.w32(base + TX_CONTROL, ctl | C32_FIN);
        } else {
            let mut ctl = (d.r16(base + TX_CONTROL) | C16_TRAMA) & !C16_FIN;
            for parte in [cabecera, trama] {
                ctl |= C16_BYTES;
                d.w16(base + TX_CONTROL, ctl);
                let mut palabras = parte.chunks_exact(2);
                for p in palabras.by_ref() {
                    d.w16(base + TX_DATO_16, u16::from_le_bytes([p[0], p[1]]));
                }
                if let &[ultimo] = palabras.remainder() {
                    ctl &= !C16_BYTE_ALTO;
                    d.w16(base + TX_CONTROL, ctl);
                    d.w16(base + TX_DATO_16, u16::from(ultimo));
                }
            }
            d.w16(base + TX_CONTROL, ctl | C16_FIN);
        }
        let ocupa = largo.next_multiple_of(4);
        c.usada += ocupa;
        c.en_vuelo.push((cookie, ocupa));
        true
    }

    pub fn terminada(&mut self, cola: usize, cookie: u16) -> bool {
        let Some(c) = self.colas.get_mut(cola) else { return false };
        let Some(i) = c.en_vuelo.iter().position(|x| x.0 == cookie) else { return false };
        let (_, ocupa) = c.en_vuelo.remove(i);
        c.usada = c.usada.saturating_sub(ocupa);
        true
    }

    pub fn en_vuelo(&self) -> usize {
        self.colas.iter().map(|c| c.en_vuelo.len()).sum()
    }

    /// Entrega la cabecera de recepción y la trama de cada una que haya.
    pub fn recibir(&mut self, d: &D11, largo_cabecera: usize, maximo: usize, mut f: impl FnMut(&[u8], &[u8])) -> bool {
        let base = self.base_rx;
        let ancha = self.ancha;
        let control = |d: &D11| if ancha { d.r32(base + RX_CONTROL) } else { u32::from(d.r16(base + RX_CONTROL)) };
        let avisar = |d: &D11, bit: u32| {
            if ancha {
                d.w32(base + RX_CONTROL, bit);
            } else {
                d.w16(base + RX_CONTROL, bit as u16);
            }
        };
        let leer = |d: &D11, destino: &mut [u8]| {
            if ancha {
                for t in destino.chunks_mut(4) {
                    let p = d.r32(base + RX_DATO_32).to_le_bytes();
                    let n = t.len();
                    t.copy_from_slice(&p[..n]);
                }
            } else {
                for t in destino.chunks_mut(2) {
                    let p = d.r16(base + RX_DATO_16).to_le_bytes();
                    let n = t.len();
                    t.copy_from_slice(&p[..n]);
                }
            }
        };
        let mut cabecera = vec![0u8; largo_cabecera];
        let mut datos = vec![0u8; RECIBIDA_MAXIMA];
        for _ in 0..maximo {
            if control(d) & RX_HAY_TRAMA == 0 {
                return true;
            }
            avisar(d, RX_HAY_TRAMA);
            if !espera::hasta(100, || control(d) & RX_HAY_DATOS != 0) {
                return true;
            }
            leer(d, &mut cabecera);
            let largo = cabecera.get(..2).map_or(0, |c| usize::from(u16::from_le_bytes([c[0], c[1]])));
            if largo == 0 || largo > RECIBIDA_MAXIMA {
                // Se descarta lo que quede de ella.
                avisar(d, RX_HAY_DATOS);
                continue;
            }
            leer(d, &mut datos[..largo]);
            f(&cabecera, &datos[..largo]);
        }
        false
    }

    pub fn suspender_envio(&self, d: &D11, si: bool) {
        for c in &self.colas {
            if self.ancha {
                d.ms32(c.base + TX_CONTROL, !C32_SUSPENDER, if si { C32_SUSPENDER } else { 0 });
            } else {
                d.ms16(c.base + TX_CONTROL, !C16_SUSPENDER, if si { C16_SUSPENDER } else { 0 });
            }
        }
    }

    pub fn detener(&mut self, d: &D11) -> Result<(), controlador::Fallo> {
        dma::recibir_por_pio(d, false)
    }
}
