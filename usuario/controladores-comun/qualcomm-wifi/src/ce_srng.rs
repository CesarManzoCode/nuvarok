//! Los motores de copia sobre anillos SRNG (ath11k y ath12k): los tubos por
//! los que van HTC, WMI y los mensajes HTT.

use alloc::vec::Vec;

use controlador::Fallo;
use controlador::pci::{Coherente, Dma};

use crate::srng::{Anillo, Pedido, Punteros, Sentido, Ventana};

/// Lo que cabe en cada búfer de un tubo.
pub const BUFFER: usize = 2048;

/// Registros de un motor: fuente y destino, y sus cabezas.
#[derive(Clone, Copy)]
pub struct RegistrosCe {
    pub origen: u32,
    pub destino: u32,
}

const CABEZA_R2: u32 = 0x400;
const CABEZA_ESTADO_R2: u32 = 0x408;
const BASE_ESTADO_R0: u32 = 0x58;
const CONTROL_DESTINO_R0: u32 = 0xb0;

struct Entrada {
    anillo: Anillo,
    estado: Anillo,
    bufers: Coherente,
    /// El búfer que toca al siguiente aviso del anillo de estado.
    toca: u32,
    /// Búferes puestos en el anillo desde el principio.
    puestos: u32,
}

struct Salida {
    anillo: Anillo,
    bufers: Coherente,
}

pub struct Tubo {
    pub numero: u8,
    salida: Option<Salida>,
    entrada: Option<Entrada>,
}

#[derive(Clone, Copy)]
pub struct Forma {
    /// Números de anillo del primer motor: de salida, de llegada y de estado.
    pub ids: (u16, u16, u16),
    pub numero: u8,
    pub registros: RegistrosCe,
    pub salidas: u32,
    pub entradas: u32,
    /// Sin interrupción: se mira cuando hace falta.
    pub sin_aviso: bool,
}

impl Tubo {
    pub fn nuevo(dma: &Dma, ventana: &mut Ventana, punteros: &Punteros, f: &Forma, msi: Option<(u64, u32)>) -> Result<Tubo, Fallo> {
        let msi = if f.sin_aviso { None } else { msi };
        let n = u16::from(f.numero);
        let salida = if f.salidas > 0 {
            let pedido = Pedido {
                id: f.ids.0 + n,
                sentido: Sentido::Origen,
                base: f.registros.origen,
                cabeza: f.registros.origen + CABEZA_R2,
                palabras: 4,
                entradas: f.salidas,
                msi,
                lote: u32::from(msi.is_some()),
                espera_us: 0,
                umbral_bajo: 0,
            };
            let anillo = Anillo::nuevo(dma, ventana, punteros, &pedido)?;
            let bufers = dma.coherente(f.salidas as usize * BUFFER)?;
            Some(Salida { anillo, bufers })
        } else {
            None
        };
        let entrada = if f.entradas > 0 {
            let pedido = Pedido {
                id: f.ids.1 + n,
                sentido: Sentido::Origen,
                base: f.registros.destino,
                cabeza: f.registros.destino + CABEZA_R2,
                palabras: 2,
                entradas: f.entradas,
                msi: None,
                lote: 0,
                espera_us: 0,
                umbral_bajo: 0,
            };
            let anillo = Anillo::nuevo(dma, ventana, punteros, &pedido)?;
            let estado = Pedido {
                id: f.ids.2 + n,
                sentido: Sentido::Destino,
                base: f.registros.destino + BASE_ESTADO_R0,
                cabeza: f.registros.destino + CABEZA_ESTADO_R2,
                palabras: 4,
                entradas: f.entradas,
                msi,
                lote: u32::from(msi.is_some()),
                espera_us: if msi.is_some() { 0x1000 } else { 0 },
                umbral_bajo: 0,
            };
            let estado = Anillo::nuevo(dma, ventana, punteros, &estado)?;
            // Largo máximo que el motor copia en cada búfer.
            let control = f.registros.destino + CONTROL_DESTINO_R0;
            let v = ventana.leer32(control);
            ventana.escribir32(control, (v & !0xffff) | BUFFER as u32);
            let bufers = dma.coherente(f.entradas as usize * BUFFER)?;
            let mut e = Entrada { puestos: 0, toca: 0, bufers, estado, anillo };
            e.alimentar(ventana, punteros);
            Some(e)
        } else {
            None
        };
        Ok(Tubo { numero: f.numero, salida, entrada })
    }

    /// Cuántos mensajes caben ahora.
    pub fn lugar(&self, punteros: &Punteros) -> u32 {
        self.salida.as_ref().map_or(0, |s| s.anillo.libres(punteros))
    }

    /// Manda un mensaje; `false` si no cabe.
    pub fn enviar(&mut self, ventana: &mut Ventana, punteros: &Punteros, datos: &[u8], meta: u16) -> bool {
        let Some(s) = &mut self.salida else { return false };
        if datos.len() > BUFFER {
            return false;
        }
        let Some(d) = s.anillo.reservar(punteros) else { return false };
        let i = s.anillo.indice(d) as usize;
        s.bufers.copiar_a(i * BUFFER, datos);
        let bus = s.bufers.bus_en(i * BUFFER);
        s.anillo.escribir(d, 0, bus as u32);
        s.anillo.escribir(d, 1, ((bus >> 32) as u32 & 0xff) | (datos.len() as u32) << 16);
        s.anillo.escribir(d, 2, u32::from(meta));
        s.anillo.publicar(ventana, punteros);
        true
    }

    /// Los mensajes que hayan llegado.
    pub fn recibir(&mut self, ventana: &mut Ventana, punteros: &Punteros, maximo: usize) -> Vec<Vec<u8>> {
        let mut llegados = Vec::new();
        let Some(e) = &mut self.entrada else { return llegados };
        while llegados.len() < maximo && e.toca != e.puestos {
            let Some(d) = e.estado.siguiente(punteros) else { break };
            let largo = (e.estado.leer(d, 0) >> 16) as usize;
            let i = e.toca as usize % e.anillo.entradas as usize;
            e.toca = e.toca.wrapping_add(1);
            if largo == 0 || largo > BUFFER {
                continue;
            }
            let mut m = alloc::vec![0u8; largo];
            controlador::pci::dma::recoger();
            e.bufers.copiar_de(i * BUFFER, &mut m);
            llegados.push(m);
        }
        if !llegados.is_empty() {
            e.estado.publicar(ventana, punteros);
            e.alimentar(ventana, punteros);
        }
        llegados
    }
}

impl Entrada {
    /// Repone los búferes consumidos.
    fn alimentar(&mut self, ventana: &mut Ventana, punteros: &Punteros) {
        let n = self.anillo.entradas;
        let mut puso = false;
        // Nunca más búferes pendientes que entradas menos una.
        while self.puestos.wrapping_sub(self.toca) < n - 1 {
            let Some(d) = self.anillo.reservar(punteros) else { break };
            let i = self.puestos as usize % n as usize;
            let bus = self.bufers.bus_en(i * BUFFER);
            self.anillo.escribir(d, 0, bus as u32);
            self.anillo.escribir(d, 1, (bus >> 32) as u32 & 0xff);
            self.puestos = self.puestos.wrapping_add(1);
            puso = true;
        }
        if puso {
            self.anillo.publicar(ventana, punteros);
        }
    }
}
