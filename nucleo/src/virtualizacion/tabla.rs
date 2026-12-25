//! Tabla de páginas anidada de una máquina: NPT en AMD, EPT en Intel.

use alloc::sync::Arc;

use comun::llamadas::{Cache, Error};

use super::activacion::Soporte;
use super::amd::npt;
use super::intel::ept;
use crate::memoria::{DirFisica, PAGINA};
use crate::tareas::Grupo;

pub enum TablaAnidada {
    Npt(npt::TablaAnidada),
    Ept(ept::TablaEpt),
}

impl TablaAnidada {
    /// Tabla vacía, cargada a `grupo`.
    pub fn nueva(soporte: Soporte, grupo: Arc<Grupo>) -> Result<TablaAnidada, Error> {
        Ok(match soporte {
            Soporte::Svm(_) => TablaAnidada::Npt(npt::TablaAnidada::nueva(grupo)?),
            Soporte::Vmx(s) => TablaAnidada::Ept(ept::TablaEpt::nueva(s, grupo)?),
        })
    }

    /// Lo que se carga en el procesador: N_CR3 en AMD, EPTP en Intel.
    pub fn raiz(&self) -> u64 {
        match self {
            TablaAnidada::Npt(t) => t.raiz().0,
            TablaAnidada::Ept(t) => t.eptp(),
        }
    }

    /// Primera dirección física del invitado que la tabla no cubre.
    pub fn limite(&self) -> u64 {
        match self {
            TablaAnidada::Npt(_) => npt::LIMITE_INVITADO,
            TablaAnidada::Ept(t) => t.limite(),
        }
    }

    /// Instala `paginas` (de 4 KiB, en orden) desde `gpa` con `permisos`
    /// (`mapeo::*`) y `cache`. Si falla, quita lo que puso; quien llama vacía
    /// los TLB antes de soltar las páginas.
    pub fn instalar(&mut self, gpa: u64, paginas: &[DirFisica], permisos: u32, cache: Cache) -> Result<(), Error> {
        let resultado = match self {
            TablaAnidada::Npt(t) => paginas
                .iter()
                .enumerate()
                .try_for_each(|(k, &pagina)| t.instalar(gpa + k as u64 * PAGINA, npt::hoja(pagina, permisos, cache))),
            TablaAnidada::Ept(t) => t.instalar(gpa, paginas, permisos, cache),
        };
        if resultado.is_err() {
            self.quitar(gpa, gpa + paginas.len() as u64 * PAGINA);
        }
        resultado
    }

    /// Indica si lo instalado en `gpa` permite el acceso.
    pub fn permite(&self, gpa: u64, escritura: bool, ejecucion: bool) -> bool {
        match self {
            TablaAnidada::Npt(t) => npt::hoja_permite(t.consultar(gpa), escritura, ejecucion),
            TablaAnidada::Ept(t) => t.permite(gpa, escritura, ejecucion),
        }
    }

    /// Quita lo instalado en `[desde, hasta)`. Los TLB los vacía la máquina
    /// antes de soltar las páginas.
    pub fn quitar(&mut self, desde: u64, hasta: u64) {
        match self {
            TablaAnidada::Npt(t) => {
                let mut gpa = desde;
                while gpa < hasta {
                    t.quitar(gpa);
                    gpa += PAGINA;
                }
            }
            TablaAnidada::Ept(t) => t.quitar(desde, hasta),
        }
    }
}
