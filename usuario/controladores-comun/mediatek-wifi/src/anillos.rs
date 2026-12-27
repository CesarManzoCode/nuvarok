//! Los anillos de descriptores WFDMA (y WPDMA): 16 bytes por descriptor,
//! `{buf0, control, buf1, info}`, y por cada anillo cuatro registros: base,
//! tamaño, índice del equipo (CPU) e índice del aparato (DMA).

use alloc::vec::Vec;

use controlador::Fallo;
use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Coherente, Dma};

use crate::registros::Bus;

const BASE: u32 = 0;
const TAMANO: u32 = 4;
const CPU: u32 = 8;
const APARATO: u32 = 12;

/// Control: largo del primer búfer (bits 29:16), «último» (30) y «hecho» (31).
const LARGO0: u32 = 0x3fff_0000;
const ULTIMO0: u32 = 1 << 30;
/// El segundo búfer es el último.
const ULTIMO1: u32 = 1 << 14;
const HECHO: u32 = 1 << 31;

/// Lo común de un anillo: descriptores y un búfer fijo por descriptor.
struct Memorias {
    descriptores: Coherente,
    bufers: Coherente,
    n: usize,
    tam: usize,
    registros: u32,
}

impl Memorias {
    fn nuevas(dma: &Dma, n: usize, tam: usize, registros: u32) -> Result<Memorias, Fallo> {
        if n < 2 || tam == 0 || tam > 0x3fff {
            return Err(Fallo::protocolo(alloc::format!("anillo de {} descriptores de {} bytes", n, tam)));
        }
        Ok(Memorias {
            descriptores: dma.coherente(n.saturating_mul(16))?,
            bufers: dma.coherente(n.saturating_mul(tam))?,
            n,
            tam,
            registros,
        })
    }

    fn descriptor(&self, i: usize, buf0: u64, control: u32) {
        let d = i * 16;
        self.descriptores.escribir::<u32>(d, buf0 as u32);
        self.descriptores.escribir::<u32>(d + 8, 0);
        self.descriptores.escribir::<u32>(d + 12, 0);
        publicar();
        self.descriptores.escribir::<u32>(d + 4, control);
    }

    fn control(&self, i: usize) -> u32 {
        self.descriptores.leer32(i * 16 + 4)
    }

    /// Escribe la base y el tamaño y devuelve el índice donde está el aparato.
    fn presentar(&self, bus: &mut dyn Bus) -> usize {
        bus.escribir(self.registros + BASE, self.descriptores.bus() as u32);
        bus.escribir(self.registros + TAMANO, self.n as u32);
        let i = bus.leer(self.registros + APARATO) as usize;
        if i < self.n { i } else { 0 }
    }
}

/// Un anillo hacia el aparato. Cada entrada se copia a su búfer.
pub struct Envios {
    m: Memorias,
    cabeza: usize,
    cola: usize,
}

impl Envios {
    pub fn nuevo(dma: &Dma, n: usize, tam: usize, registros: u32) -> Result<Envios, Fallo> {
        Ok(Envios { m: Memorias::nuevas(dma, n, tam, registros)?, cabeza: 0, cola: 0 })
    }

    /// Lo pone en el aparato desde cero. Lo que hubiera en cola se pierde.
    pub fn programar(&mut self, bus: &mut dyn Bus) -> usize {
        let perdidas = self.en_uso();
        for i in 0..self.m.n {
            self.m.descriptor(i, 0, HECHO);
        }
        let i = self.m.presentar(bus);
        self.cabeza = i;
        self.cola = i;
        bus.escribir(self.m.registros + CPU, i as u32);
        perdidas
    }

    pub fn en_uso(&self) -> usize {
        (self.cabeza + self.m.n - self.cola) % self.m.n
    }

    pub fn libres(&self) -> usize {
        self.m.n - 1 - self.en_uso()
    }

    /// Los bytes que caben en una entrada.
    pub fn tope(&self) -> usize {
        self.m.tam
    }

    /// Llena la siguiente entrada: `f` recibe el búfer, su comienzo y su
    /// dirección de bus, y devuelve cuántos bytes lee el descriptor (no más de
    /// `tope`). `false` si no hay lugar. No avisa al aparato (`empujar`).
    pub fn poner(&mut self, f: impl FnOnce(&Coherente, usize, u64) -> usize) -> bool {
        if self.libres() == 0 {
            return false;
        }
        let i = self.cabeza;
        let o = i * self.m.tam;
        let largo = f(&self.m.bufers, o, self.m.bufers.bus_en(o)).min(self.m.tam);
        self.m.descriptor(i, self.m.bufers.bus_en(o), ((largo as u32) << 16 & LARGO0) | ULTIMO0);
        self.cabeza = (i + 1) % self.m.n;
        true
    }

    /// Como `poner_datos`, con la palabra `info` del descriptor (la cabecera
    /// de envío en los chips WPDMA).
    pub fn poner_con(&mut self, info: u32, datos: &[u8]) -> bool {
        let i = self.cabeza;
        if !self.poner_datos(datos) {
            return false;
        }
        self.m.descriptores.escribir::<u32>(i * 16 + 12, info);
        true
    }

    /// Como `poner_con`, con la entrada partida en dos tramos del mismo búfer:
    /// los primeros `primero` bytes y el resto (así lo lee el WPDMA Ralink).
    pub fn poner_partido(&mut self, info: u32, primero: usize, datos: &[u8]) -> bool {
        let i = self.cabeza;
        if primero == 0 || primero >= datos.len() || !self.poner_datos(datos) {
            return false;
        }
        let d = i * 16;
        let dir = self.m.bufers.bus_en(i * self.m.tam + primero);
        self.m.descriptores.escribir::<u32>(d + 8, dir as u32);
        self.m.descriptores.escribir::<u32>(d + 12, info);
        publicar();
        self.m.descriptores.escribir::<u32>(d + 4, ((primero as u32) << 16 & LARGO0) | ULTIMO1 | (datos.len() - primero) as u32);
        true
    }

