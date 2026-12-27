//! Las colas de envío y recepción: un anillo de descriptores y un búfer fijo
//! por descriptor. La forma de cada descriptor la pone el formato del chip.
//!
//! Una trama larga o por partir ocupa varios descriptores seguidos; la
//! recibida puede llegar en varios búferes y aquí se junta.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::marker::PhantomData;

use controlador::familias::red::{ErrorTx, Suma, Trama};
use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Anillo, Coherente, Dma, dma::Tramos};
use controlador::{Fallo, familias::red::Envio};

use crate::tramas::{Descarga, descarga, preparar_segmentacion};

/// Bytes de cada búfer. Caben dos por página, así que ninguno la cruza.
pub const BUFER: usize = 2048;
/// Descriptores por cola.
pub const DESCRIPTORES: usize = 512;
/// La trama recibida más larga que se junta.
const MAX_TRAMA: usize = 16384;

/// Los búferes de una cola, con la dirección de bus de cada uno.
pub struct Bufers {
    memoria: Tramos,
    bus: Vec<u64>,
}

impl Bufers {
    pub fn nuevos(dma: &Dma, cuantos: usize) -> Result<Bufers, Fallo> {
        let memoria = dma.tramos(cuantos.saturating_mul(BUFER))?;
        let mut bus = Vec::with_capacity(cuantos);
        for i in 0..cuantos {
            bus.push(memoria.bus_en(i * BUFER).ok_or_else(|| Fallo::protocolo("un búfer DMA sin dirección de bus"))?);
        }
        Ok(Bufers { memoria, bus })
    }

    fn bus(&self, i: usize) -> u64 {
        self.bus.get(i).copied().unwrap_or(0)
    }

    fn escribir(&self, i: usize, desde: usize, datos: &[u8]) {
        if desde.saturating_add(datos.len()) <= BUFER && i < self.bus.len() {
            self.memoria.copiar_a(i * BUFER + desde, datos);
        }
    }

    fn leer(&self, i: usize, largo: usize, destino: &mut Vec<u8>) {
        if largo <= BUFER && i < self.bus.len() {
            let antes = destino.len();
            destino.resize(antes + largo, 0);
            self.memoria.copiar_de(i * BUFER, &mut destino[antes..]);
        }
    }
}

/// Lo que necesita saber un formato de envío para escribir los descriptores.
#[derive(Clone, Copy)]
pub struct Paquete {
    /// Bytes de la trama entera.
    pub total: usize,
    pub vlan: Option<u16>,
    pub descarga: Option<Descarga>,
}

pub trait FormatoTx: Send + 'static {
    /// El descriptor de contexto que va delante, si hace falta.
    fn contexto(p: &Paquete) -> Option<[u64; 2]>;
    fn datos(p: &Paquete, bus: u64, largo: usize, fin: bool) -> [u64; 2];
    /// `true` si el chip ya marcó el descriptor como terminado.
    fn terminado(q: [u64; 2]) -> bool;
}

/// Lo que dijo un descriptor de recepción ya escrito por el chip.
#[derive(Clone, Copy, Debug, Default)]
pub struct Leido {
    pub largo: usize,
    pub fin: bool,
    pub error: bool,
    pub suma_bien: bool,
    pub vlan: Option<u16>,
}

pub trait FormatoRx: Send + 'static {
    /// Bytes por descriptor: 16 o 32.
    const BYTES: usize;
    /// Las primeras palabras del descriptor vacío con un búfer en `bus`; el
    /// resto va en cero.
    fn vacio(bus: u64) -> [u64; 2];
    /// `None` mientras el chip no lo haya escrito.
    fn leer(q: [u64; 4]) -> Option<Leido>;
}

pub struct ColaTx<F: FormatoTx> {
    desc: Coherente,
    bufers: Bufers,
    anillo: Anillo,
    /// Último descriptor de cada trama en curso, en orden.
    fines: VecDeque<usize>,
    /// Desde cuándo (ns) no se termina nada habiendo tramas en curso.
    parada_desde: Option<i64>,
    formato: PhantomData<F>,
}

