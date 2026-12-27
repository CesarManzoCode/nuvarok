//! El transporte PCI (y CardBus) de 8180 y 8185: registros en el BAR 1, un
//! anillo de envío por prioridad y uno de recepción que el chip recorre solo.
//!
//! De los dos anillos de envío solo se usa el de prioridad baja; el otro se deja
//! vacío porque el chip pide su dirección.

use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::Paquete;
use controlador::Avisos;
use controlador::fallo::{Causa, Con, Fallo};
use controlador::familias::wifi::ErrorTx;
use controlador::pci::dma::{barrera, publicar, recoger};
use controlador::pci::{Coherente, Dma, Registros, Vectores};

use crate::bus::{Acuse, Clase, Pedido, Recibida, Tarjeta};
use crate::regs as r;

/// El aviso de la interrupción.
pub const AVISO_IRQ: u32 = 1;

const ENVIOS: usize = 32;
const RECEPCIONES: usize = 32;
const DESCRIPTOR_TX: usize = 32;
const DESCRIPTOR_RX: usize = 16;
const TAMANO_TX: usize = 2400;
const TAMANO_RX: usize = 2500;

/// Lo que hay que recordar de una trama hasta que el chip la suelte.
#[derive(Clone, Copy)]
struct Puesta {
    pedido: Pedido,
}

pub struct Pci {
    aparato: Aparato,
    registros: Registros,
    avisos: Avisos,
    vectores: Option<Vectores>,
    tx: Coherente,
    tx_datos: Coherente,
    /// El anillo de prioridad alta, siempre vacío.
    tx_alta: Coherente,
    puestas: [Option<Puesta>; ENVIOS],
    /// La próxima a escribir y la más vieja sin terminar.
    cabeza: usize,
    cola: usize,
    ocupadas: usize,
    rx: Coherente,
    rx_datos: Coherente,
    rx_sigue: usize,
    clase: Clase,
    andando: bool,
    lleno: bool,
    libre: bool,
    /// Acuses recogidos al vaciar, que todavía no se entregaron.
    pendientes: Vec<Acuse>,
    errores_rx: u64,
    errores_tx: u64,
}

impl Pci {
    pub fn nuevo(aparato: Aparato, avisos: Avisos) -> Result<Pci, Fallo> {
        aparato.bus_maestro(true).con("habilitar el DMA")?;
        let registros = Registros::bar(&aparato, 1, 0x100)?;
        let dma = Dma::nuevo(&aparato, 32)?;
        let tx = dma.coherente(ENVIOS * DESCRIPTOR_TX)?;
        let tx_datos = dma.coherente(ENVIOS * TAMANO_TX)?;
        let tx_alta = dma.coherente(DESCRIPTOR_TX)?;
        let rx = dma.coherente(RECEPCIONES * DESCRIPTOR_RX)?;
        let rx_datos = dma.coherente(RECEPCIONES * TAMANO_RX)?;
        Ok(Pci {
            aparato,
            registros,
            avisos,
            vectores: None,
            tx,
            tx_datos,
            tx_alta,
            puestas: [None; ENVIOS],
            cabeza: 0,
            cola: 0,
            ocupadas: 0,
            rx,
            rx_datos,
            rx_sigue: 0,
            clase: Clase::R8185,
            andando: false,
            lleno: false,
            libre: false,
            pendientes: Vec::new(),
            errores_rx: 0,
            errores_tx: 0,
        })
    }

    fn cabe(&self, registro: u16, ancho: usize) -> Option<usize> {
        let d = usize::from(registro);
        (d % ancho == 0 && d + ancho <= self.registros.largo()).then_some(d)
    }

    /// Deja una entrada de recepción otra vez del chip.
    fn rearmar(&self, i: usize) {
        let base = i * DESCRIPTOR_RX;
        self.rx.escribir(base + 8, self.rx_datos.bus_en(i * TAMANO_RX) as u32);
        barrera();
        let fin = if i == RECEPCIONES - 1 { r::RXD_FIN_DE_ANILLO } else { 0 };
        self.rx.escribir(base, r::RXD_PROPIO | fin | TAMANO_RX as u32);
    }

