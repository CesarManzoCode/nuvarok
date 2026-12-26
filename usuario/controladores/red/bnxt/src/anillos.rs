//! La memoria de los anillos y el camino de datos de una cola.
//!
//! Los índices son contadores que solo crecen; al usarlos se recortan al tamaño
//! del anillo, que es potencia de 2.

use alloc::vec::Vec;

use controlador::familias::red::{Suma, Trama};
use controlador::pci::Dma;
use controlador::pci::dma::{self, Coherente};
use controlador::{Con, Fallo};

use crate::regs::*;

pub const PAGINA: usize = 4096;
/// Entradas de los anillos de envío y recepción (una página).
pub const DESCRIPTORES: u32 = 256;
/// Entradas de los anillos de completado y de avisos (cuatro páginas).
pub const COMPLETADOS: u32 = 1024;
const BUFER_TX: usize = 2048;
const POR_BLOQUE_TX: u32 = 32;
const POR_BLOQUE_RX: u32 = 8;
/// Tramas que se entregan de una vez.
pub const TANDA: usize = 256;

/// Memoria de un anillo, con su tabla de páginas si ocupa más de una.
pub struct Memoria {
    pub datos: Coherente,
    tabla: Option<Coherente>,
}

impl Memoria {
    pub fn nueva(dma: &Dma, paginas: usize) -> Result<Memoria, Fallo> {
        let datos = dma.coherente(paginas * PAGINA).con("un anillo")?;
        let tabla = if paginas > 1 {
            let t = dma.coherente(PAGINA).con("la tabla de páginas de un anillo")?;
            for i in 0..paginas {
                // Válida; la penúltima y la última van marcadas.
                let marca = if i + 2 == paginas { 4 } else if i + 1 == paginas { 2 } else { 0 };
                t.escribir::<u64>(i * 8, datos.bus_en(i * PAGINA) | 1 | marca);
            }
            Some(t)
        } else {
            None
        };
        Ok(Memoria { datos, tabla })
    }

    /// Dirección, niveles de tabla y orden del tamaño de página.
    pub fn para_el_firmware(&self) -> (u64, u8, u8) {
        match &self.tabla {
            Some(t) => (t.bus(), 1, 12),
            None => (self.datos.bus(), 0, 0),
        }
    }
}

/// Un anillo que escribe el chip: de completado o de avisos.
pub struct Completados {
    pub mem: Memoria,
    pub leidos: u32,
    pub id: u16,
}

impl Completados {
    pub fn nuevos(dma: &Dma) -> Result<Completados, Fallo> {
        let paginas = COMPLETADOS as usize * 16 / PAGINA;
        Ok(Completados { mem: Memoria::nueva(dma, paginas)?, leidos: 0, id: 0xffff })
    }

    fn lugar(n: u32) -> usize {
        (n % COMPLETADOS) as usize * 16
    }

    /// La entrada `adelante` posiciones más allá de la leída, si ya está.
    pub fn entrada(&self, adelante: u32) -> Option<[u32; 4]> {
        let n = self.leidos.wrapping_add(adelante);
        let d = Self::lugar(n);
        let esperado = n & COMPLETADOS == 0;
        if (self.mem.datos.leer32(d + 8) & 1 != 0) != esperado {
            return None;
        }
        dma::recoger();
        let m = &self.mem.datos;
        Some([m.leer32(d), m.leer32(d + 4), m.leer32(d + 8), m.leer32(d + 12)])
    }

    pub fn avanzar(&mut self, cuantas: u32) {
        self.leidos = self.leidos.wrapping_add(cuantas);
    }
}

pub struct Envios {
    pub mem: Memoria,
    bloques: Vec<Coherente>,
    pub productor: u32,
    pub consumidor: u32,
    pub id: u16,
}

/// Lo que se le pide al chip para una trama.
#[derive(Clone, Copy, Default)]
pub struct Pedido {
    pub lflags: u32,
    pub mss: u32,
    pub meta: u32,
}

impl Envios {
    pub fn nuevos(dma: &Dma) -> Result<Envios, Fallo> {
        let mem = Memoria::nueva(dma, 1)?;
        let mut bloques = Vec::new();
        for _ in 0..DESCRIPTORES / POR_BLOQUE_TX {
            bloques.push(dma.coherente(POR_BLOQUE_TX as usize * BUFER_TX).con("los búferes de envío")?);
        }
        Ok(Envios { mem, bloques, productor: 0, consumidor: 0, id: 0xffff })
    }

    pub fn en_uso(&self) -> u32 {
        self.productor.wrapping_sub(self.consumidor)
    }

