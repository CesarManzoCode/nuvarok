//! Las líneas GPIO de los controladores del servicio: para los aparatos que las
//! nombran en el ACPI, para el AML y para las interrupciones que arma el núcleo.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::Error;
use biblioteca::sinc::Mutex;
use controlador::Fallo;
use controlador::buses::gpio::{Gpio, LineaGpio};
use controlador::remoto::acpi::FuenteGpio;

pub(crate) type LineaComun = Arc<Mutex<Box<dyn LineaGpio>>>;

/// Un controlador con las líneas que tomó el servicio. El AML lee con frecuencia la
/// misma línea que interrumpe (la tapa en su `_AEI`): las dos partes usan una sola.
pub(crate) struct Tomadas {
    pub gpio: Arc<dyn Gpio>,
    lineas: Mutex<Vec<(u32, LineaComun)>>,
}

impl Tomadas {
    /// La línea, y si se acaba de tomar.
    pub fn linea(&self, numero: u32) -> Result<(LineaComun, bool), Fallo> {
        let mut lineas = self.lineas.tomar();
        if let Some((_, l)) = lineas.iter().find(|(n, _)| *n == numero) {
            return Ok((Arc::clone(l), false));
        }
        let nueva = Arc::new(Mutex::new(self.gpio.tomar(numero)?));
        lineas.push((numero, Arc::clone(&nueva)));
        Ok((nueva, true))
    }

    /// Quien la usaba ya la soltó: se devuelve si nadie más la tiene.
    pub fn devolver(&self, numero: u32) {
        self.lineas.tomar().retain(|(n, l)| *n != numero || Arc::strong_count(l) > 1);
    }
}

#[derive(Default)]
pub struct Lineas {
    /// Controlador, su ruta en el ACPI (`remoto::acpi::normal`) y sus líneas.
    lista: Mutex<Vec<(u32, String, Arc<Tomadas>)>>,
}

impl Lineas {
    pub(crate) fn poner(&self, controlador: u32, ruta: &str, gpio: Arc<dyn Gpio>) -> Arc<Tomadas> {
        let t = Arc::new(Tomadas { gpio, lineas: Mutex::new(Vec::new()) });
        self.lista.tomar().push((controlador, String::from(ruta), Arc::clone(&t)));
        t
    }

    pub(crate) fn quitar(&self, controlador: u32) {
        self.lista.tomar().retain(|(c, _, _)| *c != controlador);
    }
}

impl FuenteGpio for Lineas {
    fn tomar(&self, controladores: &[String], linea: u32) -> Result<Box<dyn LineaGpio>, Fallo> {
        let hallado = {
            let lista = self.lista.tomar();
            controladores.iter().find_map(|c| lista.iter().find(|(_, r, _)| r == c)).map(|(_, _, t)| Arc::clone(t))
        };
        match hallado {
            Some(t) => t.gpio.tomar(linea),
            // Puede estar por arrancar: quien la pide lo intenta otra vez.
            None => Err(Fallo::sistema(
                &format!("nadie maneja todavía las líneas de {}", controladores.first().map_or("?", String::as_str)),
                Error::DebeEsperar,
            )),
        }
    }
}
