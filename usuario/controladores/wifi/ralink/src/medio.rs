//! Los dos caminos a un RT2800: PCI o PCIe (anillos WPDMA) y USB (pedidos de
//! fabricante y puntos bulk).

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::buses::usb::AparatoUsb;
use controlador::familias::wifi::{Acceso, ErrorTx};
use controlador::pci::{Dma, Registros, Vectores};
use controlador::{Avisos, Con, Fallo};
use mediatek_wifi::anillos::{Envios, Recepciones};
use mediatek_wifi::pcie::Pcie;
use mediatek_wifi::registros::{Bus, esperar};
use mediatek_wifi::usb::Usb;

use crate::regs as r;

const AVISO_RX: u32 = 1;
const AVISO_TX: u32 = 2;
/// El chip no pone IV: la trama va como está.
const INFO_SIN_IV: u32 = 1 << 24;
/// La cola del planificador: EDCA.
const INFO_EDCA: u32 = 2 << 25;

/// La cola del chip de cada acceso (Fondo, Normal, Video, Voz): 0 es Voz.
pub fn cola_de(a: Acceso) -> usize {
    3 - a as usize
}

/// Lo recogido tras un aviso: cada trama (RXWI delante) y sus marcas de RXD.
#[derive(Default)]
pub struct Llegada {
    pub tramas: Vec<(Vec<u8>, u32)>,
    pub hay_lugar: u8,
    pub quedan: bool,
}

pub trait Medio: Bus + Send + 'static {
    fn es_usb(&self) -> bool;
    fn es_pcie(&self) -> bool;
    /// USB: el aparato trae el firmware puesto y corriendo.
    fn firmware_propio(&mut self) -> Result<bool, Fallo>;
    /// Sube el firmware y lo pone a correr.
    fn subir(&mut self, datos: &[u8]) -> Result<(), Fallo>;
    /// USB: reinicia la parte USB del chip.
    fn reiniciar_bus(&mut self) -> Result<(), Fallo>;
    /// USB: la EEPROM externa, por el aparato.
    fn leer_eeprom_usb(&mut self, destino: &mut [u8]) -> Result<(), Fallo>;
    /// Prepara anillos o lecturas y arranca el movimiento de datos; `txwi` y
    /// `rxwi` son los largos de esas cabeceras en este chip.
    fn abrir_datos(&mut self, txwi: usize, rxwi: usize) -> Result<(), Fallo>;
    fn detener_datos(&mut self);
    /// `trama`: el TXWI y la trama ya rellenada. Con `cifrar`, el chip pone el
    /// IV y cifra con la clave de la fila del TXWI.
    fn transmitir(&mut self, trama: &[u8], acceso: Acceso, cifrar: bool) -> Result<(), ErrorTx>;
    fn recoger(&mut self, numero: u32) -> Llegada;
    fn hay_pendientes(&self) -> bool;
    fn presente(&mut self) -> bool;
    fn despertar_bus(&mut self) -> Result<(), Fallo>;
    fn resumen(&mut self) -> String;
}

// --- PCI ----------------------------------------------------------------------------

const DATOS_TX: usize = 64;
const DATOS_RX: usize = 128;
const TAM: usize = 4096;

fn identidad(_r: &Registros, registro: u32) -> Option<usize> {
    Some(registro as usize)
}

pub struct Tarjeta {
    pcie: Pcie,
    vectores: Vectores,
    datos: [Envios; 4],
    rx: Recepciones,
    pendientes: VecDeque<(Vec<u8>, u32)>,
    esperando: u8,
    es_pcie: bool,
    producto: u16,
    txwi: usize,
    rxwi: usize,
}