impl<F: FormatoTx> ColaTx<F> {
    pub fn nueva(dma: &Dma) -> Result<ColaTx<F>, Fallo> {
        Ok(ColaTx {
            desc: dma.coherente(DESCRIPTORES * 16)?,
            bufers: Bufers::nuevos(dma, DESCRIPTORES)?,
            anillo: Anillo::nuevo(DESCRIPTORES),
            fines: VecDeque::with_capacity(DESCRIPTORES),
            parada_desde: None,
            formato: PhantomData,
        })
    }

    pub fn bus(&self) -> u64 {
        self.desc.bus()
    }

    /// El índice que se le escribe al chip.
    pub fn cabeza(&self) -> u32 {
        self.anillo.cabeza() as u32
    }

    /// Vacía la cola y dice cuántas tramas se perdieron.
    pub fn vaciar(&mut self) -> usize {
        let perdidas = self.fines.len();
        self.fines.clear();
        self.anillo.vaciar();
        self.desc.poner_cero(0, self.desc.largo());
        self.parada_desde = None;
        perdidas
    }

    /// Recoge lo que el chip ya terminó.
    pub fn recoger(&mut self, ahora: i64) {
        let mut hubo = false;
        while let Some(&fin) = self.fines.front() {
            let q = [self.desc.leer64(fin * 16), self.desc.leer64(fin * 16 + 8)];
            if !F::terminado(q) {
                break;
            }
            self.fines.pop_front();
            while let Some(i) = self.anillo.cola() {
                let _ = self.anillo.soltar();
                hubo = true;
                if i == fin {
                    break;
                }
            }
        }
        if self.fines.is_empty() {
            self.parada_desde = None;
        } else if hubo || self.parada_desde.is_none() {
            self.parada_desde = Some(ahora);
        }
    }

    /// Cuántos nanosegundos lleva sin avanzar.
    pub fn parada_hace(&self, ahora: i64) -> i64 {
        self.parada_desde.map_or(0, |t| ahora.saturating_sub(t))
    }

    /// Escribe los descriptores de la trama; quien llama avisa al chip después.
    pub fn poner(&mut self, envio: &Envio<'_>, ahora: i64) -> Result<(), ErrorTx> {
        let p = Paquete { total: envio.datos.len(), vlan: envio.vlan, descarga: descarga(envio)? };
        let contexto = F::contexto(&p);
        let trozos = p.total.div_ceil(BUFER).max(1);
        let hacen_falta = trozos + usize::from(contexto.is_some());
        if self.anillo.libres() < hacen_falta {
            self.recoger(ahora);
            if self.anillo.libres() < hacen_falta {
                return Err(ErrorTx::ColaLlena);
            }
        }
        if let Some(q) = contexto
            && let Some(i) = self.anillo.tomar()
        {
            self.desc.escribir(i * 16, q[0]);
            self.desc.escribir(i * 16 + 8, q[1]);
        }
        let partir = p.descarga.filter(|d| d.mss.is_some());
        let mut ultimo = 0;
        for (n, trozo) in envio.datos.chunks(BUFER).enumerate() {
            let Some(i) = self.anillo.tomar() else { return Err(ErrorTx::ColaLlena) };
            self.bufers.escribir(i, 0, trozo);
            if n == 0
                && let Some(d) = partir
            {
                // Las cabeceras (menos de un búfer) se corrigen en la copia.
                let mut cabeceras = [0u8; 600];
                let largo = d.cabeceras().min(cabeceras.len()).min(trozo.len());
                cabeceras[..largo].copy_from_slice(&trozo[..largo]);
                preparar_segmentacion(&mut cabeceras[..largo], &d);
                self.bufers.escribir(i, 0, &cabeceras[..largo]);
            }
            let q = F::datos(&p, self.bufers.bus(i), trozo.len(), n + 1 == trozos);
            self.desc.escribir(i * 16, q[0]);
            self.desc.escribir(i * 16 + 8, q[1]);
            ultimo = i;
        }
        self.fines.push_back(ultimo);
        if self.parada_desde.is_none() {
            self.parada_desde = Some(ahora);
        }
        publicar();
        Ok(())
    }
}

