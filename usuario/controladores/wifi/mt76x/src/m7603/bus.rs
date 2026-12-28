//! El MT7603 por PCIe: ventana móvil, anillos WPDMA y órdenes del MCU.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::pci::{Dma, Registros, Vectores};
use controlador::{Avisos, Causa, Con, Fallo};
use mediatek_wifi::anillos::{Envios, Recepciones};
use mediatek_wifi::bytes::{Escritor, byte, le32};
use mediatek_wifi::pcie::Pcie;
use mediatek_wifi::registros::{Bus, esperar};

use super::regs as r;

pub const COLAS_DATOS: usize = 4;
pub const COLA_GESTION: usize = 4;
pub const COLA_MCU: u32 = 5;
pub const COLA_BALIZA: usize = 7;
pub const COLA_CAB: usize = 8;
const TAM_TX: usize = 4096;
const TAM_RX: usize = 2048;
/// El tipo de paquete de una orden.
const PAQUETE_MCU: u8 = 0xa0;
const PUERTO_MCU: u16 = 0x8000;
const PUERTO_FIRMWARE: u16 = 0xc000;
/// Los trozos de firmware.
pub const TROZO_FW: usize = 4000;
const PLAZO_MCU_NS: i64 = 3_000_000_000;

pub mod orden {
    pub const DIRECCION_Y_LARGO: u8 = 0x01;
    pub const ARRANCAR_FW: u8 = 0x02;
    pub const EXTENDIDA: u8 = 0xed;
    pub const TROZO_FW: u8 = 0xee;
    pub const REINICIAR_DESCARGA: u8 = 0xef;
}

pub mod ext {
    pub const CAMBIAR_CANAL: u8 = 0x08;
    pub const POTENCIA: u8 = 0x11;
    pub const EEPROM: u8 = 0x21;
}

/// Lo de fuera del BAR pasa por la ventana 2 (0x80000, 512 KiB).
fn traducir(regs: &Registros, registro: u32) -> Option<usize> {
    if registro < 0x8_0000 {
        return Some(registro as usize);
    }
    if registro < 0x10_0000 {
        return None;
    }
    regs.escribir32(r::REMAP_2 as usize, registro & !0x7_ffff);
    let _ = regs.leer32(r::REMAP_2 as usize);
    Some(0x8_0000 + (registro & 0x7_ffff) as usize)
}

pub struct Tarjeta {
    pub pcie: Pcie,
    pub vectores: Vectores,
    pub datos: [Envios; COLAS_DATOS],
    pub gestion: Envios,
    pub baliza: Envios,
    pub cab: Envios,
    mcu: Envios,
    pub rx_datos: Recepciones,
    rx_mcu: Recepciones,
    /// Lo que llegó por el anillo de datos mientras se esperaba al MCU.
    pub pendientes: VecDeque<Vec<u8>>,
    secuencia: u8,
    /// Con el firmware en marcha las órdenes llevan la cabecera entera.
    pub en_marcha: bool,
}

impl Tarjeta {
    pub fn abrir(aparato: Aparato, avisos: &Avisos) -> Result<Tarjeta, Fallo> {
        let pcie = Pcie::abrir(aparato, 0x10_0000, traducir)?;
        let vectores = Vectores::pedir(&pcie.aparato, avisos, 0, 1, 1).con("pedir la interrupción")?;
        let dma = Dma::nuevo(&pcie.aparato, 32).con("preparar el DMA")?;
        let tx = |n: usize, cola: u32| Envios::nuevo(&dma, n, TAM_TX, r::ANILLO_TX + cola * 16);
        Ok(Tarjeta {
            datos: [tx(128, 0)?, tx(128, 1)?, tx(128, 2)?, tx(128, 3)?],
            gestion: tx(64, COLA_GESTION as u32)?,
            baliza: tx(16, COLA_BALIZA as u32)?,
            cab: tx(16, COLA_CAB as u32)?,
            mcu: tx(16, COLA_MCU)?,
            rx_datos: Recepciones::nuevo(&dma, 128, TAM_RX, r::ANILLO_RX)?,
            rx_mcu: Recepciones::nuevo(&dma, 64, TAM_RX, r::ANILLO_RX + 16)?,
            pcie,
            vectores,
            pendientes: VecDeque::new(),
            secuencia: 0,
            en_marcha: false,
        })
    }

    /// Aborta lo que el cliente del PSE tenga a medias.
    fn reiniciar_cliente(&mut self) {
        let p = &mut self.pcie;
        p.quitar(r::CLIENT_RESET_TX, 1 << 16 | 1 << 17 | 1 << 20 | 1 << 21);
        p.poner(r::GLO_CFG, r::GLO_FORZAR_EOF);
        p.poner(r::CLIENT_RESET_TX, 1 << 16);
        let _ = esperar(p, "el cliente del PSE", 500_000, r::CLIENT_RESET_TX, 1 << 20, 1 << 20);
        p.poner(r::CLIENT_RESET_TX, 1 << 17);
        p.poner(r::GLO_CFG, r::GLO_REINICIO);
        let _ = esperar(p, "vaciar la cola de envío", 500_000, r::CLIENT_RESET_TX, 1 << 21, 1 << 21);
        p.quitar(r::CLIENT_RESET_TX, 1 << 16 | 1 << 17);
    }

