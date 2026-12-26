//! Los anillos de descriptores en memoria del equipo y sus búferes.
//!
//! - Producción normal (32 bytes por descriptor) y, para tramas grandes, la
//!   extendida (64 bytes): de ahí saca el chip dónde dejar lo que llega.
//! - Un anillo de retorno por cola de recepción: qué búfer llenó y con qué.
//! - El de envío (16 bytes): un búfer propio de 2 KiB por descriptor, así
//!   ningún tramo pasa de lo que los motores de DMA admiten.
//! - Un bloque de estado por vector.

use alloc::vec::Vec;

use controlador::familias::red::{Suma, Trama};
use controlador::pci::{Anillo, Coherente, Dma, dma};
use controlador::Fallo;

pub const ENVIO_N: usize = 512;
/// Bytes de cada búfer de envío.
const TROZO: usize = 2048;
/// Búferes de recepción que tiene el chip a la vez.
pub const NORMALES: usize = 256;
pub const GRANDES: usize = 128;
/// Lo que mide como mucho una trama que entra en un búfer normal y en uno grande.
pub const BUFER_NORMAL: usize = 1536;
pub const BUFER_GRANDE: usize = 9046;
const ESTADO_PASO: usize = 256;

const OPACO_NORMAL: u32 = 0x1_0000;
const OPACO_GRANDE: u32 = 0x2_0000;
const RX_FIN: u32 = 0x0004;
const RX_GRANDE: u32 = 0x0020;
const RX_VLAN: u32 = 0x0040;
const RX_SUMA_TCPUDP: u32 = 0x2000;
/// Errores de `err_vlan` que descartan la trama (sin contar el nibble impar).
const RX_ERRORES: u32 = 0x01ef_0000;

/// Búferes iguales repartidos en bloques contiguos.
pub struct Bufers {
    bloques: Vec<Coherente>,
    tam: usize,
    por_bloque: usize,
}

impl Bufers {
    fn nuevos(dma: &Dma, cuantos: usize, tam: usize) -> Result<Bufers, Fallo> {
        let por_bloque = (65536 / tam).max(1);
        let mut bloques = Vec::new();
        for _ in 0..cuantos.div_ceil(por_bloque) {
            bloques.push(dma.coherente(por_bloque * tam)?);
        }
        Ok(Bufers { bloques, tam, por_bloque })
    }

    /// El bloque y el desplazamiento del búfer `i`, que tiene que existir.
    fn en(&self, i: usize) -> (&Coherente, usize) {
        (&self.bloques[i / self.por_bloque], (i % self.por_bloque) * self.tam)
    }

    fn bus(&self, i: usize) -> u64 {
        let (b, d) = self.en(i);
        b.bus_en(d)
    }
}

/// Un anillo de producción y sus búferes.
pub struct Produccion {
    pub anillo: Coherente,
    bufers: Bufers,
    /// Posiciones del anillo.
    pub posiciones: usize,
    pub prod: usize,
    cuantos: usize,
    extendido: bool,
}

impl Produccion {
    fn nueva(dma: &Dma, posiciones: usize, cuantos: usize, tam: usize, extendido: bool) -> Result<Produccion, Fallo> {
        let paso = if extendido { 64 } else { 32 };
        let mut p = Produccion {
            anillo: dma.coherente(posiciones * paso)?,
            bufers: Bufers::nuevos(dma, cuantos, tam.next_multiple_of(512))?,
            posiciones,
            prod: 0,
            cuantos,
            extendido,
        };
        for i in 0..cuantos {
            p.entregar(i);
        }
        Ok(p)
    }

    /// Le da al chip el búfer `i` en la siguiente posición.
    fn entregar(&mut self, i: usize) {
        let base = if self.extendido { 64 * self.prod + 32 } else { 32 * self.prod };
        let bus = self.bufers.bus(i);
        let largo = if self.extendido { BUFER_GRANDE } else { self.bufers.tam.min(BUFER_GRANDE) };
        let (banderas, opaco) =
            if self.extendido { (RX_FIN | RX_GRANDE, OPACO_GRANDE) } else { (RX_FIN, OPACO_NORMAL) };
        let palabras = [(bus >> 32) as u32, bus as u32, largo as u32, banderas, 0, 0, 0, opaco | i as u32];
        for (n, v) in palabras.into_iter().enumerate() {
            self.anillo.escribir(base + 4 * n, v);
        }
        self.prod = (self.prod + 1) % self.posiciones;
    }
}

