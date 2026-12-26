//! Una cola virtio partida que lleva un pedido por vez y espera la respuesta.

use controlador::avisos::Avisos;
use controlador::buses::virtio::{AparatoVirtio, ColaVirtio};
use controlador::pci::{Coherente, Dma, dma};
use controlador::{Causa, Fallo, espera};

const LARGO_MAXIMO: u16 = 64;
/// Dónde van los usados, en su propia página.
const USADOS: usize = 4096;

const SIGUE: u16 = 1;
const ESCRIBE_EL_APARATO: u16 = 2;
const SIN_INTERRUPCIONES: u16 = 1;

const PLAZO_US: u64 = 5_000_000;

pub struct Cola {
    numero: u16,
    cantidad: u16,
    memoria: Coherente,
    puestos: u16,
    /// Un pedido sin respuesta deja la cola sin poder usarse: el aparato
    /// todavía puede escribir en su memoria.
    rota: bool,
}

/// Un tramo de un pedido: dirección de bus y largo.
#[derive(Clone, Copy)]
pub struct Parte {
    pub bus: u64,
    pub largo: u32,
}

impl Cola {
    pub fn nueva(aparato: &dyn AparatoVirtio, dma: &Dma, numero: u16, avisos: &Avisos, aviso: u32) -> Result<Cola, Fallo> {
        let maximo = aparato.largo_maximo(numero)?.min(LARGO_MAXIMO);
        if maximo < 2 {
            return Err(Fallo::protocolo(alloc::format!("la cola {} del aparato mide {}", numero, maximo)));
        }
        // El largo de una cola partida es una potencia de dos.
        let cantidad = 1u16 << maximo.ilog2();
        let memoria = dma.coherente(2 * USADOS)?;
        let n = usize::from(cantidad);
        memoria.escribir(16 * n, SIN_INTERRUPCIONES);
        let donde = ColaVirtio { cantidad, descriptores: memoria.bus(), disponibles: memoria.bus_en(16 * n), usados: memoria.bus_en(USADOS) };
        aparato.activar_cola(numero, donde, avisos, aviso)?;
        Ok(Cola { numero, cantidad, memoria, puestos: 0, rota: false })
    }

    fn descriptor(&self, i: usize, parte: Parte, banderas: u16, siguiente: u16) {
        self.memoria.escribir(16 * i, parte.bus);
        self.memoria.escribir(16 * i + 8, parte.largo);
        self.memoria.escribir(16 * i + 12, banderas);
        self.memoria.escribir(16 * i + 14, siguiente);
    }

    /// Entrega el pedido (y dónde contestar) y espera a que el aparato lo devuelva.
    pub fn pedir(&mut self, aparato: &dyn AparatoVirtio, pedido: Parte, respuesta: Option<Parte>) -> Result<(), Fallo> {
        if self.rota {
            return Err(Fallo::nuevo(Causa::Protocolo, alloc::format!("la cola {} quedó sin respuesta", self.numero)));
        }
        match respuesta {
            Some(r) => {
                self.descriptor(0, pedido, SIGUE, 1);
                self.descriptor(1, r, ESCRIBE_EL_APARATO, 0);
            }
            None => self.descriptor(0, pedido, 0, 0),
        }
        let n = usize::from(self.cantidad);
        let casilla = usize::from(self.puestos % self.cantidad);
        self.memoria.escribir(16 * n + 4 + 2 * casilla, 0u16);
        dma::publicar();
        self.puestos = self.puestos.wrapping_add(1);
        self.memoria.escribir(16 * n + 2, self.puestos);
        dma::barrera();
        aparato.avisar(self.numero);
        let (memoria, esperado) = (&self.memoria, self.puestos);
        // SEGURIDAD: cualquier contenido es un `u16`.
        if !espera::hasta(PLAZO_US, || unsafe { memoria.leer::<u16>(USADOS + 2) } == esperado) {
            self.rota = true;
            return Err(Fallo::plazo("la gráfica virtio"));
        }
        dma::recoger();
        Ok(())
    }

}
