//! Una cola que lleva un pedido por vez y espera la respuesta, sobre las colas
//! de `comun-virtio`.

use alloc::format;

use comun_virtio::Trozo;
use controlador::avisos::Avisos;
use controlador::buses::virtio::AparatoVirtio;
use controlador::pci::Dma;
use controlador::{Causa, Fallo, espera};

const ENTRADAS: u16 = 64;
const PLAZO_US: u64 = 5_000_000;

pub struct Cola {
    cola: comun_virtio::Cola,
    /// Un pedido sin respuesta deja la cola sin poder usarse: el aparato
    /// todavía puede escribir en su memoria.
    muda: bool,
}

impl Cola {
    pub fn nueva(aparato: &dyn AparatoVirtio, dma: &Dma, numero: u16, acordadas: u64, avisos: &Avisos, aviso: u32) -> Result<Cola, Fallo> {
        let mut cola = comun_virtio::Cola::crear(aparato, dma, numero, acordadas, ENTRADAS)?;
        // Las respuestas se esperan mirando: no hacen falta interrupciones.
        cola.callar();
        cola.activar(aparato, avisos, aviso)?;
        Ok(Cola { cola, muda: false })
    }

    /// Entrega el pedido (y dónde contestar), en tramos de (bus, largo), y
    /// espera a que el aparato lo devuelva.
    pub fn pedir(&mut self, aparato: &dyn AparatoVirtio, pedido: (u64, u32), respuesta: Option<(u64, u32)>) -> Result<(), Fallo> {
        let numero = self.cola.numero();
        if self.muda || self.cola.rota() {
            return Err(Fallo::nuevo(Causa::Protocolo, format!("la cola {} de la gráfica virtio quedó sin respuesta o rota", numero)));
        }
        let lee = Trozo { bus: pedido.0, largo: pedido.1, escribe: false };
        match respuesta {
            Some((bus, largo)) => self.cola.poner(&[lee, Trozo { bus, largo, escribe: true }], 0)?,
            None => self.cola.poner(&[lee], 0)?,
        }
        self.cola.avisar_si_hace_falta(aparato);
        let cola = &mut self.cola;
        if !espera::hasta(PLAZO_US, || cola.usado().is_some() || cola.rota()) || cola.rota() {
            self.muda = true;
            return Err(Fallo::plazo(&format!("la cola {} de la gráfica virtio", numero)));
        }
        cola.callar();
        Ok(())
    }
}