    /// Copia `datos` a una entrada.
    pub fn poner_datos(&mut self, datos: &[u8]) -> bool {
        if datos.len() > self.m.tam {
            return false;
        }
        self.poner(|b, o, _| {
            b.copiar_a(o, datos);
            datos.len()
        })
    }

    pub fn empujar(&mut self, bus: &mut dyn Bus) {
        publicar();
        bus.escribir(self.m.registros + CPU, self.cabeza as u32);
    }

    /// Libera las entradas que el aparato ya leyó; devuelve cuántas.
    pub fn recuperar(&mut self, bus: &mut dyn Bus) -> usize {
        let hasta = bus.leer(self.m.registros + APARATO) as usize;
        if hasta >= self.m.n {
            return 0;
        }
        let avance = (hasta + self.m.n - self.cola) % self.m.n;
        let libres = avance.min(self.en_uso());
        self.cola = (self.cola + libres) % self.m.n;
        libres
    }
}

/// Un anillo desde el aparato. Siempre hay `n - 1` búferes a su disposición.
pub struct Recepciones {
    m: Memorias,
    cabeza: usize,
    cola: usize,
    /// Lo juntado de una trama que ocupa varios búferes.
    parcial: Vec<u8>,
    /// Se descarta hasta el último trozo de una demasiado larga.
    tirando: bool,
    /// La palabra `info` del último descriptor leído.
    info: u32,
}

/// Lo más que se junta de una sola trama.
const TRAMA_MAXIMA: usize = 24 * 1024;

impl Recepciones {
    pub fn nuevo(dma: &Dma, n: usize, tam: usize, registros: u32) -> Result<Recepciones, Fallo> {
        Ok(Recepciones { m: Memorias::nuevas(dma, n, tam, registros)?, cabeza: 0, cola: 0, parcial: Vec::new(), tirando: false, info: 0 })
    }

    fn entregar(&mut self) {
        let o = self.cabeza * self.m.tam;
        self.m.descriptor(self.cabeza, self.m.bufers.bus_en(o), (self.m.tam as u32) << 16 & LARGO0);
        self.cabeza = (self.cabeza + 1) % self.m.n;
    }

    pub fn programar(&mut self, bus: &mut dyn Bus) {
        for i in 0..self.m.n {
            self.m.descriptor(i, 0, HECHO);
        }
        let i = self.m.presentar(bus);
        self.cabeza = i;
        self.cola = i;
        self.parcial.clear();
        self.tirando = false;
        for _ in 0..self.m.n - 1 {
            self.entregar();
        }
        publicar();
        bus.escribir(self.m.registros + CPU, self.cabeza as u32);
    }

    /// La siguiente trama con la palabra `info` de su último descriptor.
    pub fn siguiente_con(&mut self) -> Option<(Vec<u8>, u32)> {
        let d = self.siguiente()?;
        Some((d, self.info))
    }

    /// La siguiente entrada llena de un aparato que no anota el largo en el
    /// descriptor: `medida` lo saca de los primeros `cabecera` bytes. Da los
    /// datos y la palabra `info`. Tras una tanda hay que llamar a `empujar`.
    pub fn siguiente_medida(&mut self, cabecera: usize, medida: impl FnOnce(&[u8]) -> usize) -> Option<(Vec<u8>, u32)> {
        if self.cola == self.cabeza || self.m.control(self.cola) & HECHO == 0 {
            return None;
        }
        recoger();
        let o = self.cola * self.m.tam;
        let cabecera = cabecera.min(self.m.tam);
        let mut d = alloc::vec![0; cabecera];
        self.m.bufers.copiar_de(o, &mut d);
        let largo = medida(&d).clamp(cabecera, self.m.tam);
        d.resize(largo, 0);
        self.m.bufers.copiar_de(o + cabecera, &mut d[cabecera..]);
        let info = self.m.descriptores.leer32(self.cola * 16 + 12);
        self.cola = (self.cola + 1) % self.m.n;
        self.entregar();
        Some((d, info))
    }

    /// La siguiente trama entera que dejó el aparato. Tras una tanda hay que
    /// llamar a `empujar`.
    pub fn siguiente(&mut self) -> Option<Vec<u8>> {
        loop {
            if self.cola == self.cabeza {
                return None;
            }
            let control = self.m.control(self.cola);
            if control & HECHO == 0 {
                return None;
            }
            recoger();
            let largo = ((control & LARGO0) >> 16) as usize;
            let o = self.cola * self.m.tam;
            let entero = control & ULTIMO0 != 0;
            if !self.tirando {
                if largo > self.m.tam || self.parcial.len() + largo > TRAMA_MAXIMA {
                    self.parcial.clear();
                    self.tirando = true;
                } else {
                    let desde = self.parcial.len();
                    self.parcial.resize(desde + largo, 0);
                    self.m.bufers.copiar_de(o, &mut self.parcial[desde..]);
                }
            }
            self.info = self.m.descriptores.leer32(self.cola * 16 + 12);
            self.cola = (self.cola + 1) % self.m.n;
            self.entregar();
            if !entero {
                continue;
            }
            if core::mem::take(&mut self.tirando) {
                continue;
            }
            return Some(core::mem::take(&mut self.parcial));
        }
    }

    pub fn empujar(&mut self, bus: &mut dyn Bus) {
        publicar();
        bus.escribir(self.m.registros + CPU, self.cabeza as u32);
    }
}