impl Tarjeta {
    pub fn abrir(aparato: Aparato, avisos: &Avisos) -> Result<Tarjeta, Fallo> {
        // Los registros llegan hasta las balizas y los buzones (0x7fff).
        let pcie = Pcie::abrir(aparato, 0x8000, identidad)?;
        let (_, producto, _) = pcie.identidad()?;
        // Los RT2860 de 0x0601 y 0x0701 son PCI; el resto, PCIe.
        let es_pcie = !matches!(producto, 0x0601 | 0x0701);
        let vectores = Vectores::pedir(&pcie.aparato, avisos, 0, 1, 1).con("pedir la interrupción")?;
        let dma = Dma::nuevo(&pcie.aparato, 32).con("preparar el DMA")?;
        let tx = |cola: u32| Envios::nuevo(&dma, DATOS_TX, TAM, r::TX_BASE_PTR0 + cola * 16);
        Ok(Tarjeta {
            datos: [tx(0)?, tx(1)?, tx(2)?, tx(3)?],
            rx: Recepciones::nuevo(&dma, DATOS_RX, TAM, r::RX_BASE_PTR)?,
            pcie,
            vectores,
            pendientes: VecDeque::new(),
            esperando: 0,
            es_pcie,
            producto,
            txwi: 16,
            rxwi: 16,
        })
    }

    /// El identificador PCI de producto.
    pub fn producto(&self) -> u16 {
        self.producto
    }

    fn vaciar(&mut self) {
        while self.pendientes.len() < 512 {
            let rxwi = self.rxwi;
            // La palabra 0 del RXWI lleva el largo de la trama (bits 27:16);
            // detrás puede haber 2 bytes de relleno.
            let medida = |w: &[u8]| rxwi + (mediatek_wifi::bytes::le32(w, 0).unwrap_or(0) as usize >> 16 & 0xfff) + 2;
            let Some(p) = self.rx.siguiente_medida(rxwi, medida) else { break };
            self.pendientes.push_back(p);
        }
        self.rx.empujar(&mut self.pcie);
    }

    fn pedir_interrupciones(&mut self) {
        self.pcie.escribir(r::INT_MASK_CSR, r::INT_RX_DONE | r::INT_TX_DMA | r::INT_TX_FIFO_STATUS);
    }

    fn callar_dma(&mut self) {
        let v = self.pcie.leer(r::WPDMA_GLO_CFG);
        let ocupado = r::WPDMA_TX_BUSY | r::WPDMA_RX_BUSY;
        self.pcie.escribir(r::WPDMA_GLO_CFG, v & !(r::WPDMA_TX_EN | r::WPDMA_RX_EN | ocupado) | r::WPDMA_TX_WRITEBACK_DONE);
        let pcie = &mut self.pcie;
        let _ = controlador::espera::hasta(1_000_000, || pcie.leer(r::WPDMA_GLO_CFG) & ocupado == 0);
    }
}

impl Bus for Tarjeta {
    fn leer(&mut self, registro: u32) -> u32 {
        self.pcie.leer(registro)
    }

    fn escribir(&mut self, registro: u32, valor: u32) {
        self.pcie.escribir(registro, valor);
    }

    fn ausente(&self) -> bool {
        self.pcie.ausente()
    }

    fn fallo(&self) -> Option<String> {
        self.pcie.fallo()
    }
}

impl Medio for Tarjeta {
    fn es_usb(&self) -> bool {
        false
    }

    fn es_pcie(&self) -> bool {
        self.es_pcie
    }

    fn firmware_propio(&mut self) -> Result<bool, Fallo> {
        Ok(false)
    }

    fn subir(&mut self, datos: &[u8]) -> Result<(), Fallo> {
        self.pcie.escribir(r::PBF_SYS_CTRL, r::PBF_SYS_CTRL_HOST_RAM_WRITE);
        self.pcie.escribir_bloque(r::FIRMWARE_PCI, datos);
        self.pcie.escribir(r::PBF_SYS_CTRL, 0);
        self.pcie.escribir(r::PBF_SYS_CTRL, 1);
        self.pcie.escribir(r::H2M_BBP_AGENT, 0);
        self.pcie.escribir(r::H2M_MAILBOX_CSR, 0);
        Ok(())
    }

