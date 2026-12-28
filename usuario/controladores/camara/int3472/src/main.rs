//! La energía, el reloj y la luz de los sensores de cámara de los portátiles
//! con procesador de imagen de Intel: el aparato `INT3472` del ACPI, que es un
//! juego de líneas GPIO (`discreta`) o un regulador TPS68470 por I²C.

#![no_std]
#![no_main]

extern crate alloc;

mod discreta;
mod tps68470;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use controlador::buses::acpi::{AparatoAcpi, Valor};
use controlador::familias::camara::{Camara, ControladorCamara, EnergiaSensor};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::smbios::Equipo;
use controlador::{AparatoModulo, Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-camara-int3472",
    familia: Camara,
    reglas: &[Regla::acpi("INT3472")],
    firmware: &[],
    iniciar: iniciar,
}

/// Qué clase de energía es (`control_logic_type` de `CLDB`).
const DISCRETA: u8 = 1;
const TPS68470: u8 = 2;

fn cldb(acpi: &dyn AparatoAcpi) -> Result<Vec<u8>, Fallo> {
    match acpi.evaluar("CLDB", &[])? {
        Valor::Bytes(b) if b.len() >= 2 => Ok(b),
        v => Err(Fallo::protocolo(format!("CLDB no es la tabla que se espera: {v:?}"))),
    }
}

enum Forma {
    Discreta(discreta::Discreta),
    Tps(tps68470::Tps),
}

struct Energia {
    forma: Forma,
    ruta: String,
    diario: Diario,
    encendida: bool,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorCamara>, Fallo> {
    let Contexto { aparato, mut diario, .. } = contexto;
    let (forma, ruta) = match aparato {
        AparatoModulo::Acpi(a) => {
            let c = cldb(a.as_ref())?;
            if c[1] != DISCRETA {
                return Err(Fallo::no_soportado(&format!("un INT3472 de tipo {} sin I²C", c[1])));
            }
            let ruta = a.ruta();
            // El byte 14 dice cuál de los relojes de imagen es.
            let reloj = c.get(14).copied().unwrap_or(0);
            (Forma::Discreta(discreta::Discreta::abrir(a, reloj, &mut diario)?), ruta)
        }
        AparatoModulo::I2c(i) => {
            let acpi = i.acpi().ok_or_else(|| Fallo::protocolo("el INT3472 de I²C no tiene su aparato del ACPI"))?;
            let ruta = acpi.ruta();
            // Sin CLDB es una tabla hecha para ChromeOS, que lo maneja desde el AML.
            if !acpi.tiene("CLDB") {
                return Err(Fallo::no_soportado("un TPS68470 sin CLDB (tablas hechas para ChromeOS)"));
            }
            let c = cldb(acpi)?;
            if c[1] != TPS68470 {
                return Err(Fallo::no_soportado(&format!("un INT3472 de tipo {} en I²C", c[1])));
            }
            (Forma::Tps(tps68470::Tps::abrir(i, &mut diario)?), ruta)
        }
        _ => return Err(Fallo::no_soportado("un INT3472 en ese bus")),
    };
    Ok(Box::new(Energia { forma, ruta, diario, encendida: false }))
}

impl Comun for Energia {
    fn describir(&self) -> String {
        let forma = match &self.forma {
            Forma::Discreta(d) => d.describir(),
            Forma::Tps(t) => t.describir(),
        };
        format!("energía de sensor en {}, {}: {}", self.ruta, if self.encendida { "encendida" } else { "apagada" }, forma)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().iter().map(ToString::to_string).collect()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        if !self.encendida {
            return Vec::new();
        }
        self.apagar_todo();
        alloc::vec![String::from("sensor apagado")]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        // El regulador pierde su configuración al dormir.
        if let Forma::Tps(t) = &mut self.forma {
            t.preparar()?;
        }
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: Vec::new() })
    }
}

impl Energia {
    fn apagar_todo(&mut self) {
        let r = match &mut self.forma {
            Forma::Discreta(d) => d.apagar(),
            Forma::Tps(t) => t.apagar_todo(),
        };
        if let Err(f) = r {
            self.diario.avisar(format!("al apagar los sensores: {f}"));
        }
        self.encendida = false;
    }
}

impl ControladorCamara for Energia {
    fn como_energia(&mut self) -> Option<&mut dyn EnergiaSensor> {
        Some(self)
    }
}

impl EnergiaSensor for Energia {
    fn ruta(&self) -> String {
        self.ruta.clone()
    }

    fn encender(&mut self, hid: &str, reloj_hz: u32) -> Result<(), Fallo> {
        let r = match &mut self.forma {
            Forma::Discreta(d) => d.encender(reloj_hz),
            Forma::Tps(t) => t.encender(hid, reloj_hz),
        };
        match r {
            Ok(()) => {
                self.encendida = true;
                Ok(())
            }
            Err(f) => {
                self.diario.avisar(format!("no se pudo encender el sensor {hid}: {f}"));
                self.apagar(hid);
                Err(f)
            }
        }
    }

    fn apagar(&mut self, hid: &str) {
        let r = match &mut self.forma {
            Forma::Discreta(d) => d.apagar(),
            Forma::Tps(t) => t.apagar(hid),
        };
        if let Err(f) = r {
            self.diario.avisar(format!("al apagar el sensor {hid}: {f}"));
        }
        self.encendida = match &self.forma {
            Forma::Discreta(_) => false,
            Forma::Tps(t) => t.alguno(),
        };
    }

    fn equipo(&mut self, equipo: &Equipo) {
        if let Forma::Tps(t) = &mut self.forma
            && !t.placa(equipo)
        {
            self.diario.avisar(format!(
                "TPS68470 en una placa que no se conoce («{}», «{}», placa «{}»): no se le ponen voltajes a sus sensores",
                equipo.fabricante, equipo.producto, equipo.placa
            ));
        }
    }

    fn alimenta(&self, hid: &str) -> bool {
        match &self.forma {
            Forma::Discreta(_) => false,
            Forma::Tps(t) => t.alimenta(hid),
        }
    }

    fn luz(&mut self, si: bool) {
        if let Forma::Discreta(d) = &mut self.forma
            && let Err(f) = d.luz(si)
        {
            self.diario.avisar(format!("la luz de la cámara: {f}"));
        }
    }
}
