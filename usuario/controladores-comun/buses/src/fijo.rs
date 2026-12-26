//! El controlador de un chip cuyos buses son siempre los mismos: se ofrecen al
//! arrancar y no aparece ni se va ninguno.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::Fallo;
use controlador::buses::acpi::AparatoAcpi;
use controlador::buses::i2c::BusI2c;
use controlador::buses::spi::BusSpi;
use controlador::familias::buses::{CambioBus, ControladorBuses, Ofrecido};
use controlador::familias::{Comun, Reanudacion};

use crate::Estado;

/// Un bus que se ofrece.
#[derive(Clone)]
pub enum Cosa {
    I2c(Arc<dyn BusI2c>),
    Spi(Arc<dyn BusSpi>),
}

/// Lo propio de cada chip.
pub trait Chip: Send + 'static {
    fn describir(&self) -> String;
    /// Espera a lo que esté en curso y deja al chip quieto. El estado ya está
    /// marcado como suspendido: nada nuevo empieza.
    fn suspender(&mut self) -> Vec<String>;
    /// Vuelve a poner el chip como estaba.
    fn reanudar(&mut self) -> Result<Vec<String>, Fallo>;
    /// Al soltar el controlador, si el aparato sigue ahí.
    fn soltar(&mut self) {}
    fn atender(&mut self, _numero: u32) {}
    fn acpi(&self) -> Option<&dyn AparatoAcpi> {
        None
    }
    fn recuperar(&mut self) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("recuperar el controlador del bus"))
    }
}

pub struct ModuloFijo<C: Chip> {
    chip: C,
    buses: Vec<(String, Cosa)>,
    estado: Arc<Estado>,
}

impl<C: Chip> ModuloFijo<C> {
    pub fn nuevo(chip: C, buses: Vec<(String, Cosa)>, estado: Arc<Estado>) -> ModuloFijo<C> {
        ModuloFijo { chip, buses, estado }
    }
}

impl<C: Chip> Drop for ModuloFijo<C> {
    fn drop(&mut self) {
        let ausente = self.estado.ausente();
        self.estado.suspender(true);
        if !ausente {
            self.chip.soltar();
        }
    }
}

impl<C: Chip> Comun for ModuloFijo<C> {
    fn describir(&self) -> String {
        self.chip.describir()
    }

    fn diario(&self) -> Vec<String> {
        self.estado.diario()
    }

    fn ausente(&self) -> bool {
        self.estado.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        self.estado.suspender(true);
        self.chip.suspender()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let notas = self.chip.reanudar()?;
        self.estado.suspender(false);
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl<C: Chip> ControladorBuses for ModuloFijo<C> {
    fn ofrecer(&mut self) -> Vec<(String, Ofrecido)> {
        self.buses
            .iter()
            .map(|(lugar, cosa)| {
                let ofrecido = match cosa.clone() {
                    Cosa::I2c(b) => Ofrecido::I2c(b),
                    Cosa::Spi(b) => Ofrecido::Spi(b),
                };
                (lugar.clone(), ofrecido)
            })
            .collect()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<CambioBus> {
        self.chip.atender(numero);
        Vec::new()
    }

    fn acpi(&self) -> Option<&dyn AparatoAcpi> {
        self.chip.acpi()
    }

    fn recuperar(&mut self) -> Result<(), Fallo> {
        self.chip.recuperar()
    }
}