/// Lo que dejó una pasada por una cola de recepción.
#[derive(Default)]
pub struct Recogido {
    /// El índice que se le escribe al chip, si se le devolvieron búferes.
    pub ultimo: Option<u32>,
    pub errores: u64,
    pub bytes: u64,
    /// Quedaron tramas sin recoger por el tope.
    pub queda: bool,
}

pub struct ColaRx<F: FormatoRx> {
    desc: Coherente,
    bufers: Bufers,
    siguiente: usize,
    /// La trama que todavía está llegando.
    parcial: Vec<u8>,
    descartar: bool,
    formato: PhantomData<F>,
}

impl<F: FormatoRx> ColaRx<F> {
    pub fn nueva(dma: &Dma) -> Result<ColaRx<F>, Fallo> {
        let mut c = ColaRx {
            desc: dma.coherente(DESCRIPTORES * F::BYTES)?,
            bufers: Bufers::nuevos(dma, DESCRIPTORES)?,
            siguiente: 0,
            parcial: Vec::new(),
            descartar: false,
            formato: PhantomData,
        };
        c.armar();
        Ok(c)
    }

    pub fn bus(&self) -> u64 {
        self.desc.bus()
    }

    /// Todos los descriptores vacíos, desde el principio. El chip recibe en
    /// todos menos el último: su índice final es `DESCRIPTORES - 1`.
    pub fn armar(&mut self) {
        self.siguiente = 0;
        self.parcial.clear();
        self.descartar = false;
        for i in 0..DESCRIPTORES {
            self.armar_uno(i);
        }
        publicar();
    }

    fn armar_uno(&mut self, i: usize) {
        let q = F::vacio(self.bufers.bus(i));
        let d = i * F::BYTES;
        if F::BYTES > 16 {
            self.desc.escribir(d + 16, 0u64);
            self.desc.escribir(d + 24, 0u64);
        }
        self.desc.escribir(d + 8, q[1]);
        self.desc.escribir(d, q[0]);
    }

    pub fn recoger(&mut self, cola: u16, tope: usize, tramas: &mut Vec<Trama>) -> Recogido {
        let mut r = Recogido::default();
        let inicio = tramas.len();
        for _ in 0..DESCRIPTORES {
            if tramas.len() - inicio >= tope {
                r.queda = true;
                break;
            }
            let i = self.siguiente;
            let d = i * F::BYTES;
            let mut q = [0u64; 4];
            // Primero la palabra del estado; el resto, después de la barrera.
            q[1] = self.desc.leer64(d + 8);
            recoger();
            q[0] = self.desc.leer64(d);
            if F::BYTES > 16 {
                q[2] = self.desc.leer64(d + 16);
                q[3] = self.desc.leer64(d + 24);
            }
            let Some(l) = F::leer(q) else { break };
            if l.largo > BUFER || self.parcial.len() + l.largo > MAX_TRAMA {
                self.descartar = true;
            } else if !self.descartar {
                self.bufers.leer(i, l.largo, &mut self.parcial);
            }
            if l.fin {
                if self.descartar || l.error || self.parcial.len() < 14 {
                    r.errores = r.errores.saturating_add(1);
                    self.parcial.clear();
                } else {
                    r.bytes = r.bytes.saturating_add(self.parcial.len() as u64);
                    tramas.push(Trama {
                        datos: core::mem::take(&mut self.parcial),
                        suma: if l.suma_bien { Suma::Bien } else { Suma::SinComprobar },
                        vlan: l.vlan,
                        cola,
                    });
                }
                self.descartar = false;
            }
            self.armar_uno(i);
            r.ultimo = Some(i as u32);
            self.siguiente = (i + 1) % DESCRIPTORES;
        }
        if r.ultimo.is_some() {
            publicar();
        }
        r
    }
}
