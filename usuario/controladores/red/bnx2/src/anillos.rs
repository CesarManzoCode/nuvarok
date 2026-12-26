//! Los anillos de descriptores: una página por cola, con su último descriptor
//! apuntando al principio. El índice del chip salta ese descriptor.

use alloc::vec::Vec;

use controlador::familias::red::{Suma, Trama};
use controlador::pci::Dma;
use controlador::pci::dma::Coherente;
use controlador::{Con, Fallo};

/// Descriptores útiles de una página de 4096 bytes.
pub const UTILES: usize = 255;
/// Cada búfer de envío.
const BUFER_ENVIO: usize = 2048;
/// Búferes de recepción por bloque de memoria.
const POR_BLOQUE: usize = 17;
/// La cabecera del chip (16 bytes) y 2 de relleno antes de la trama.
const CABECERA: usize = 18;

pub fn siguiente(i: u16) -> u16 {
    i.wrapping_add(if i & 0xff == 254 { 2 } else { 1 })
}

/// El índice de consumo que da el chip, saltado el descriptor de enlace.
pub fn corregido(i: u16) -> u16 {
    if i & 0xff == 255 { i.wrapping_add(1) } else { i }
}

/// Lo que ocupa cada búfer de recepción para un MTU.
pub fn largo_recepcion(mtu: u16) -> usize {
    usize::from(mtu) + 14 + CABECERA + 8
}

pub struct Recepcion {
    pub descriptores: Coherente,
    bloques: Vec<Coherente>,
    /// Lo que se le dice al chip que mide cada búfer.
    largo: usize,
    /// Separación entre búferes.
    paso: usize,
    pub consumidor: u16,
    pub productor: u16,
    pub bytes: u32,
}

impl Recepcion {
    pub fn nueva(dma: &Dma, mtu: u16) -> Result<Recepcion, Fallo> {
        let largo = largo_recepcion(mtu);
        let paso = largo.next_multiple_of(256);
        let descriptores = dma.coherente(4096).con("el anillo de recepción")?;
        let mut bloques = Vec::new();
        for _ in 0..UTILES.div_ceil(POR_BLOQUE) {
            bloques.push(dma.coherente(POR_BLOQUE * paso).con("los búferes de recepción")?);
        }
        let mut r = Recepcion { descriptores, bloques, largo, paso, consumidor: 0, productor: 0, bytes: 0 };
        for i in 0..UTILES {
            let (b, d) = r.bufer(i);
            if let Some(bloque) = r.bloques.get(b) {
                let bus = bloque.bus_en(d);
                r.escribir_bd(i, bus, largo as u32, 0x8 | 0x4);
            }
        }
        r.cerrar();
        Ok(r)
    }

    fn bufer(&self, i: usize) -> (usize, usize) {
        (i / POR_BLOQUE, (i % POR_BLOQUE) * self.paso)
    }

    fn escribir_bd(&self, i: usize, bus: u64, largo: u32, banderas: u32) {
        let d = i * 16;
        self.descriptores.escribir::<u32>(d, (bus >> 32) as u32);
        self.descriptores.escribir::<u32>(d + 4, bus as u32);
        self.descriptores.escribir::<u32>(d + 8, largo);
        self.descriptores.escribir::<u32>(d + 12, banderas);
    }

    fn cerrar(&mut self) {
        let base = self.descriptores.bus();
        self.escribir_bd(UTILES, base, 0, 0);
        // Todos publicados.
        for _ in 0..UTILES {
            self.productor = siguiente(self.productor);
            self.bytes = self.bytes.wrapping_add(self.largo as u32);
        }
    }

