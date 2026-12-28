//! SDIO: las colas son puertos con páginas libres que se miran antes de mandar, y
//! la recepción se pide por largo cuando el chip interrumpe.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::fallo::{Causa, Fallo};
use realtek_wifi::sdio::{self, Fifo, Sdio};
use realtek_wifi::{Camino, Cola, Via};

use crate::transporte::{AVISO_IRQ, Transporte};

/// Bytes que se reciben como mucho en una atención.
const TOPE_RX: usize = 64 * 1024;

pub struct ViaSdio {
    pub sdio: Sdio,
    es_3081: bool,
    pagina: u32,
    andando: bool,
    errores: u64,
}

impl ViaSdio {
    pub fn nuevo(sdio: Sdio, es_3081: bool, pagina: u32) -> ViaSdio {
        ViaSdio { sdio, es_3081, pagina, andando: false, errores: 0 }
    }

    /// Páginas libres para una cola, las suyas más las comunes.
    fn libres(&self, fifo: Fifo) -> Result<u32, Fallo> {
        if !self.es_3081 {
            let v = self.sdio.leer(sdio::FREE_TXPG, 4)?;
            let propias = match fifo {
                Fifo::Alta | Fifo::Extra => v & 0xff,
                Fifo::Normal => (v >> 8) & 0xff,
                Fifo::Baja => (v >> 16) & 0xff,
            };
            return Ok(propias + (v >> 24));
        }
        let a = self.sdio.leer(sdio::FREE_TXPG, 4)?;
        let b = self.sdio.leer(sdio::FREE_TXPG + 4, 4)?;
        let propias = match fifo {
            Fifo::Alta => a & 0xfff,
            Fifo::Normal => (a >> 16) & 0xfff,
            Fifo::Baja => b & 0xfff,
            Fifo::Extra => self.sdio.leer(sdio::FREE_TXPG + 8, 4)? & 0xfff,
        };
        Ok(propias + ((b >> 16) & 0xfff))
    }

    fn atender_irq(&mut self, recibido: &mut Vec<Vec<u8>>) -> Result<(), Fallo> {
        let estado = self.sdio.leer(sdio::HISR, 4)?;
        if estado & sdio::INT_RX != 0 {
            let mut total = 0;
            while total < TOPE_RX {
                let largo = self.sdio.leer(sdio::RX0_REQ_LEN, if self.es_3081 { 4 } else { 2 })? as usize;
                if largo == 0 || largo > TOPE_RX {
                    break;
                }
                recibido.push(self.sdio.recibir(largo)?);
                total += largo;
                if !self.es_3081 && self.sdio.leer(sdio::HISR, 4)? & sdio::INT_RX == 0 {
                    break;
                }
            }
        }
        // Se limpia lo demás que haya marcado (escribir un 1 lo borra).
        self.sdio.escribir(sdio::HISR, 4, estado & !sdio::INT_RX)
    }
}

impl Camino for ViaSdio {
    fn via(&self) -> Via {
        Via::Sdio
    }

    fn leer(&mut self, dir: u32, ancho: usize) -> Result<u32, Fallo> {
        self.sdio.leer(dir, ancho)
    }

    fn escribir(&mut self, dir: u32, ancho: usize, valor: u32) -> Result<(), Fallo> {
        self.sdio.escribir(dir, ancho, valor)
    }
}

impl Transporte for ViaSdio {
    fn preparar(&mut self) -> Result<(), Fallo> {
        self.sdio.escribir(sdio::HIMR, 4, 0)
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.andando = true;
        self.sdio.escribir(sdio::HIMR, 4, sdio::INT_RX | sdio::INT_CPWM1)
    }

    fn parar(&mut self) {
        self.andando = false;
        let _ = self.sdio.escribir(sdio::HIMR, 4, 0);
    }

    fn enviar(&mut self, cola: Cola, paquete: Vec<u8>, _descriptor: usize) -> Result<(), Fallo> {
        let fifo = match cola {
            Cola::Baliza | Cola::Orden | Cola::Alta => Fifo::Alta,
            Cola::Video | Cola::Voz => Fifo::Normal,
            Cola::Normal | Cola::Fondo => Fifo::Baja,
            Cola::Gestion => Fifo::Extra,
        };
        let paginas = u32::try_from(paquete.len()).unwrap_or(u32::MAX).div_ceil(self.pagina.max(1));
        if paginas > self.libres(fifo)? {
            return Err(Fallo::nuevo(Causa::Lleno, "no hay páginas libres en la cola SDIO"));
        }
        self.sdio.enviar(fifo, paquete)
    }

    fn atender(&mut self, numero: u32, _datos: [u64; 4], recibido: &mut Vec<Vec<u8>>) -> bool {
        if numero != AVISO_IRQ || !self.andando {
            return false;
        }
        if self.atender_irq(recibido).is_err() {
            self.errores = self.errores.saturating_add(1);
        }
        let _ = self.sdio.aparato.confirmar_interrupcion();
        // En SDIO el envío es síncrono: tras cada atención puede haber páginas.
        true
    }

    fn ausente(&mut self) -> bool {
        self.sdio.aparato.ausente()
    }

    fn describir(&self) -> String {
        format!("SDIO función {}: {} errores al atender", self.sdio.aparato.funcion(), self.errores)
    }
}

impl Drop for ViaSdio {
    fn drop(&mut self) {
        let _ = self.sdio.escribir(sdio::HIMR, 4, 0);
    }
}