    fn recoger_rx(&mut self, rx: &mut Vec<Recibida>) {
        for _ in 0..RECEPCIONES {
            let i = self.rx_sigue;
            let base = i * DESCRIPTOR_RX;
            let marcas = self.rx.leer32(base);
            if marcas & r::RXD_PROPIO != 0 {
                break;
            }
            recoger();
            let segundo = self.rx.leer32(base + 4);
            let tsf = u64::from(self.rx.leer32(base + 8)) | (u64::from(self.rx.leer32(base + 12)) << 32);
            let largo = (marcas & 0xfff) as usize;
            if marcas & (r::RXD_DMA_FALLO | r::RXD_DESBORDE | r::RXD_ERROR) != 0 || largo == 0 || largo > TAMANO_RX {
                self.errores_rx = self.errores_rx.saturating_add(1);
            } else {
                let mut datos = alloc::vec![0u8; largo];
                self.rx_datos.copiar_de(i * TAMANO_RX, &mut datos);
                rx.push(Recibida {
                    datos,
                    tasa: ((marcas >> 20) & 0xf) as u8,
                    agc: ((segundo >> 17) & 0x7f) as u8,
                    sq: segundo as u8,
                    fcs_mal: marcas & r::RXD_FCS_MAL != 0,
                    preambulo_corto: marcas & r::RXD_PREAMBULO_CORTO != 0,
                    tsf,
                });
            }
            self.rearmar(i);
            self.rx_sigue = (i + 1) % RECEPCIONES;
        }
    }

    fn liberar(&mut self, acuses: &mut Vec<Acuse>) {
        while self.ocupadas > 0 {
            let marcas = self.tx.leer32(self.cola * DESCRIPTOR_TX);
            if marcas & r::TXD_PROPIO != 0 {
                break;
            }
            if let Some(Puesta { pedido }) = self.puestas[self.cola].take()
                && !pedido.sin_acuse
            {
                let acusada = marcas & r::TXD_BIEN != 0;
                if !acusada {
                    self.errores_tx = self.errores_tx.saturating_add(1);
                }
                acuses.push(Acuse {
                    marca: pedido.marca,
                    estacion: pedido.estacion,
                    tasa: pedido.tasa_pedida,
                    acusada,
                    intentos: (marcas as u8).saturating_add(1),
                });
            }
            self.cola = (self.cola + 1) % ENVIOS;
            self.ocupadas -= 1;
            if self.lleno {
                self.lleno = false;
                self.libre = true;
            }
        }
    }

    fn vaciar_anillos(&mut self) {
        self.tx.poner_cero(0, ENVIOS * DESCRIPTOR_TX);
        self.tx_alta.poner_cero(0, DESCRIPTOR_TX);
        self.puestas = [None; ENVIOS];
        self.cabeza = 0;
        self.cola = 0;
        self.ocupadas = 0;
        self.rx_sigue = 0;
    }
}

impl Tarjeta for Pci {
    fn es_pci(&self) -> bool {
        true
    }

    fn alcanza(&self, registro: u16) -> bool {
        self.cabe(registro, 1).is_some()
    }

    fn leer8(&self, registro: u16) -> u8 {
        self.cabe(registro, 1).map_or(0xff, |d| self.registros.leer8(d))
    }

    fn leer16(&self, registro: u16) -> u16 {
        self.cabe(registro, 2).map_or(0xffff, |d| self.registros.leer16(d))
    }

    fn leer32(&self, registro: u16) -> u32 {
        self.cabe(registro, 4).map_or(0xffff_ffff, |d| self.registros.leer32(d))
    }

    fn escribir8(&self, registro: u16, v: u8) {
        if let Some(d) = self.cabe(registro, 1) {
            self.registros.escribir8(d, v);
        }
    }

    fn escribir16(&self, registro: u16, v: u16) {
        if let Some(d) = self.cabe(registro, 2) {
            self.registros.escribir16(d, v);
        }
    }

    fn escribir32(&self, registro: u16, v: u32) {
        if let Some(d) = self.cabe(registro, 4) {
            self.registros.escribir32(d, v);
        }
    }

    fn escribir_phy(&self, direccion: u8, dato: u32) {
        let v = (dato << 8) | u32::from(direccion);
        self.escribir32(r::PHY, v | 0x80);
        // Se repite la lectura hasta que el PHY devuelva lo escrito.
        for _ in 0..10 {
            self.escribir32(r::PHY, v);
            if self.leer8(r::PHY + 2) == dato as u8 {
                return;
            }
        }
    }

    fn tomar_error(&self) -> Option<Fallo> {
        self.ausente().then(|| Fallo::nuevo(Causa::Ausente, "el aparato PCI dejó de contestar"))
    }

    fn ausente(&self) -> bool {
        self.leer32(r::TX_CONF) == 0xffff_ffff
    }

    fn anunciar_anillos(&mut self) {
        self.vaciar_anillos();
        for i in 0..ENVIOS {
            let sigue = self.tx.bus_en(((i + 1) % ENVIOS) * DESCRIPTOR_TX) as u32;
            self.tx.escribir(i * DESCRIPTOR_TX + 16, sigue);
        }
        self.tx_alta.escribir(16, self.tx_alta.bus() as u32);
        for i in 0..RECEPCIONES {
            self.rearmar(i);
        }
        publicar();
        self.escribir32(r::RDSAR, self.rx.bus() as u32);
        self.escribir32(r::TBDA, self.tx_alta.bus() as u32);
        self.escribir32(r::TLPDA, self.tx.bus() as u32);
    }

