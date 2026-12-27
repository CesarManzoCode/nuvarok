//! La fuente de entropía virtio (virtio 1.3, 5.4): cada tanto se le piden bytes y
//! se mezclan en el generador del núcleo.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use comun_virtio::{Cola, Trozo, negociar};
use controlador::avisos::Avisos;
use controlador::buses::virtio::AparatoVirtio;
use controlador::familias::buses::{Buses, CambioBus, ControladorBuses, Ofrecido};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma};
use controlador::{Con, Contexto, Fallo, Regla};
use nv::interfaz::{Paquete, modo_espera, senales};
use nv::manija::Temporizador;
use nv::tiempo::{Duracion, plazo_en};

const VIRTIO_ENTROPIA: u32 = 4;

controlador::modulo! {
    nombre: "ctl-buses-virtio-rng",
    familia: Buses,
    reglas: &[Regla::virtio(VIRTIO_ENTROPIA)],
    firmware: &[],
    iniciar: iniciar,
}

const BYTES: usize = 64;
/// Cada cuánto se vuelve a pedir.
const CADA_S: u64 = 60;
const AVISO_COLA: u32 = 1;
const AVISO_RELOJ: u32 = 2;

struct Marcha {
    cola: Cola,
    memoria: Coherente,
    pedido: bool,
}

struct Modulo {
    aparato: Box<dyn AparatoVirtio>,
    dma: Dma,
    avisos: Avisos,
    reloj: Temporizador,
    marcha: Option<Marcha>,
    recibidos: u64,
    diario: Diario,
}

impl Modulo {
    fn arrancar(&mut self) -> Result<(), Fallo> {
        let aparato = &*self.aparato;
        let rasgos = negociar(aparato, 0, 0)?;
        self.marcha = None;
        let cola = Cola::crear(aparato, &self.dma, 0, rasgos, 4)?;
        cola.activar(aparato, &self.avisos, AVISO_COLA)?;
        aparato.listo()?;
        let memoria = self.dma.coherente(BYTES)?;
        self.marcha = Some(Marcha { cola, memoria, pedido: false });
        self.pedir()
    }

    fn pedir(&mut self) -> Result<(), Fallo> {
        let Some(m) = &mut self.marcha else { return Ok(()) };
        if !m.pedido {
            m.cola.poner(&[Trozo { bus: m.memoria.bus(), largo: BYTES as u32, escribe: true }], 0)?;
            m.cola.avisar_si_hace_falta(&*self.aparato);
            m.pedido = true;
        }
        self.reloj.armar(plazo_en(Duracion::desde_s(CADA_S)), 1_000_000_000).con("TemporizadorArmar")
    }

    fn recoger(&mut self) {
        let Some(m) = &mut self.marcha else { return };
        loop {
            let Some(u) = m.cola.usado() else {
                if m.cola.pedir_avisos() {
                    continue;
                }
                return;
            };
            m.pedido = false;
            let mut bytes = [0u8; BYTES];
            let largo = (u.largo as usize).min(BYTES);
            m.memoria.copiar_de(0, &mut bytes[..largo]);
            m.memoria.poner_cero(0, BYTES);
            match nv::llamada::azar_agregar(&bytes[..largo]) {
                Ok(()) => self.recibidos = self.recibidos.saturating_add(largo as u64),
                Err(e) => self.diario.avisar(format!("no se pudo agregar la entropía: {} ({:?})", e.nombre(), e)),
            }
            bytes.fill(0);
        }
    }
}

impl Drop for Modulo {
    fn drop(&mut self) {
        if let Err(f) = self.aparato.reiniciar() {
            self.diario.avisar(format!("no se pudo reiniciar la fuente de entropía: {}", f));
        }
        self.marcha = None;
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        format!("entropía virtio: {} bytes recibidos", self.recibidos)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        let _ = self.reloj.cancelar();
        if let Err(f) = self.aparato.reiniciar() {
            self.diario.avisar(format!("no se pudo detener la fuente de entropía: {}", f));
        }
        self.marcha = None;
        alloc::vec![String::from("fuente de entropía virtio quieta")]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.arrancar()?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorBuses for Modulo {
    fn ofrecer(&mut self) -> Vec<(String, Ofrecido)> {
        Vec::new()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<CambioBus> {
        self.recoger();
        if numero == AVISO_RELOJ {
            if let Err(f) = self.pedir() {
                self.diario.avisar(format!("no se pudo pedir entropía: {}", f));
            }
        } else if let Err(f) = self.aparato.confirmar(0) {
            self.diario.avisar(format!("no se pudo confirmar la interrupción: {}", f));
        }
        Vec::new()
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let aparato = aparato.virtio()?;
    let dma = aparato.dma()?;
    let reloj = Temporizador::crear().con("TemporizadorCrear")?;
    avisos.observar(AVISO_RELOJ, reloj.manija(), senales::VENCIDO, modo_espera::ACTIVIDAD)?;
    let mut modulo = Modulo { aparato, dma, avisos, reloj, marcha: None, recibidos: 0, diario };
    modulo.arrancar()?;
    Ok(Box::new(modulo))
}