    fn reiniciar_bus(&mut self) -> Result<(), Fallo> {
        Ok(())
    }

    fn leer_eeprom_usb(&mut self, _destino: &mut [u8]) -> Result<(), Fallo> {
        Err(Fallo::protocolo("esta tarjeta no es USB"))
    }

    fn abrir_datos(&mut self, txwi: usize, rxwi: usize) -> Result<(), Fallo> {
        self.txwi = txwi;
        self.rxwi = rxwi;
        self.pcie.escribir(r::INT_MASK_CSR, 0);
        self.callar_dma();
        self.pcie.escribir(r::WPDMA_RST_IDX, 0x0001_003f);
        for a in &mut self.datos {
            a.programar(&mut self.pcie);
        }
        // Los anillos 4 y 5 no se usan.
        for i in 4..6 {
            for k in 0..4 {
                self.pcie.escribir(r::TX_BASE_PTR0 + i * 16 + k * 4, 0);
            }
        }
        self.rx.programar(&mut self.pcie);
        self.pcie.escribir(r::DELAY_INT_CFG, 0);
        self.pendientes.clear();
        self.esperando = 0;
        self.pcie.poner(r::WPDMA_GLO_CFG, r::WPDMA_TX_EN | r::WPDMA_RX_EN | r::WPDMA_TX_WRITEBACK_DONE);
        self.pcie.escribir(r::INT_SOURCE_CSR, u32::MAX);
        self.pedir_interrupciones();
        let _ = self.vectores.confirmar(0);
        Ok(())
    }

    fn detener_datos(&mut self) {
        self.pcie.escribir(r::INT_MASK_CSR, 0);
        self.callar_dma();
    }

    fn transmitir(&mut self, trama: &[u8], acceso: Acceso, cifrar: bool) -> Result<(), ErrorTx> {
        let n = cola_de(acceso);
        self.datos[n].recuperar(&mut self.pcie);
        if trama.len() > TAM {
            return Err(ErrorTx::Medida);
        }
        let iv = if cifrar { 0 } else { INFO_SIN_IV };
        if !self.datos[n].poner_partido(iv | INFO_EDCA, self.txwi, trama) {
            self.esperando |= 1 << acceso as u8;
            return Err(ErrorTx::ColaLlena);
        }
        self.datos[n].empujar(&mut self.pcie);
        Ok(())
    }

    fn recoger(&mut self, numero: u32) -> Llegada {
        let mut l = Llegada::default();
        self.pcie.escribir(r::INT_MASK_CSR, 0);
        let causas = self.pcie.leer(r::INT_SOURCE_CSR);
        if causas == u32::MAX && !self.pcie.comprobar_presencia() {
            return l;
        }
        self.pcie.escribir(r::INT_SOURCE_CSR, causas);
        self.vaciar();
        while l.tramas.len() < 128 {
            let Some(p) = self.pendientes.pop_front() else { break };
            l.tramas.push(p);
        }
        l.quedan = !self.pendientes.is_empty();
        for a in Acceso::TODOS {
            let anillo = &mut self.datos[cola_de(a)];
            anillo.recuperar(&mut self.pcie);
            if self.esperando & (1 << a as u8) != 0 && anillo.libres() > 8 {
                l.hay_lugar |= 1 << a as u8;
            }
        }
        self.esperando &= !l.hay_lugar;
        self.pedir_interrupciones();
        if numero == 0 {
            let _ = self.vectores.confirmar(0);
        }
        l
    }

    fn hay_pendientes(&self) -> bool {
        !self.pendientes.is_empty()
    }

    fn presente(&mut self) -> bool {
        self.pcie.comprobar_presencia()
    }

    fn despertar_bus(&mut self) -> Result<(), Fallo> {
        self.pcie.despertar()
    }

