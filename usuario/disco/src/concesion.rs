//! Los puertos fijos de un canal IDE en modo compatible, que no están en ningún
//! BAR. Se conceden esos y ninguno más, a un módulo que el catálogo también tiene
//! como `pci-puertos` (`controlador::buses::concesion`).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::{Cliente as Administrador, EntradaAparato};
use biblioteca as nv;
use controlador::buses::acpi::PuertosEs;
use controlador::buses::concesion::{Concesion, PciConcedido};
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::almacenamiento::Almacenamiento;
use controlador::modulo::Familia;
use controlador::remoto::acpi::Puertos;
use controlador::{AparatoModulo, Causa, Con, Fallo, Identidad};
use nv::sinc::Mutex;
use nv::{Aparato, Memoria, Recurso};

const BUS: &str = "pci-puertos";
/// Clase y subclase de un controlador IDE.
const IDE: (u8, u8) = (0x01, 0x01);
/// Los registros de órdenes y el de control de cada canal.
const COMPATIBLE: [(u16, u16); 4] = [(0x1f0, 8), (0x3f6, 1), (0x170, 8), (0x376, 1)];

pub struct Concesionario {
    puertos: Recurso,
    administrador: Administrador,
    /// Cuántos usan cada rango de `COMPATIBLE`: el núcleo no lleva la cuenta.
    usos: Mutex<[u32; COMPATIBLE.len()]>,
}

impl Concesionario {
    pub fn nuevo(puertos: Recurso, administrador: Administrador) -> Arc<Concesionario> {
        Arc::new(Concesionario { puertos, administrador, usos: Mutex::new([0; COMPATIBLE.len()]) })
    }

    /// Si a esa función hay que darle los puertos.
    pub fn toca(catalogo: &Catalogo, e: &EntradaAparato) -> Result<bool, Fallo> {
        if (e.clase, e.subclase) != IDE {
            return Ok(false);
        }
        let id = Identidad::otro(BUS, &[&format!("{:04x}:{:04x}", e.fabricante, e.aparato)]);
        Ok(catalogo.candidatos(&id)?.iter().any(|c| c.familia == Almacenamiento::NOMBRE))
    }

    /// La función con quien le concede sus puertos, como la recibe el módulo.
    pub fn unir(self: Arc<Self>, aparato: Aparato) -> AparatoModulo {
        let conexion = PciConcedido { aparato, concesion: Box::new(Puerta(self)) };
        AparatoModulo::Otro { bus: String::from(BUS), conexion: Box::new(conexion) }
    }
}

struct Puerta(Arc<Concesionario>);

/// Un rango en uso; al soltarse el último se deshabilita.
struct Uso {
    de: Arc<Concesionario>,
    cual: usize,
}

impl Drop for Uso {
    fn drop(&mut self) {
        let mut usos = self.de.usos.tomar();
        usos[self.cual] = usos[self.cual].saturating_sub(1);
        if usos[self.cual] == 0 {
            let (base, cantidad) = COMPATIBLE[self.cual];
            let _ = self.de.puertos.puertos_es(base, u32::from(cantidad), false);
        }
    }
}

impl Concesion for Puerta {
    fn puertos(&self, base: u16, cantidad: u16) -> Result<Box<dyn PuertosEs>, Fallo> {
        let cual = COMPATIBLE.iter().position(|r| *r == (base, cantidad)).ok_or_else(|| {
            Fallo::nuevo(Causa::Rechazado, format!("{} puertos desde {:#x}: no son los de un canal IDE compatible", cantidad, base))
        })?;
        {
            let mut usos = self.0.usos.tomar();
            if usos[cual] == 0 {
                self.0.puertos.puertos_es(base, u32::from(cantidad), true).con("PuertosEs")?;
            }
            usos[cual] = usos[cual].saturating_add(1);
        }
        let uso = Uso { de: Arc::clone(&self.0), cual };
        // SEGURIDAD: quedaron habilitados y `uso` los mantiene así.
        Ok(Box::new(unsafe { Puertos::habilitados(base, cantidad, Box::new(uso)) }))
    }

    fn memoria(&self, base: u64, largo: u64) -> Result<Memoria, Fallo> {
        Err(Fallo::nuevo(Causa::Rechazado, format!("{:#x} bytes de memoria desde {:#x}: a un IDE no se le concede memoria", largo, base)))
    }

    fn hay_pci(&self, fabricante: u16, aparato: u16) -> Result<bool, Fallo> {
        let (lista, _): (Vec<EntradaAparato>, u64) = self.0.administrador.listar().con("administrador: LISTAR")?;
        Ok(lista.iter().any(|e| e.es_pci() && (e.fabricante, e.aparato) == (fabricante, aparato)))
    }
}
