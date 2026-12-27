//! El Bluetooth de las Toshiba: aparato `TOS6205` del ACPI. `BTST` da el
//! interruptor y el estado; encender es `AUSB` y `BTPO`, apagar `BTPF` y `DUSB`.
//! I-116.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::acpi::AparatoAcpi;
use controlador::familias::plataforma::{Clase, ControladorPlataforma, Lectura, Orden, Respuesta, Suceso};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo};
use marcas::{Equipo, Partes, metodo, no_admite};

const INTERRUPTOR: u64 = 0x01;
const CONECTADO: u64 = 0x40;
const ENCENDIDO: u64 = 0x80;

struct Bluetooth {
    acpi: Box<dyn AparatoAcpi>,
    partes: Partes<()>,
}

impl Bluetooth {
    fn estado(&self) -> Result<u64, Fallo> {
        metodo(self.acpi.as_ref(), "BTST", &[])
    }
}

impl Equipo for Bluetooth {
    type Clave = ();

    fn partes(&self) -> &Partes<()> {
        &self.partes
    }

    fn describir(&self) -> String {
        format!("Bluetooth de Toshiba en {}\n", self.acpi.ruta())
    }

    fn leer(&mut self, _clave: ()) -> Result<Lectura, Fallo> {
        let e = self.estado()?;
        Ok(Lectura::Interruptor(e & CONECTADO != 0 && e & ENCENDIDO != 0))
    }

    fn ordenar(&mut self, _clave: (), orden: &Orden) -> Result<Respuesta, Fallo> {
        let Orden::Interruptor(si) = orden else { return Err(no_admite()) };
        if self.estado()? & INTERRUPTOR == 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, "el interruptor físico de las radios está apagado"));
        }
        for paso in if *si { ["AUSB", "BTPO"] } else { ["BTPF", "DUSB"] } {
            self.acpi.evaluar(paso, &[])?;
        }
        Ok(Respuesta::Hecho)
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete, _diario: &mut Diario) -> Vec<Suceso> {
        Vec::new()
    }

    fn despertar(&mut self, _diario: &mut Diario) -> Result<(), Fallo> {
        Ok(())
    }
}

pub fn iniciar(acpi: Box<dyn AparatoAcpi>, diario: Diario) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    // Algunas tablas declaran uno que no existe.
    if metodo(acpi.as_ref(), "_STA", &[])? == 0 {
        return Err(Fallo::no_soportado("el equipo dice no tener este Bluetooth"));
    }
    let mut b = Bluetooth { acpi, partes: Partes::default() };
    b.partes.agregar(Clase::Interruptor, "bluetooth", ());
    marcas::controlador(b, diario)
}
