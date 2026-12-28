//! La consola virtio (virtio 1.3, 5.3): sus puertos se ofrecen como puertos
//! serie, el 0 siempre y los demás cuando el anfitrión los anuncia por las colas
//! de control (`MULTIPORT`). El puerto del agente de SPICE se ofrece como
//! servicio del anfitrión (`spice`).

#![no_std]
#![no_main]

extern crate alloc;

mod puertos;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use controlador::familias::buses::{Buses, CambioBus, ControladorBuses, Ofrecido};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use biblioteca::interfaz::Paquete;
use biblioteca::sinc::Mutex;

use puertos::{Cambio, Consola, Puerto, Spice};

const VIRTIO_CONSOLA: u32 = 3;

controlador::modulo! {
    nombre: "ctl-buses-virtio-console",
    familia: Buses,
    reglas: &[Regla::virtio(VIRTIO_CONSOLA)],
    firmware: &[],
    iniciar: iniciar,
}

struct Modulo {
    consola: Arc<Mutex<Consola>>,
    diario: Diario,
}

impl Modulo {
    fn ofrecer_puerto(&self, id: usize) -> (String, Ofrecido) {
        let puerto = Puerto::nuevo(Arc::clone(&self.consola), id);
        let que = if self.consola.tomar().es_spice(id) {
            Ofrecido::Anfitrion(Box::new(Spice(puerto)))
        } else {
            Ofrecido::Serie(Box::new(puerto))
        };
        (format!("puerto{}", id), que)
    }
}

impl Drop for Modulo {
    fn drop(&mut self) {
        // Lo ofrecido puede seguir en manos de otro: el aparato se deja quieto ya.
        if let Err(f) = self.consola.tomar().detener() {
            self.diario.avisar(format!("no se pudo detener la consola virtio: {}", f));
        }
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        self.consola.tomar().describir()
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.consola.tomar().ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        if let Err(f) = self.consola.tomar().detener() {
            self.diario.avisar(format!("no se pudo detener la consola virtio: {}", f));
        }
        alloc::vec![String::from("consola virtio quieta")]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.consola.tomar().arrancar()?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorBuses for Modulo {
    fn ofrecer(&mut self) -> Vec<(String, Ofrecido)> {
        let nuevos = self.consola.tomar().por_ofrecer();
        nuevos.into_iter().map(|id| self.ofrecer_puerto(id)).collect()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<CambioBus> {
        let cambios = match self.consola.tomar().atender(numero) {
            Ok(c) => c,
            Err(f) => {
                self.diario.avisar(format!("la consola virtio falló: {}", f));
                return Vec::new();
            }
        };
        cambios
            .into_iter()
            .map(|c| match c {
                Cambio::Nuevo(id) => {
                    let (lugar, que) = self.ofrecer_puerto(id);
                    CambioBus::Nuevo { lugar, que }
                }
                Cambio::Retirado(id) => CambioBus::Retirado { lugar: format!("puerto{}", id) },
            })
            .collect()
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let consola = Consola::nueva(aparato.virtio()?, avisos)?;
    Ok(Box::new(Modulo { consola: Arc::new(Mutex::new(consola)), diario }))
}