    /// Copia la trama; `false` si no cabe.
    pub fn poner(&mut self, datos: &[u8], pedido: Pedido) -> bool {
        let partes = datos.len().div_ceil(BUFER_TX) as u32;
        // Los datos más el descriptor de extensión; uno queda siempre libre.
        let total = partes + 1;
        if partes == 0 || total > 31 || total > DESCRIPTORES - 1 - self.en_uso().min(DESCRIPTORES - 1) {
            return false;
        }
        let fin = self.productor.wrapping_add(total);
        let aviso = match datos.len() >> 9 {
            0 => 0,
            1 => 1,
            2 | 3 => 2,
            _ => 3,
        };
        let mut p = self.productor;
        for (k, parte) in datos.chunks(BUFER_TX).enumerate() {
            let i = p % DESCRIPTORES;
            let Some(bloque) = self.bloques.get((i / POR_BLOQUE_TX) as usize) else { return false };
            let d = (i % POR_BLOQUE_TX) as usize * BUFER_TX;
            bloque.copiar_a(d, parte);
            let mut f = (parte.len() as u32) << 16;
            if k == 0 {
                f |= TX_LARGO | total << 8 | aviso << 13;
            }
            if k + 1 == partes as usize {
                f |= TX_FIN;
            }
            let e = i as usize * 16;
            let m = &self.mem.datos;
            m.escribir::<u32>(e, f);
            m.escribir::<u32>(e + 4, fin);
            m.escribir::<u64>(e + 8, bloque.bus_en(d));
            p = p.wrapping_add(1);
            if k == 0 {
                let e = (p % DESCRIPTORES) as usize * 16;
                m.escribir::<u32>(e, pedido.lflags);
                m.escribir::<u32>(e + 4, pedido.mss);
                m.escribir::<u32>(e + 8, 0);
                m.escribir::<u32>(e + 12, pedido.meta);
                p = p.wrapping_add(1);
            }
        }
        self.productor = fin;
        true
    }

    /// El completado dice hasta dónde (lo que se puso en `opaque`).
    pub fn liberar(&mut self, hasta: u32) {
        if hasta.wrapping_sub(self.consumidor) <= self.en_uso() {
            self.consumidor = hasta;
        }
    }
}

pub struct Recepcion {
    pub mem: Memoria,
    bloques: Vec<Coherente>,
    pub largo: usize,
    pub productor: u32,
    pub id: u16,
}

/// Lo que mide cada búfer de recepción para un MTU.
pub fn largo_recepcion(mtu: u16) -> usize {
    (usize::from(mtu) + 14 + 8).next_multiple_of(256)
}

impl Recepcion {
    pub fn nueva(dma: &Dma, mtu: u16) -> Result<Recepcion, Fallo> {
        let largo = largo_recepcion(mtu);
        let mem = Memoria::nueva(dma, 1)?;
        let mut bloques = Vec::new();
        for _ in 0..DESCRIPTORES / POR_BLOQUE_RX {
            bloques.push(dma.coherente(POR_BLOQUE_RX as usize * largo).con("los búferes de recepción")?);
        }
        for i in 0..DESCRIPTORES {
            let Some(bloque) = bloques.get((i / POR_BLOQUE_RX) as usize) else { continue };
            let e = i as usize * 16;
            mem.datos.escribir::<u32>(e, RX_BUFER | (largo as u32) << 16);
            mem.datos.escribir::<u32>(e + 4, i);
            mem.datos.escribir::<u64>(e + 8, bloque.bus_en((i % POR_BLOQUE_RX) as usize * largo));
        }
        // Uno queda libre: con los 256 no se distinguiría lleno de vacío.
        Ok(Recepcion { mem, bloques, largo, productor: DESCRIPTORES - 1, id: 0xffff })
    }

    /// La trama de un par de completados; `None` si vino mal. El chip usa los
    /// búferes en orden, así que cada completado devuelve uno a la cola.
    pub fn recoger(&mut self, primero: [u32; 4], segundo: [u32; 4], cola: u16) -> Option<Trama> {
        self.productor = self.productor.wrapping_add(1);
        let largo = (primero[0] >> 16) as usize;
        let i = primero[1];
        let errores = segundo[2];
        // Búfer, sumas de IP (bit 4 y 6) y CRC.
        if errores & (0x7 << 1 | 1 << 8) != 0 || i >= DESCRIPTORES || !(14..=self.largo).contains(&largo) {
            return None;
        }
        let bloque = self.bloques.get((i / POR_BLOQUE_RX) as usize)?;
        let mut datos = alloc::vec![0u8; largo];
        bloque.copiar_de((i % POR_BLOQUE_RX) as usize * self.largo, &mut datos);
        let comprobada = segundo[0] & (1 << 1 | 1 << 3) != 0 && errores & (0xf << 4) == 0;
        let vlan = if primero[0] & 0x3f == CMP_RX_V3 {
            (primero[2] & (0x8 << 28) != 0).then_some((errores >> 16) as u16)
        } else {
            (segundo[0] & (1 << 4) != 0).then_some(segundo[1] as u16)
        };
        Some(Trama { datos, suma: if comprobada { Suma::Bien } else { Suma::SinComprobar }, vlan, cola })
    }
}
