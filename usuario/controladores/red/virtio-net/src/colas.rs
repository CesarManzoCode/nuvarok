//! Las colas de la red virtio: búferes de recepción, ranuras de envío y la cola
//! de órdenes (virtio 1.3, 5.1.6).

use alloc::vec;
use alloc::vec::Vec;

use comun_virtio::{Cola, Trozo};
use controlador::buses::virtio::AparatoVirtio;
use controlador::pci::{Coherente, Dma};
use controlador::{Causa, Fallo, espera};

/// Lo más que se ponen en cada cola de recepción y de envío.
const BUFERES: usize = 256;
pub const BUFER: usize = 2048;
const CHICOS: usize = 128;
const GRANDES: usize = 8;
/// Una trama segmentable entera con su cabecera, en páginas.
const GRANDE: usize = 17 * 4096;
const PLAZO_ORDEN_US: u64 = 500_000;
const DATOS_ORDEN: usize = 64;
const RESPUESTA_ORDEN: usize = 4095;

/// Una trama que el aparato repartió en varios búferes y todavía no está entera.
pub struct Parcial {
    pub cabecera: [u8; 12],
    pub datos: Vec<u8>,
    pub faltan: u16,
}

pub struct Recepcion {
    pub cola: Cola,
    memoria: Coherente,
    tam: usize,
    /// El largo del primer descriptor cuando la cabecera va aparte; 0 si va junta.
    aparte: usize,
    pub parcial: Option<Parcial>,
}

impl Recepcion {
    /// `aparte`: el aparato antiguo sin `ANY_LAYOUT` exige la cabecera sola.
    pub fn nueva(mut cola: Cola, dma: &Dma, tam: usize, aparte: usize) -> Result<Recepcion, Fallo> {
        let n = usize::from(cola.tamano()).min(BUFERES);
        let memoria = dma.coherente(n.saturating_mul(tam))?;
        cola.callar();
        let mut r = Recepcion { cola, memoria, tam, aparte, parcial: None };
        for i in 0..n {
            match r.poner(i as u32) {
                Ok(()) => {}
                Err(f) if f.causa == Causa::Lleno && i > 0 => break,
                Err(f) => return Err(f),
            }
        }
        Ok(r)
    }

    pub fn poner(&mut self, ficha: u32) -> Result<(), Fallo> {
        let bus = self.memoria.bus_en(ficha as usize * self.tam);
        if self.aparte == 0 {
            self.cola.poner(&[Trozo { bus, largo: self.tam as u32, escribe: true }], ficha)
        } else {
            let cabecera = Trozo { bus, largo: self.aparte as u32, escribe: true };
            let datos = Trozo { bus: bus + self.aparte as u64, largo: (self.tam - self.aparte) as u32, escribe: true };
            self.cola.poner(&[cabecera, datos], ficha)
        }
    }

    /// Los primeros `largo` bytes del búfer, acotados a su tamaño.
    pub fn leer(&self, ficha: u32, largo: u32) -> Option<Vec<u8>> {
        let inicio = (ficha as usize).checked_mul(self.tam)?;
        if inicio.checked_add(self.tam)? > self.memoria.largo() {
            return None;
        }
        let mut datos = vec![0u8; (largo as usize).min(self.tam)];
        self.memoria.copiar_de(inicio, &mut datos);
        Some(datos)
    }
}

pub struct Envios {
    pub cola: Cola,
    chicos: Coherente,
    grandes: Option<Coherente>,
    libres_chicos: Vec<u32>,
    libres_grandes: Vec<u32>,
}

/// Por qué no salió una trama.
pub enum NoCabe {
    Llena,
    Larga,
}

impl Envios {
    pub fn nuevo(mut cola: Cola, dma: &Dma, con_grandes: bool) -> Result<Envios, Fallo> {
        cola.callar();
        let chicos = dma.coherente(CHICOS * BUFER)?;
        let grandes = if con_grandes { Some(dma.coherente(GRANDES * GRANDE)?) } else { None };
        let libres_grandes = if con_grandes { (0..GRANDES as u32).map(|i| CHICOS as u32 + i).collect() } else { Vec::new() };
        Ok(Envios { cola, chicos, grandes, libres_chicos: (0..CHICOS as u32).collect(), libres_grandes })
    }

