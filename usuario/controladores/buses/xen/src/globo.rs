//! El globo de Xen: se le presta lo que va de `memory/static-max` a
//! `memory/target`, en bloques de 1 MiB, y se pide de vuelta cuando sube.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::{Con, Fallo};
use nv::manija::Memoria;

use crate::almacen::Almacen;

pub const OBJETIVO: &str = "memory/target";
const MAXIMO: &str = "memory/static-max";
pub const MARCA: &str = "globo";
const PAGINAS_POR_BLOQUE: u64 = 256;
const BLOQUE: u64 = PAGINAS_POR_BLOQUE * 4096;

#[derive(Default)]
pub struct Prestamo {
    /// El número que dio el núcleo y la memoria, que no se toca mientras tanto.
    bloques: Vec<(u64, Memoria)>,
}

/// Una clave de XenStore en KiB.
fn leer_kib(almacen: &mut Almacen, clave: &str) -> Result<Option<u64>, Fallo> {
    match almacen.leer(clave)?.as_deref() {
        None | Some("") => Ok(None),
        Some(v) => match v.trim().parse() {
            Ok(n) => Ok(Some(n)),
            Err(_) => Err(Fallo::protocolo(&format!("«{}» de Xen no es un número: «{}»", clave, v))),
        },
    }
}

impl Prestamo {
    pub fn describir(&self) -> String {
        format!("{} MiB prestados", self.bloques.len())
    }

    /// Cuántos bloques quiere Xen que estén prestados.
    fn pedidos(almacen: &mut Almacen) -> Result<Option<u64>, Fallo> {
        let (Some(objetivo), Some(maximo)) = (leer_kib(almacen, OBJETIVO)?, leer_kib(almacen, MAXIMO)?) else {
            return Ok(None);
        };
        Ok(Some(maximo.saturating_sub(objetivo) / (BLOQUE / 1024)))
    }

    pub fn ajustar(&mut self, almacen: &mut Almacen) -> Result<(), Fallo> {
        let Some(pedidos) = Self::pedidos(almacen)? else { return Ok(()) };
        while (self.bloques.len() as u64) > pedidos {
            let Some((id, memoria)) = self.bloques.pop() else { break };
            if let Err(e) = nv::anfitrion::xen_recuperar(id) {
                self.bloques.push((id, memoria));
                return Err(e).con("Anfitrion (recuperar memoria de Xen)");
            }
        }
        while (self.bloques.len() as u64) < pedidos {
            // Al huésped le quedan libres 1/16 de su memoria o 256 MiB, lo mayor.
            let (total, libre) = nv::anfitrion::memoria().con("Anfitrion (memoria)")?;
            if libre.saturating_sub((total / 16).max(256 << 20)) < BLOQUE {
                break;
            }
            let memoria = Memoria::crear(BLOQUE).con("MemoriaCrear para el globo")?;
            let id = nv::anfitrion::xen_prestar(&memoria).con("Anfitrion (prestar memoria a Xen)")?;
            self.bloques.push((id, memoria));
        }
        Ok(())
    }
}