/// Lo que se cuenta al recoger.
#[derive(Default)]
pub struct Recogido {
    pub bytes: u64,
    pub errores: u64,
    /// Se entregaron búferes a cada anillo de producción.
    pub normales: bool,
    pub grandes: bool,
}

/// Un anillo de envío con sus búferes.
pub struct ColaEnvio {
    pub anillo: Coherente,
    pub indices: Anillo,
    bufers: Bufers,
    /// El vector en cuyo bloque de estado avisa el chip lo enviado.
    vector: usize,
}

impl ColaEnvio {
    fn nueva(dma: &Dma, vector: usize) -> Result<ColaEnvio, Fallo> {
        Ok(ColaEnvio {
            anillo: dma.coherente(ENVIO_N * 16)?,
            indices: Anillo::nuevo(ENVIO_N),
            bufers: Bufers::nuevos(dma, ENVIO_N, TROZO)?,
            vector,
        })
    }

    /// Copia la trama y la reparte en descriptores; ya se comprobó que caben.
    pub fn poner(&mut self, datos: &[u8], d: &Descriptor) {
        let mut resto = datos;
        while !resto.is_empty() {
            let mut n = resto.len().min(TROZO);
            if resto.len() > TROZO && resto.len() - TROZO <= 8 {
                n = TROZO - 8;
            }
            let (trozo, sigue) = resto.split_at(n);
            resto = sigue;
            let Some(i) = self.indices.tomar() else { return };
            let (bloque, desde) = self.bufers.en(i);
            bloque.copiar_a(desde, trozo);
            let bus = self.bufers.bus(i);
            let fin = if resto.is_empty() { 0x0004 } else { 0 };
            let base = 16 * i;
            self.anillo.escribir(base, (bus >> 32) as u32);
            self.anillo.escribir(base + 4, bus as u32);
            self.anillo.escribir(base + 8, (n as u32) << 16 | d.banderas | fin);
            self.anillo.escribir(base + 12, u32::from(d.mss) << 16 | u32::from(d.vlan));
        }
    }
}

pub struct Anillos {
    pub estado: Coherente,
    pub estadisticas: Coherente,
    pub normal: Produccion,
    pub grande: Option<Produccion>,
    pub retorno: Vec<Coherente>,
    pub consumidor: [usize; 4],
    pub retorno_n: usize,
    pub envios: Vec<ColaEnvio>,
}

pub struct Medidas {
    pub normales_posiciones: usize,
    pub grandes_posiciones: usize,
    pub retorno_n: usize,
    pub colas: usize,
    pub colas_envio: usize,
    pub tam_normal: usize,
    pub anillo_grande: bool,
}

/// El bus y las palabras de un descriptor de envío.
pub struct Descriptor {
    pub banderas: u32,
    pub mss: u16,
    pub vlan: u16,
}

impl Anillos {
    pub fn nuevos(dma: &Dma, m: &Medidas) -> Result<Anillos, Fallo> {
        let normal = Produccion::nueva(dma, m.normales_posiciones, NORMALES, m.tam_normal, false)?;
        let grande = if m.anillo_grande {
            Some(Produccion::nueva(dma, m.grandes_posiciones, GRANDES, BUFER_GRANDE, true)?)
        } else {
            None
        };
        let mut retorno = Vec::new();
        for _ in 0..m.colas {
            retorno.push(dma.coherente(m.retorno_n * 32)?);
        }
        // Con varias colas de envío, la primera avisa en el vector 1.
        let mut envios = Vec::new();
        for i in 0..m.colas_envio {
            envios.push(ColaEnvio::nueva(dma, if m.colas_envio > 1 { i + 1 } else { 0 })?);
        }
        Ok(Anillos {
            estado: dma.coherente(5 * ESTADO_PASO)?,
            estadisticas: dma.coherente(4096)?,
            normal,
            grande,
            retorno,
            consumidor: [0; 4],
            retorno_n: m.retorno_n,
            envios,
        })
    }

    pub fn estado_bus(&self, vector: usize) -> u64 {
        self.estado.bus_en(vector * ESTADO_PASO)
    }

    pub fn estado(&self, vector: usize) -> u32 {
        self.estado.leer32(vector * ESTADO_PASO)
    }

