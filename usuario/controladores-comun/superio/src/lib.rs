//! Lo común de los Super I/O: cómo se encuentran, qué puertos se conceden a
//! quien maneja uno, qué regiones se reserva el firmware y el controlador de
//! plataforma que comparten los tres módulos (`monitor`).
//!
//! La búsqueda la hace el servicio, una vez y desde un solo hilo (`buscar`):
//! así las secuencias de entrada de dos fabricantes nunca se mezclan. Cada chip
//! hallado se publica con su texto (`superio-nuvoton`, `-ite`, `-fintek`) como
//! `acpi-concedido`, con las tablas DSDT y SSDT y una concesión de sus puertos
//! y de nada más.

#![no_std]

extern crate alloc;

pub mod config;
pub mod monitor;
pub mod regiones;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Recurso;
use controlador::buses::acpi::PuertosEs;
use controlador::buses::concesion::Concesion;
use controlador::remoto::acpi::Puertos;
use controlador::{Causa, Con, Fallo};

pub use config::{Config, Marca};

/// Los dos puertos donde puede estar la configuración de un Super I/O.
pub const PUERTOS_CONFIG: [u16; 2] = [0x2e, 0x4e];
/// El bloque del monitor empieza aquí dentro de su ventana de 8 puertos, con el
/// índice y detrás el dato.
pub const DESPLAZAMIENTO_HWM: u16 = 5;

/// Un chip hallado.
#[derive(Clone, Debug)]
pub struct Chip {
    pub marca: Marca,
    /// 0x2E o 0x4E.
    pub puerto: u16,
    pub id: u16,
    pub revision: u8,
    /// La base de su monitor, si su dispositivo lógico está puesto.
    pub monitor: Option<u16>,
}

/// Lo que se publica de un chip.
pub struct Hallazgo {
    pub texto: &'static str,
    pub chip: Chip,
    pub concesion: Box<dyn Concesion>,
}

/// Concede los puertos de un chip y nada más.
pub struct DeChip {
    recurso: Recurso,
    permitidos: Vec<(u16, u16)>,
}

struct Uso {
    recurso: Recurso,
    base: u16,
    cantidad: u16,
}

impl Drop for Uso {
    fn drop(&mut self) {
        let _ = self.recurso.puertos_es(self.base, u32::from(self.cantidad), false);
    }
}

fn habilitar(recurso: &Recurso, base: u16, cantidad: u16) -> Result<Box<dyn PuertosEs>, Fallo> {
    let copia = Recurso::desde_manija(recurso.duplicar_igual().con("ManijaDuplicar de los puertos")?);
    copia.puertos_es(base, u32::from(cantidad), true).con("PuertosEs")?;
    let uso = Uso { recurso: copia, base, cantidad };
    // SEGURIDAD: quedaron habilitados y `uso` los mantiene así.
    Ok(Box::new(unsafe { Puertos::habilitados(base, cantidad, Box::new(uso)) }))
}

impl Concesion for DeChip {
    fn puertos(&self, base: u16, cantidad: u16) -> Result<Box<dyn PuertosEs>, Fallo> {
        if !self.permitidos.contains(&(base, cantidad)) {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("{} puertos desde {:#x}: no son de este Super I/O", cantidad, base)));
        }
        habilitar(&self.recurso, base, cantidad)
    }

    fn memoria(&self, base: u64, largo: u64) -> Result<biblioteca::Memoria, Fallo> {
        Err(Fallo::nuevo(Causa::Rechazado, format!("{:#x} bytes en {:#x}: un Super I/O no tiene memoria concedida", largo, base)))
    }
}

/// Busca en los dos puertos. Devuelve los chips y lo que no se pudo mirar.
pub fn buscar(recurso: &Recurso, notas: &mut Vec<String>) -> Vec<Hallazgo> {
    let mut hallados = Vec::new();
    for puerto in PUERTOS_CONFIG {
        let chip = match habilitar(recurso, puerto, 2).and_then(|p| config::identificar(p, puerto)) {
            Ok(Some(c)) => c,
            Ok(None) => continue,
            Err(f) => {
                notas.push(format!("Super I/O en {:#x}: {}", puerto, f));
                continue;
            }
        };
        let mut permitidos = alloc::vec![(puerto, 2u16)];
        if let Some(base) = chip.monitor {
            permitidos.push((base.saturating_add(DESPLAZAMIENTO_HWM), 2));
        }
        let Ok(copia) = recurso.duplicar_igual().map(Recurso::desde_manija) else {
            notas.push(format!("Super I/O en {:#x}: no se pudo duplicar el recurso de puertos", puerto));
            continue;
        };
        let texto = match chip.marca {
            Marca::Nuvoton => "superio-nuvoton",
            Marca::Ite => "superio-ite",
            Marca::Fintek => "superio-fintek",
        };
        hallados.push(Hallazgo { texto, chip, concesion: Box::new(DeChip { recurso: copia, permitidos }) });
    }
    hallados
}