    fn resumen(&mut self) -> String {
        format!(
            "PCI: GLO_CFG {:#010x}, INT {:#010x}, PBF {:#010x}",
            self.pcie.leer(r::WPDMA_GLO_CFG),
            self.pcie.leer(r::INT_SOURCE_CSR),
            self.pcie.leer(r::PBF_SYS_CTRL)
        )
    }
}

impl Drop for Tarjeta {
    fn drop(&mut self) {
        self.detener_datos();
        self.pcie.callar();
    }
}

// --- USB ----------------------------------------------------------------------------

const PEDIDO_MODO: u8 = 1;
const PEDIDO_ESCRIBIR: u8 = 6;
const PEDIDO_LEER: u8 = 7;
const PEDIDO_LEER_EEPROM: u8 = 9;
const MODO_REINICIAR: u16 = 1;
const MODO_FIRMWARE: u16 = 8;
const MODO_AUTORUN: u16 = 0x11;
/// Bytes por pedido de control al escribir bloques.
const TROZO: usize = 64;

pub struct Llave {
    usb: Usb,
    pendientes: VecDeque<(Vec<u8>, u32)>,
    esperando: u8,
}

/// De `RXINFO | RXWI y trama | relleno | RXD` deja la trama y las marcas.
fn desenvolver(mut d: Vec<u8>) -> Option<(Vec<u8>, u32)> {
    let largo = (mediatek_wifi::bytes::le32(&d, 0)? & 0xffff) as usize;
    let marcas = mediatek_wifi::bytes::le32(&d, largo.checked_add(4)?)?;
    if largo == 0 {
        return None;
    }
    d.truncate(largo + 4);
    d.drain(..4);
    Some((d, marcas))
}

impl Llave {
    pub fn abrir(aparato: Box<dyn AparatoUsb>, avisos: Avisos) -> Result<Llave, Fallo> {
        let usb = Usb::abrir(aparato, avisos, AVISO_RX, AVISO_TX, 1, 4)?;
        Ok(Llave { usb, pendientes: VecDeque::new(), esperando: 0 })
    }

    fn modo(&mut self, modo: u16) -> Result<(), Fallo> {
        self.usb.control_escribir(PEDIDO_MODO, 0, modo, 0, &[])
    }
}

impl Bus for Llave {
    fn leer(&mut self, registro: u32) -> u32 {
        self.usb.leer32(PEDIDO_LEER, 0, registro)
    }

    fn escribir(&mut self, registro: u32, valor: u32) {
        self.usb.escribir32(PEDIDO_ESCRIBIR, 0, registro, valor);
    }

    fn escribir_bloque(&mut self, registro: u32, datos: &[u8]) {
        for (n, trozo) in datos.chunks(TROZO).enumerate() {
            let mut p = [0u8; TROZO];
            p[..trozo.len()].copy_from_slice(trozo);
            let donde = registro.wrapping_add((n * TROZO) as u32) as u16;
            if self.usb.ausente() {
                return;
            }
            // El fallo queda anotado en `usb`.
            let _ = self.usb.control_escribir(PEDIDO_ESCRIBIR, 0, 0, donde, &p[..trozo.len().next_multiple_of(4)]);
        }
    }

    fn ausente(&self) -> bool {
        self.usb.ausente()
    }

    fn fallo(&self) -> Option<String> {
        self.usb.ultimo_fallo()
    }
}

impl Medio for Llave {
    fn es_usb(&self) -> bool {
        true
    }

    fn es_pcie(&self) -> bool {
        false
    }

    fn firmware_propio(&mut self) -> Result<bool, Fallo> {
        let mut b = [0u8; 4];
        self.usb.control_leer(PEDIDO_MODO, 0, MODO_AUTORUN, 0, &mut b).map_err(|f| f.en("preguntar si trae su firmware"))?;
        Ok(b[0] & 3 == 2)
    }

