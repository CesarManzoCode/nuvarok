//! Los registros del chipset que no están en un BAR, para el controlador de una
//! función PCI que los necesita: los SMBus de la familia PIIX4. Se concede lo que
//! esos controladores usan y nada más.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::Cliente as Administrador;
use biblioteca as nv;
use controlador::buses::acpi::PuertosEs;
use controlador::buses::concesion::Concesion;
use controlador::remoto::acpi::Puertos;
use controlador::{Causa, Con, Fallo};
use nv::sinc::Mutex;
use nv::{Memoria, Recurso};

use crate::{RECURSO_MEMORIA, RECURSO_PUERTOS};

/// El bus con que el catálogo dice que un controlador necesita la concesión.
pub(crate) const BUS: &str = "pci-puertos";

/// Índice y dato de los registros de energía del FCH de AMD.
const FCH_INDICE: (u16, u16) = (0xcd6, 2);
/// Los registros de un SMBus de esta familia, desde su base.
const SMBUS: u16 = 9;
/// La misma ventana de energía del FCH, en memoria.
const FCH_MEMORIA: (u64, u64) = (0xfed8_0000, 0x1000);
/// Por debajo están los puertos fijos de una PC.
const PRIMERA_BASE: u16 = 0x400;
/// La configuración PCI por puertos.
const CONFIGURACION_PCI: core::ops::Range<u32> = 0xcf8..0xd00;

/// Lo que comparten todos los que reciben una concesión.
pub(crate) struct Concesionario {
    puertos: Option<Recurso>,
    memoria: Option<Recurso>,
    administrador: Administrador,
    /// Rangos habilitados y cuántos los usan: el núcleo no lleva la cuenta.
    habilitados: Mutex<Vec<(u16, u16, u32)>>,
}

impl Concesionario {
    pub fn nuevo(recursos: &mut Vec<(String, Recurso)>, administrador: Administrador) -> Arc<Concesionario> {
        // Las de memoria y puertos las usa también `plataforma`: se copian, y se
        // toman solo si no se dejan copiar.
        let copia = recursos.iter().find(|(n, _)| n == RECURSO_MEMORIA).and_then(|(_, r)| r.duplicar_igual().ok());
        let copia_puertos = recursos.iter().find(|(n, _)| n == RECURSO_PUERTOS).and_then(|(_, r)| r.duplicar_igual().ok());
        let mut sacar = |nombre: &str| recursos.iter().position(|(n, _)| n == nombre).map(|i| recursos.swap_remove(i).1);
        let puertos = copia_puertos.map(Recurso::desde_manija).or_else(|| sacar(RECURSO_PUERTOS));
        let memoria = copia.map(Recurso::desde_manija).or_else(|| sacar(RECURSO_MEMORIA));
        Arc::new(Concesionario { puertos, memoria, administrador, habilitados: Mutex::new(Vec::new()) })
    }
}

/// La puerta de un controlador al concesionario.
pub(crate) struct Puerta(pub Arc<Concesionario>);

/// Un rango en uso; al soltarse el último se deshabilita.
struct Uso {
    de: Arc<Concesionario>,
    base: u16,
    cantidad: u16,
}

impl Drop for Uso {
    fn drop(&mut self) {
        let mut habilitados = self.de.habilitados.tomar();
        let Some(i) = habilitados.iter().position(|(b, c, _)| (*b, *c) == (self.base, self.cantidad)) else { return };
        habilitados[i].2 = habilitados[i].2.saturating_sub(1);
        if habilitados[i].2 == 0 {
            habilitados.swap_remove(i);
            if let Some(r) = &self.de.puertos {
                let _ = r.puertos_es(self.base, u32::from(self.cantidad), false);
            }
        }
    }
}

fn negado(que: String) -> Fallo {
    Fallo::nuevo(Causa::Rechazado, format!("{}: no es de lo que se concede a un controlador del chipset", que))
}

impl Concesion for Puerta {
    fn puertos(&self, base: u16, cantidad: u16) -> Result<Box<dyn PuertosEs>, Fallo> {
        let fin = u32::from(base) + u32::from(cantidad);
        let de_smbus = cantidad == SMBUS
            && base >= PRIMERA_BASE
            && fin <= 0x1_0000
            && (fin <= CONFIGURACION_PCI.start || u32::from(base) >= CONFIGURACION_PCI.end);
        if (base, cantidad) != FCH_INDICE && !de_smbus {
            return Err(negado(format!("{} puertos desde {:#x}", cantidad, base)));
        }
        let recurso = self.0.puertos.as_ref().ok_or_else(|| Fallo::no_soportado("conceder puertos sin su recurso"))?;
        let mut habilitados = self.0.habilitados.tomar();
        match habilitados.iter_mut().find(|(b, c, _)| (*b, *c) == (base, cantidad)) {
            Some(h) => h.2 = h.2.saturating_add(1),
            None => {
                recurso.puertos_es(base, u32::from(cantidad), true).con("PuertosEs")?;
                habilitados.push((base, cantidad, 1));
            }
        }
        let uso = Uso { de: Arc::clone(&self.0), base, cantidad };
        // SEGURIDAD: quedaron habilitados y `uso` los mantiene así.
        Ok(Box::new(unsafe { Puertos::habilitados(base, cantidad, Box::new(uso)) }))
    }

    fn memoria(&self, base: u64, largo: u64) -> Result<Memoria, Fallo> {
        if (base, largo) != FCH_MEMORIA {
            return Err(negado(format!("{:#x} bytes de memoria desde {:#x}", largo, base)));
        }
        let recurso = self.0.memoria.as_ref().ok_or_else(|| Fallo::no_soportado("conceder memoria sin su recurso"))?;
        Memoria::fisica(recurso, base, largo).con("MemoriaFisica")
    }

    fn hay_pci(&self, fabricante: u16, aparato: u16) -> Result<bool, Fallo> {
        let (lista, _) = self.0.administrador.listar().con("administrador: LISTAR")?;
        Ok(lista.iter().any(|e| e.es_pci() && (e.fabricante, e.aparato) == (fabricante, aparato)))
    }
}