    pub fn marca(&self, vector: usize) -> u32 {
        self.estado.leer32(vector * ESTADO_PASO + 4)
    }

    /// Borra los bits ya vistos del bloque de estado.
    pub fn visto(&self, vector: usize) {
        self.estado.escribir(vector * ESTADO_PASO, 0u32);
    }

    /// El índice de retorno que el chip anota para la cola `cola` (cada vector
    /// lo tiene en un campo distinto del bloque de estado).
    fn productor(&self, vector: usize) -> usize {
        let campo = [16, 16, 8, 14, 12].get(vector).copied().unwrap_or(16);
        // SEGURIDAD: cualquier contenido es un `u16`.
        let v: u16 = unsafe { self.estado.leer(vector * ESTADO_PASO + campo) };
        usize::from(v)
    }

    /// Los descriptores que hacen falta para `largo` bytes.
    pub fn descriptores(largo: usize) -> usize {
        // Ningún tramo de 8 bytes o menos: los motores viejos fallan con ellos.
        largo.div_ceil(TROZO - 8).max(1)
    }

    /// Lo que el chip ya envió de la cola `cola`, según el bloque de estado de
    /// su vector.
    pub fn enviado(&mut self, cola: usize) -> usize {
        let Some(c) = self.envios.get_mut(cola) else { return 0 };
        // SEGURIDAD: cualquier contenido es un `u16`.
        let hasta: u16 = unsafe { self.estado.leer(c.vector * ESTADO_PASO + 18) };
        dma::recoger();
        let hasta = usize::from(hasta) % ENVIO_N;
        let mut n = 0;
        while c.indices.cola().is_some_and(|c| c != hasta) {
            c.indices.soltar();
            n += 1;
        }
        n
    }

    /// Los descriptores de envío que el chip aún no devolvió, entre todas las colas.
    pub fn en_vuelo(&self) -> usize {
        self.envios.iter().map(|c| c.indices.en_uso()).sum()
    }

    /// `true` si queda algo por recoger en el vector.
    pub fn pendiente(&self, cola: usize, vector: usize) -> bool {
        self.consumidor.get(cola).is_some_and(|c| *c != self.productor(vector))
    }

    /// Recoge de la cola hasta `maximo` tramas y devuelve sus búferes.
    pub fn recoger(&mut self, cola: usize, vector: usize, maximo: usize, tramas: &mut Vec<Trama>) -> Recogido {
        let mut r = Recogido::default();
        let hasta = self.productor(vector) % self.retorno_n;
        dma::recoger();
        let (Some(anillo), Some(cons)) = (self.retorno.get(cola), self.consumidor.get_mut(cola)) else { return r };
        let mut n = 0;
        while *cons != hasta && n < maximo {
            let base = 32 * *cons;
            let largo = (anillo.leer32(base + 8) & 0xffff) as usize;
            let banderas = anillo.leer32(base + 12) & 0xffff;
            let sumas = anillo.leer32(base + 16);
            let err_vlan = anillo.leer32(base + 20);
            let opaco = anillo.leer32(base + 28);
            *cons = (*cons + 1) % self.retorno_n;
            n += 1;
            let i = (opaco & 0xffff) as usize;
            let produccion = match opaco & 0x7_0000 {
                OPACO_NORMAL => Some(&mut self.normal),
                OPACO_GRANDE => self.grande.as_mut(),
                _ => None,
            };
            let Some(p) = produccion.filter(|p| i < p.cuantos) else {
                r.errores += 1;
                continue;
            };
            // El largo incluye el CRC.
            if err_vlan & RX_ERRORES != 0 || !(18..=p.bufers.tam).contains(&largo) {
                r.errores += 1;
            } else {
                let mut datos = alloc::vec![0u8; largo - 4];
                let (bloque, desde) = p.bufers.en(i);
                bloque.copiar_de(desde, &mut datos);
                r.bytes += datos.len() as u64;
                let suma = if banderas & RX_SUMA_TCPUDP != 0 && sumas & 0xffff == 0xffff { Suma::Bien } else { Suma::SinComprobar };
                let vlan = (banderas & RX_VLAN != 0).then_some(err_vlan as u16);
                tramas.push(Trama { datos, suma, vlan, cola: cola as u16 });
            }
            if p.extendido {
                r.grandes = true;
            } else {
                r.normales = true;
            }
            p.entregar(i);
        }
        r
    }
}
