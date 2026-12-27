//! El socket virtio entre la máquina virtual y su anfitrión (virtio 1.3, 5.10).
//! Nuvarok no tiene familia de sockets de máquina virtual: el huésped escucha en
//! un puerto y la conexión del anfitrión se ofrece como un puerto serie.

#![no_std]
#![no_main]

extern crate alloc;

mod enchufe;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::sinc::Mutex;
use controlador::familias::buses::{Buses, CambioBus, ControladorBuses, Ofrecido};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};

use enchufe::{Enchufe, PUERTO, Puerto};

const VIRTIO_SOCKET: u32 = 19;

controlador::modulo! {
    nombre: "ctl-buses-virtio-vsock",
    familia: Buses,
    reglas: &[Regla::virtio(VIRTIO_SOCKET)],
    firmware: &[],
    iniciar: iniciar,
}

struct Modulo {
    enchufe: Arc<Mutex<Enchufe>>,
    ofrecido: bool,
    diario: Diario,
}

impl Drop for Modulo {
    fn drop(&mut self) {
        if let Err(f) = self.enchufe.tomar().detener() {
            self.diario.avisar(format!("no se pudo detener el socket virtio: {}", f));
        }
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        self.enchufe.tomar().describir()
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.enchufe.tomar().ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        if let Err(f) = self.enchufe.tomar().detener() {
            self.diario.avisar(format!("no se pudo detener el socket virtio: {}", f));
        }
        alloc::vec![String::from("socket virtio quieto, sin conexión")]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.enchufe.tomar().arrancar()?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorBuses for Modulo {
    fn ofrecer(&mut self) -> Vec<(String, Ofrecido)> {
        if self.ofrecido {
            return Vec::new();
        }
        self.ofrecido = true;
        let puerto = Puerto(Arc::clone(&self.enchufe));
        alloc::vec![(format!("vsock{}", PUERTO), Ofrecido::Serie(Box::new(puerto)))]
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<CambioBus> {
        if let Err(f) = self.enchufe.tomar().atender(numero) {
            self.diario.avisar(format!("el socket virtio falló: {}", f));
        }
        Vec::new()
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let enchufe = Enchufe::nuevo(aparato.virtio()?, avisos)?;
    Ok(Box::new(Modulo { enchufe: Arc::new(Mutex::new(enchufe)), ofrecido: false, diario }))
}