    fn devolver(&mut self, ficha: u32) {
        if (ficha as usize) < CHICOS {
            self.libres_chicos.push(ficha);
        } else {
            self.libres_grandes.push(ficha);
        }
    }

    /// Recoge las ranuras que el aparato ya mandó.
    pub fn recoger(&mut self) {
        while let Some(u) = self.cola.usado() {
            self.devolver(u.ficha);
        }
    }

    pub fn en_vuelo(&self) -> usize {
        self.cola.en_vuelo()
    }

    /// Copia cabecera y trama a una ranura y la pone en la cola, en dos trozos
    /// (vale para todo aparato).
    pub fn mandar(&mut self, cabecera: &[u8], datos: &[u8]) -> Result<(), NoCabe> {
        self.recoger();
        let total = cabecera.len().saturating_add(datos.len());
        let (ficha, memoria, inicio) = if total <= BUFER {
            let f = self.libres_chicos.pop().ok_or(NoCabe::Llena)?;
            (f, &self.chicos, f as usize * BUFER)
        } else {
            let Some(grandes) = self.grandes.as_ref().filter(|_| total <= GRANDE) else { return Err(NoCabe::Larga) };
            let f = self.libres_grandes.pop().ok_or(NoCabe::Llena)?;
            (f, grandes, (f as usize - CHICOS) * GRANDE)
        };
        memoria.copiar_a(inicio, cabecera);
        memoria.copiar_a(inicio + cabecera.len(), datos);
        let bus = memoria.bus_en(inicio);
        let trozos = [
            Trozo { bus, largo: cabecera.len() as u32, escribe: false },
            Trozo { bus: bus + cabecera.len() as u64, largo: datos.len() as u32, escribe: false },
        ];
        if self.cola.poner(&trozos, ficha).is_err() {
            self.devolver(ficha);
            return Err(NoCabe::Llena);
        }
        Ok(())
    }
}

/// La cola de órdenes: una a la vez, esperando la respuesta.
pub struct Ordenes {
    cola: Cola,
    memoria: Coherente,
    colgada: bool,
}

impl Ordenes {
    pub fn nuevas(mut cola: Cola, dma: &Dma) -> Result<Ordenes, Fallo> {
        cola.callar();
        Ok(Ordenes { cola, memoria: dma.coherente(4096)?, colgada: false })
    }

    /// Cada parte de `datos` va en su propio descriptor, como exigen los
    /// aparatos antiguos sin `ANY_LAYOUT` (5.1.6.5).
    pub fn mandar(&mut self, aparato: &dyn AparatoVirtio, clase: u8, orden: u8, datos: &[&[u8]]) -> Result<(), Fallo> {
        if self.colgada {
            return Err(Fallo::protocolo("la cola de órdenes de la red virtio dejó de contestar"));
        }
        self.memoria.copiar_a(0, &[clase, orden]);
        self.memoria.copiar_a(RESPUESTA_ORDEN, &[0xFF]);
        let mut trozos = vec![Trozo { bus: self.memoria.bus(), largo: 2, escribe: false }];
        let mut en = DATOS_ORDEN;
        for parte in datos.iter().filter(|p| !p.is_empty()) {
            if en + parte.len() > RESPUESTA_ORDEN {
                return Err(Fallo::nuevo(Causa::Argumento, "una orden de red virtio demasiado larga"));
            }
            self.memoria.copiar_a(en, parte);
            trozos.push(Trozo { bus: self.memoria.bus_en(en), largo: parte.len() as u32, escribe: false });
            en += parte.len();
        }
        trozos.push(Trozo { bus: self.memoria.bus_en(RESPUESTA_ORDEN), largo: 1, escribe: true });
        self.cola.poner(&trozos, 0)?;
        self.cola.avisar_si_hace_falta(aparato);
        if !espera::hasta(PLAZO_ORDEN_US, || self.cola.usado().is_some()) {
            self.colgada = true;
            return Err(Fallo::plazo("la orden de la red virtio"));
        }
        let mut respuesta = [0u8; 1];
        self.memoria.copiar_de(RESPUESTA_ORDEN, &mut respuesta);
        match respuesta[0] {
            0 => Ok(()),
            _ => Err(Fallo::nuevo(Causa::Rechazado, alloc::format!("la red virtio rechazó la orden {}/{}", clase, orden))),
        }
    }
}
