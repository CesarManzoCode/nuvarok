//! Llaves de seguridad FIDO: el transporte CTAPHID sobre los reportes HID. Lo
//! que va dentro (CTAP1 y CTAP2) lo arma `fido2` en el programa.
//!
//! Declaración: `docs/declaraciones/ctl-periferico-fido.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod hid;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::periferico::{CambioPeriferico, ControladorPeriferico, Funcion, InfoFido, LlaveFido, Periferico};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};

use crate::hid::{LLEGO, Llave, RETIRO};

/// Cualquier llave: la interfaz HID cuya colección es de la página de FIDO.
const REGLAS: [Regla; 1] = [Regla::usb_hid_fido()];

controlador::modulo! {
    nombre: "ctl-periferico-fido",
    familia: Periferico,
    reglas: &REGLAS,
    firmware: &[],
    iniciar: iniciar,
}

struct Controlador {
    nombre: String,
    llave: Arc<Llave>,
    diario: Diario,
}

impl Comun for Controlador {
    fn describir(&self) -> String {
        let i: InfoFido = self.llave.info();
        format!("{}: llave FIDO {} (CTAPHID {}, firmware {}.{}.{})", self.nombre, i.nombre, i.protocolo, i.version.0, i.version.1, i.version.2)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.llave.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        self.llave.suspender()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.llave.reanudar()?;
        Ok(Reanudacion::default())
    }
}

impl ControladorPeriferico for Controlador {
    fn funciones(&mut self) -> Vec<(String, Funcion)> {
        alloc::vec![(String::from("0"), Funcion::Fido(Arc::clone(&self.llave) as Arc<dyn LlaveFido>))]
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<CambioPeriferico> {
        match numero {
            LLEGO => self.llave.llego(paquete.datos[0]),
            RETIRO => self.llave.retirar(),
            _ => {}
        }
        Vec::new()
    }
}

impl Drop for Controlador {
    fn drop(&mut self) {
        self.llave.retirar();
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPeriferico>, Fallo> {
    let Contexto { nombre, aparato, avisos, mut diario, .. } = contexto;
    let llave = Llave::nueva(aparato.usb()?, avisos, &mut diario)?;
    Ok(Box::new(Controlador { nombre, llave: Arc::new(llave), diario }))
}
