//! Carpetas compartidas por virtio-fs (virtio 1.3, sección 5.11): la máquina
//! anfitriona atiende un sistema de archivos y esto le habla con el protocolo
//! FUSE por dos colas, la de órdenes urgentes y una de pedidos. Los datos, en
//! I-084. Declaración: `docs/declaraciones/ctl-integracion-virtio-fs.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod sesion;
mod sistema;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use controlador::familias::{Comun, Reanudacion};
use controlador::familias::integracion::{
    Carpeta, ControladorIntegracion, Integracion, Sistema, Suceso, nombre_valido,
};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};

use sesion::Fuse;
use sistema::SistemaFuse;

controlador::modulo! {
    nombre: "ctl-integracion-virtio-fs",
    familia: Integracion,
    reglas: &[Regla::virtio(26)],
    firmware: &[],
    iniciar: iniciar,
}

struct Carpetas {
    fuse: Arc<Mutex<Fuse>>,
    /// El nombre con que el anfitrión la comparte.
    nombre: String,
    diario: Diario,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorIntegracion>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let fuse = Fuse::abrir(aparato.virtio()?, avisos)?;
    // La etiqueta la elige quien administra el anfitrión.
    let nombre = if nombre_valido(fuse.etiqueta()) { String::from(fuse.etiqueta()) } else { String::from("virtiofs") };
    diario.anotar(format!("virtio-fs: carpeta «{}», FUSE 7.{}", nombre, fuse.menor()));
    Ok(Box::new(Carpetas { fuse: Arc::new(Mutex::new(fuse)), nombre, diario }))
}

impl Comun for Carpetas {
    fn describir(&self) -> String {
        self.fuse.tomar().describir()
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.fuse.tomar().perdido()
    }

    fn suspender(&mut self) -> Vec<String> {
        self.fuse.tomar().suspender()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.fuse.tomar().reanudar()?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorIntegracion for Carpetas {
    fn anfitrion(&self) -> String {
        String::from("virtio-fs")
    }

    fn atender(&mut self, numero: u32) -> Vec<Suceso> {
        self.fuse.tomar().confirmar(numero);
        Vec::new()
    }

    fn carpetas(&mut self) -> Result<Vec<Carpeta>, Fallo> {
        Ok(alloc::vec![Carpeta { nombre: self.nombre.clone(), solo_lectura: false }])
    }

    fn abrir_carpeta(&mut self, nombre: &str) -> Result<Sistema, Fallo> {
        if nombre != self.nombre {
            return Err(Fallo::ausente("esa carpeta"));
        }
        Ok(Box::new(SistemaFuse::nuevo(Arc::clone(&self.fuse))))
    }
}