    fn subir(&mut self, datos: &[u8]) -> Result<(), Fallo> {
        if !datos.is_empty() {
            self.escribir_bloque(r::FIRMWARE_USB, datos);
        }
        self.escribir(r::H2M_MAILBOX_CID, u32::MAX);
        self.escribir(r::H2M_MAILBOX_STATUS, u32::MAX);
        self.modo(MODO_FIRMWARE).map_err(|f| f.en("arrancar el firmware"))?;
        controlador::espera::pausa_ms(10);
        self.escribir(r::H2M_MAILBOX_CSR, 0);
        Ok(())
    }

    fn reiniciar_bus(&mut self) -> Result<(), Fallo> {
        self.modo(MODO_REINICIAR)
    }

    fn leer_eeprom_usb(&mut self, destino: &mut [u8]) -> Result<(), Fallo> {
        let n = self.usb.control_leer(PEDIDO_LEER_EEPROM, 0, 0, 0, destino).map_err(|f| f.en("leer la EEPROM"))?;
        if n != destino.len() {
            return Err(Fallo::protocolo(format!("la EEPROM dio {} de {} bytes", n, destino.len())));
        }
        Ok(())
    }

    fn abrir_datos(&mut self, _txwi: usize, _rxwi: usize) -> Result<(), Fallo> {
        esperar(self, "que se calme el DMA", 1_000_000, r::WPDMA_GLO_CFG, r::WPDMA_TX_BUSY | r::WPDMA_RX_BUSY, 0)?;
        // Una trama por transferencia; lecturas y envíos activos.
        self.escribir(r::USB_DMA_CFG, 128 | 1 << 22 | 1 << 23);
        self.usb.cancelar_todo();
        self.pendientes.clear();
        self.esperando = 0;
        self.usb.escuchar(1, 16, 4096);
        Ok(())
    }

    fn detener_datos(&mut self) {
        self.usb.cancelar_todo();
    }

    fn transmitir(&mut self, trama: &[u8], acceso: Acceso, cifrar: bool) -> Result<(), ErrorTx> {
        let largo = trama.len().next_multiple_of(4);
        if largo > 0xffff {
            return Err(ErrorTx::Medida);
        }
        // TXINFO, la trama rellenada a 4 y 4 bytes de cola.
        let mut p = Vec::with_capacity(largo + 8);
        let iv = if cifrar { 0 } else { INFO_SIN_IV };
        p.extend_from_slice(&(largo as u32 | iv | INFO_EDCA).to_le_bytes());
        p.extend_from_slice(trama);
        p.resize(largo + 8, 0);
        let salida = cola_de(acceso);
        if !self.usb.hay_lugar(salida) {
            self.esperando |= 1 << acceso as u8;
            return Err(ErrorTx::ColaLlena);
        }
        if self.usb.enviar(salida, p) { Ok(()) } else { Err(ErrorTx::Ausente) }
    }

    fn recoger(&mut self, _numero: u32) -> Llegada {
        let mut l = Llegada::default();
        for (punto, d) in self.usb.recibidos() {
            if punto == 0
                && let Some(t) = desenvolver(d)
            {
                self.pendientes.push_back(t);
            }
        }
        l.tramas = self.pendientes.drain(..).collect();
        if !self.usb.recoger_envios().is_empty() && self.esperando != 0 {
            for a in Acceso::TODOS {
                if self.esperando & (1 << a as u8) != 0 && self.usb.hay_lugar(cola_de(a)) {
                    l.hay_lugar |= 1 << a as u8;
                }
            }
            self.esperando &= !l.hay_lugar;
        }
        l
    }

    fn hay_pendientes(&self) -> bool {
        !self.pendientes.is_empty()
    }

    fn presente(&mut self) -> bool {
        !self.usb.ausente()
    }

    fn despertar_bus(&mut self) -> Result<(), Fallo> {
        Ok(())
    }

    fn resumen(&mut self) -> String {
        format!("USB: {} fallos al recibir, {} al enviar. {}", self.usb.errores_rx, self.usb.errores_tx, self.usb.ultimo_fallo().unwrap_or_default())
    }
}