    /// Recoge hasta el índice `hasta` del chip. Devuelve las tramas con error.
    pub fn recoger(&mut self, hasta: u16, cola: u16, tramas: &mut Vec<Trama>) -> u64 {
        let mut errores = 0;
        let mut vueltas = 0;
        while self.consumidor != hasta && vueltas < UTILES {
            vueltas += 1;
            let (b, d) = self.bufer(usize::from(self.consumidor & 0xff));
            if let Some(bloque) = self.bloques.get(b) {
                let estado = bloque.leer32(d);
                let palabra = bloque.leer32(d + 8);
                let largo = (palabra >> 16) as usize;
                // CRC, decodificación, alineación, corta o gigante.
                if estado & (0x1f << 17) != 0 || largo < 18 || largo > self.largo - CABECERA {
                    errores += 1;
                } else {
                    let mut datos = alloc::vec![0u8; largo - 4];
                    bloque.copiar_de(d + CABECERA, &mut datos);
                    // TCP o UDP sin error de suma.
                    let bien = estado & (1 << 14 | 1 << 15) != 0 && estado & (1 << 28 | 1 << 31) == 0;
                    tramas.push(Trama {
                        datos,
                        suma: if bien { Suma::Bien } else { Suma::SinComprobar },
                        vlan: (estado & (1 << 6) != 0).then_some(palabra as u16),
                        cola,
                    });
                }
                // Que un estado viejo no parezca nuevo.
                bloque.escribir::<u32>(d, 0);
            }
            // El mismo búfer vuelve a la cola.
            self.consumidor = siguiente(self.consumidor);
            self.productor = siguiente(self.productor);
            self.bytes = self.bytes.wrapping_add(self.largo as u32);
        }
        errores
    }
}

pub struct Envios {
    pub descriptores: Coherente,
    bloques: Vec<Coherente>,
    pub consumidor: u16,
    pub productor: u16,
    pub bytes: u32,
    pub en_uso: usize,
}

impl Envios {
    pub fn nuevos(dma: &Dma) -> Result<Envios, Fallo> {
        let descriptores = dma.coherente(4096).con("el anillo de envío")?;
        let mut bloques = Vec::new();
        for _ in 0..(UTILES + 1) / 32 {
            bloques.push(dma.coherente(32 * BUFER_ENVIO).con("los búferes de envío")?);
        }
        // El descriptor de enlace.
        let base = descriptores.bus();
        descriptores.escribir::<u32>(UTILES * 16, (base >> 32) as u32);
        descriptores.escribir::<u32>(UTILES * 16 + 4, base as u32);
        Ok(Envios { descriptores, bloques, consumidor: 0, productor: 0, bytes: 0, en_uso: 0 })
    }

    pub fn caben(&self, largo: usize) -> bool {
        largo.div_ceil(BUFER_ENVIO) <= UTILES - self.en_uso
    }

    /// Copia la trama en los búferes que haga falta; `banderas` sin las de
    /// principio y fin.
    pub fn poner(&mut self, datos: &[u8], banderas: u32, mss: u16) {
        let n = datos.len().div_ceil(BUFER_ENVIO);
        for (k, parte) in datos.chunks(BUFER_ENVIO).enumerate() {
            let i = usize::from(self.productor & 0xff);
            let Some(bloque) = self.bloques.get(i / 32) else { return };
            let d = (i % 32) * BUFER_ENVIO;
            bloque.copiar_a(d, parte);
            let bus = bloque.bus_en(d);
            let mut f = banderas;
            if k == 0 {
                f |= 1 << 7;
            }
            if k + 1 == n {
                f |= 1 << 6;
            }
            let e = i * 16;
            self.descriptores.escribir::<u32>(e, (bus >> 32) as u32);
            self.descriptores.escribir::<u32>(e + 4, bus as u32);
            self.descriptores.escribir::<u32>(e + 8, parte.len() as u32 | u32::from(mss) << 16);
            self.descriptores.escribir::<u32>(e + 12, f);
            self.productor = siguiente(self.productor);
            self.en_uso += 1;
        }
        self.bytes = self.bytes.wrapping_add(datos.len() as u32);
    }

    /// Libera hasta el índice `hasta` del chip; devuelve cuántos.
    pub fn liberar(&mut self, hasta: u16) -> usize {
        let mut n = 0;
        while self.consumidor != hasta && self.en_uso != 0 {
            self.consumidor = siguiente(self.consumidor);
            self.en_uso -= 1;
            n += 1;
        }
        n
    }
}