    pub fn parar_dma(&mut self) {
        self.pcie.quitar(r::GLO_CFG, r::GLO_TX_EN | r::GLO_RX_EN | r::GLO_ESCRITURA_HECHA);
        let _ = controlador::espera::hasta(100_000, || self.pcie.leer(r::GLO_CFG) & (r::GLO_TX_BUSY | r::GLO_RX_BUSY) == 0);
    }

    /// Programa los anillos con el DMA parado.
    pub fn preparar_anillos(&mut self) {
        self.pcie.quitar(r::GLO_CFG, r::GLO_TX_EN | r::GLO_RX_EN | r::GLO_RAFAGA | r::GLO_ESCRITURA_HECHA);
        self.pcie.escribir(r::RST_IDX, u32::MAX);
        self.reiniciar_cliente();
        for n in [0, 1, 2, 3, COLA_GESTION, COLA_BALIZA, COLA_CAB] {
            let p = &mut self.pcie;
            match n {
                0..=3 => self.datos[n].programar(p),
                COLA_BALIZA => self.baliza.programar(p),
                COLA_CAB => self.cab.programar(p),
                _ => self.gestion.programar(p),
            };
        }
        self.mcu.programar(&mut self.pcie);
        self.rx_datos.programar(&mut self.pcie);
        self.rx_mcu.programar(&mut self.pcie);
        self.pcie.escribir(r::DELAY_INT, 0);
        self.pendientes.clear();
    }

    /// Manda una orden; `ext` es la de las extendidas. Con `esperar` se aguarda
    /// la respuesta con su secuencia.
    pub fn mcu(&mut self, cid: u8, ext: u8, cuerpo: &[u8], con_respuesta: bool) -> Result<(), Fallo> {
        self.secuencia = self.secuencia % 15 + 1;
        let secuencia = self.secuencia;
        let largo_cabecera = if self.en_marcha { 32 } else { 12 };
        let extendida = cid == orden::EXTENDIDA;
        let mut e = Escritor::nuevo();
        e.le16((largo_cabecera + cuerpo.len()) as u16);
        e.le16(if cid == orden::TROZO_FW { PUERTO_FIRMWARE } else { PUERTO_MCU });
        e.u8(cid).u8(PAQUETE_MCU).u8(if extendida { 1 } else { 3 }).u8(secuencia);
        e.u8(0).u8(ext).u8(0).u8(u8::from(extendida));
        e.ceros(largo_cabecera - 12).bytes(cuerpo);
        self.mcu.recuperar(&mut self.pcie);
        if !self.mcu.poner_datos(&e.fin()) {
            return Err(Fallo::nuevo(Causa::Lleno, "el anillo de órdenes está lleno"));
        }
        self.mcu.empujar(&mut self.pcie);
        if !con_respuesta {
            // Que no se llene el anillo con los trozos del firmware.
            let hasta = crate::chip::ahora().saturating_add(PLAZO_MCU_NS);
            while self.mcu.libres() < 2 {
                self.mcu.recuperar(&mut self.pcie);
                if crate::chip::ahora() >= hasta || !self.pcie.comprobar_presencia() {
                    return Err(Fallo::plazo("el MCU no consume las órdenes"));
                }
                controlador::espera::pausa_us(20);
            }
            return Ok(());
        }
        let hasta = crate::chip::ahora().saturating_add(PLAZO_MCU_NS);
        loop {
            while let Some(d) = self.rx_mcu.siguiente() {
                self.rx_mcu.empujar(&mut self.pcie);
                // Respuesta: evento (tipo 7) con la secuencia en el byte 5.
                if le32(&d, 0).is_some_and(|v| v >> 29 == 7) && byte(&d, 5) == Some(secuencia) {
                    return Ok(());
                }
            }
            self.vaciar_datos();
            if crate::chip::ahora() >= hasta || !self.pcie.comprobar_presencia() {
                return Err(Fallo::plazo(&format!("el MCU no contestó la orden {:#04x}/{:#04x}", cid, ext)));
            }
            controlador::espera::pausa_us(20);
        }
    }

    /// Descarta las respuestas que nadie esperaba.
    pub fn vaciar_mcu(&mut self) {
        while self.rx_mcu.siguiente().is_some() {}
        self.rx_mcu.empujar(&mut self.pcie);
    }

    pub fn vaciar_datos(&mut self) {
        while self.pendientes.len() < 512 {
            let Some(p) = self.rx_datos.siguiente() else { break };
            self.pendientes.push_back(p);
        }
        self.rx_datos.empujar(&mut self.pcie);
    }
}
