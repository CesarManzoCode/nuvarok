//! El modo C+ del 8139C+: anillos de descriptores de 16 bytes, con VLAN, sumas,
//! envío grande y tramas de hasta 4096 bytes.

use alloc::vec;
use alloc::vec::Vec;

use controlador::fallo::Fallo;
use controlador::familias::red::{Suma, Trama};
use controlador::pci::{Anillo, Coherente, Dma, Registros, dma};

use crate::regs::*;
use crate::viejo::Vuelta;

const ENVIOS: usize = 64;
const RECEPCIONES: usize = 64;
const BUFER_TX: usize = 2048;
/// Cabe el MTU mayor (4096) con cabecera, etiqueta y CRC.
const BUFER_RX: usize = 4224;

const PROPIO: u32 = 1 << 31;
const FIN_ANILLO: u32 = 1 << 30;
const PRIMERO: u32 = 1 << 29;
const ULTIMO: u32 = 1 << 28;

pub struct Plus {
    rx: Coherente,
    rx_bufs: Coherente,
    tx: Coherente,
    tx_bufs: Coherente,
    anillo: Anillo,
    fin: [Option<u32>; ENVIOS],
    actual: usize,
}

impl Plus {
    pub fn nuevo(dma: &Dma) -> Result<Plus, Fallo> {
        Ok(Plus {
            rx: dma.coherente(RECEPCIONES * 16)?,
            rx_bufs: dma.coherente(RECEPCIONES * BUFER_RX)?,
            tx: dma.coherente(ENVIOS * 16)?,
            tx_bufs: dma.coherente(ENVIOS * BUFER_TX)?,
            anillo: Anillo::nuevo(ENVIOS),
            fin: [None; ENVIOS],
            actual: 0,
        })
    }

    pub fn en_vuelo(&self) -> usize {
        self.anillo.en_uso()
    }

    fn armar(&self, i: usize) {
        self.rx.escribir(i * 16 + 8, self.rx_bufs.bus_en(i * BUFER_RX));
        self.rx.escribir(i * 16 + 4, 0u32);
        dma::publicar();
        let fin = if i == RECEPCIONES - 1 { FIN_ANILLO } else { 0 };
        self.rx.escribir(i * 16, PROPIO | fin | BUFER_RX as u32);
    }

    /// `quitar_vlan`: que el chip saque la etiqueta.
    pub fn arrancar(&mut self, r: &Registros, quitar_vlan: bool) {
        self.anillo.vaciar();
        self.fin = [None; ENVIOS];
        self.actual = 0;
        self.tx.poner_cero(0, ENVIOS * 16);
        self.tx.escribir((ENVIOS - 1) * 16, FIN_ANILLO);
        for i in 0..RECEPCIONES {
            self.armar(i);
        }
        // Sumas en la recepción, multiescritura y los dos caminos C+.
        let cpcmd = 0x20 | 0x08 | 0x02 | 0x01 | if quitar_vlan { 0x40 } else { 0 };
        r.escribir16(CP_CMD, cpcmd);
        r.escribir32(CP_TX_ALTA, 0);
        r.escribir32(CP_TX_ALTA + 4, 0);
        let rx = self.rx.bus();
        r.escribir32(CP_RX_DIR, rx as u32);
        r.escribir32(CP_RX_DIR + 4, (rx >> 32) as u32);
        let tx = self.tx.bus();
        r.escribir32(CP_TX_DIR, tx as u32);
        r.escribir32(CP_TX_DIR + 4, (tx >> 32) as u32);
        r.escribir8(CHIP_CMD, CMD_RX | CMD_TX);
        r.escribir8(CP_UMBRAL_TX, 0x06);
        r.escribir32(TX_CONFIG, 3 << 24 | 6 << 8);
        r.escribir32(RX_CONFIG, 5 << 13 | 4 << 8);
        r.escribir16(MULTI_INTR, 0);
    }

    /// `uno` y `dos`: los bits de sumas, envío grande y VLAN.
    pub fn enviar(&mut self, r: &Registros, datos: &[u8], uno: u32, dos: u32) -> bool {
        let partes = datos.len().div_ceil(BUFER_TX);
        if partes == 0 || partes > self.anillo.libres() {
            return false;
        }
        let mut primero = None;
        for (n, trozo) in datos.chunks(BUFER_TX).enumerate() {
            let Some(i) = self.anillo.tomar() else { return false };
            self.tx_bufs.copiar_a(i * BUFER_TX, trozo);
            let mut v = uno | trozo.len() as u32;
            if i == ENVIOS - 1 {
                v |= FIN_ANILLO;
            }
            if n == 0 {
                v |= PRIMERO;
            }
            if n + 1 == partes {
                v |= ULTIMO;
            }
            self.fin[i % ENVIOS] = (n + 1 == partes).then_some(datos.len() as u32);
            self.tx.escribir(i * 16 + 8, self.tx_bufs.bus_en(i * BUFER_TX));
            self.tx.escribir(i * 16 + 4, dos);
            if n == 0 {
                primero = Some((i, v));
            } else {
                self.tx.escribir(i * 16, v | PROPIO);
            }
        }
        if let Some((i, v)) = primero {
            dma::publicar();
            self.tx.escribir(i * 16, v | PROPIO);
        }
        r.escribir8(CP_TX_POLL, 0x40);
        true
    }

    pub fn recoger_envios(&mut self) -> Vuelta {
        let mut v = Vuelta::default();
        while let Some(i) = self.anillo.cola() {
            if self.tx.leer32(i * 16) & PROPIO != 0 {
                break;
            }
            self.anillo.soltar();
            if let Some(bytes) = self.fin[i % ENVIOS].take() {
                v.tramas += 1;
                v.bytes = v.bytes.wrapping_add(u64::from(bytes));
            }
        }
        v
    }

    pub fn recibir(&mut self, tope: usize, quitar_vlan: bool, tramas: &mut Vec<Trama>) -> Vuelta {
        let mut v = Vuelta::default();
        for _ in 0..tope.min(RECEPCIONES) {
            let i = self.actual;
            let uno = self.rx.leer32(i * 16);
            if uno & PROPIO != 0 {
                break;
            }
            dma::recoger();
            let dos = self.rx.leer32(i * 16 + 4);
            let largo = (uno & 0x1fff) as usize;
            // Error resumido o FIFO desbordada; o partida en varios búferes.
            if uno & (1 << 20 | 1 << 22) != 0 || uno & (PRIMERO | ULTIMO) != (PRIMERO | ULTIMO) || largo < 18 || largo > BUFER_RX {
                v.errores += 1;
            } else {
                let mut datos = vec![0u8; largo - 4];
                self.rx_bufs.copiar_de(i * BUFER_RX, &mut datos);
                let protocolo = (uno >> 16) & 3;
                let bien = uno & (1 << 15) == 0 && ((protocolo == 1 && uno & (1 << 13) == 0) || (protocolo == 2 && uno & (1 << 14) == 0));
                let vlan = (quitar_vlan && dos & (1 << 16) != 0).then(|| (dos as u16).swap_bytes());
                tramas.push(Trama { datos, suma: if bien { Suma::Bien } else { Suma::SinComprobar }, vlan, cola: 0 });
            }
            self.armar(i);
            self.actual = (i + 1) % RECEPCIONES;
        }
        v
    }

    pub fn pendiente(&self) -> bool {
        self.rx.leer32(self.actual * 16) & PROPIO == 0
    }
}