    fn arrancar(&mut self, clase: Clase) -> Result<(), Fallo> {
        self.clase = clase;
        if self.vectores.is_none() {
            self.vectores = Some(Vectores::pedir(&self.aparato, &self.avisos, AVISO_IRQ, 1, 1)?);
        }
        self.escribir16(r::INT_STATUS, 0xffff);
        self.escribir16(r::INT_MASK, r::INT_PCI);
        self.andando = true;
        if let Some(v) = &self.vectores {
            let _ = v.confirmar(0);
        }
        Ok(())
    }

    fn parar(&mut self) {
        self.escribir16(r::INT_MASK, 0);
        self.escribir16(r::INT_STATUS, 0xffff);
        self.andando = false;
        self.lleno = false;
        self.pendientes.clear();
    }

    fn enviar(&mut self, p: &Pedido, trama: &[u8]) -> Result<(), ErrorTx> {
        if !self.andando {
            return Err(ErrorTx::Suspendido);
        }
        if trama.len() > TAMANO_TX {
            return Err(ErrorTx::Medida);
        }
        // Siempre queda una entrada libre.
        if self.ocupadas + 1 >= ENVIOS {
            self.lleno = true;
            return Err(ErrorTx::ColaLlena);
        }
        let i = self.cabeza;
        let base = i * DESCRIPTOR_TX;
        let largo = trama.len() as u32;
        self.tx_datos.copiar_a(i * TAMANO_TX, trama);
        let mut marcas = r::TXD_PROPIO | r::TXD_PRIMERO | r::TXD_ULTIMO | (u32::from(p.tasa) << 24) | largo;
        if self.clase != Clase::R8180 {
            marcas |= r::TXD_DMA | r::TXD_SIN_CIFRAR;
        }
        if p.mas_fragmentos {
            marcas |= r::TXD_MAS_FRAGMENTOS;
        }
        if let Some(t) = p.rts {
            marcas |= r::TXD_RTS | (u32::from(t) << 19);
            if p.cts_propio {
                marcas |= r::TXD_CTS;
            }
        }
        // El 8180 necesita el largo en µs para su cabecera PLCP.
        let mut plcp = 0u16;
        if self.clase == Clase::R8180 {
            let x100k = [10u32, 20, 55, 110][usize::from(p.tasa.min(3))];
            let paso = x100k * 2 / 10;
            let bits = 16 * (largo + 4);
            plcp = bits.div_ceil(paso).min(0x7fff) as u16;
            if bits % paso <= 6 {
                plcp |= 1 << 15;
            }
        }
        self.tx.escribir(base + 4, p.duracion_rts);
        self.tx.escribir(base + 6, plcp);
        self.tx.escribir(base + 8, self.tx_datos.bus_en(i * TAMANO_TX) as u32);
        self.tx.escribir(base + 12, largo);
        self.tx.escribir(base + 20, 0u8);
        self.tx.escribir(base + 21, p.reintentos);
        self.tx.escribir(base + 22, 0u16);
        self.tx.escribir(base + 24, 0u32);
        self.tx.escribir(base + 28, 0u32);
        barrera();
        self.tx.escribir(base, marcas);
        publicar();
        self.puestas[i] = Some(Puesta { pedido: *p });
        self.cabeza = (i + 1) % ENVIOS;
        self.ocupadas += 1;
        // Se avisa la cola baja (bit 4) y se mantienen detenidas las otras dos.
        self.escribir8(r::TX_DMA_POLLING, (1 << 4) | (1 << 1) | (1 << 2));
        Ok(())
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete, rx: &mut Vec<Recibida>, acuses: &mut Vec<Acuse>) {
        if !self.andando || numero != AVISO_IRQ {
            return;
        }
        let estado = self.leer16(r::INT_STATUS);
        if estado != 0 && estado != 0xffff {
            self.escribir16(r::INT_STATUS, estado);
        }
        acuses.append(&mut self.pendientes);
        self.liberar(acuses);
        self.recoger_rx(rx);
        if let Some(v) = &self.vectores {
            let _ = v.confirmar(0);
        }
    }

    fn revisar(&mut self, rx: &mut Vec<Recibida>, acuses: &mut Vec<Acuse>) {
        // Por si se perdió una interrupción.
        if self.andando {
            acuses.append(&mut self.pendientes);
            self.liberar(acuses);
            self.recoger_rx(rx);
            if let Some(v) = &self.vectores {
                let _ = v.confirmar(0);
            }
        }
    }

    fn hay_lugar(&mut self) -> bool {
        core::mem::take(&mut self.libre)
    }

    fn en_vuelo(&mut self) -> bool {
        let mut acuses = core::mem::take(&mut self.pendientes);
        self.liberar(&mut acuses);
        self.pendientes = acuses;
        self.ocupadas > 0
    }

    fn errores(&self) -> (u64, u64) {
        (self.errores_rx, self.errores_tx)
    }
}
