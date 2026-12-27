//! La memoria que VMware pide prestada (`vmmemctl`): cada página se le
//! entrega o se le pide de vuelta con una orden de la puerta trasera.

use alloc::format;

use comun_globo::{Bloque, Globo};
use controlador::{Con, Fallo};

use biblioteca as nv;

use crate::puerta::{self, MAGIA_GLOBO, Registros};

const EMPEZAR: u32 = 0;
const META: u32 = 1;
const ENTREGAR: u32 = 2;
const RECUPERAR: u32 = 3;
const HUESPED: u32 = 4;
const SOLO_BASICAS: u32 = 1 << 1;
/// Un huésped que no es de los que VMware conoce.
const HUESPED_DESCONOCIDO: u32 = 0;
const SALIO_BIEN: u32 = 0;
const VOLVER_A_EMPEZAR: u32 = 7;
const OCUPADO: u32 = 8;
const BIEN_CON_CAPACIDADES: u32 = 0x0300_0000;
/// Lo más que se presta o se recupera cada segundo.
const PAGINAS_POR_VUELTA: usize = 4096;

fn orden(numero: u32, argumento: u32) -> Result<Registros, Fallo> {
    puerta::llamar(Registros { a: MAGIA_GLOBO, b: argumento, c: numero, d: 0, si: 0, di: 0 })
}

/// Las páginas se cuentan con 32 bits: 44 de dirección.
pub struct Prestada {
    globo: Globo,
    meta: usize,
}

impl Prestada {
    pub fn nueva() -> Result<Prestada, Fallo> {
        let mut p = Prestada { globo: Globo::nuevo(44)?, meta: 0 };
        p.empezar()?;
        Ok(p)
    }

    pub fn paginas(&self) -> usize {
        self.globo.paginas()
    }

    /// Con esto VMware olvida lo que tenía prestado: vuelve todo.
    pub fn empezar(&mut self) -> Result<(), Fallo> {
        let r = orden(EMPEZAR, SOLO_BASICAS)?;
        if r.a != SALIO_BIEN && r.a != BIEN_CON_CAPACIDADES {
            return Err(Fallo::protocolo(format!("VMware no empezó el globo (estado {:#x})", r.a)));
        }
        self.globo.vaciar();
        self.meta = 0;
        let r = orden(HUESPED, HUESPED_DESCONOCIDO)?;
        if r.a != SALIO_BIEN {
            return Err(Fallo::protocolo(format!("VMware no aceptó el tipo de huésped (estado {})", r.a)));
        }
        Ok(())
    }

    /// Lee la meta y se acerca a ella.
    pub fn vuelta(&mut self) -> Result<(), Fallo> {
        let (total, _) = nv::anfitrion::memoria().con("Anfitrion (memoria)")?;
        let r = orden(META, u32::try_from(total / comun_globo::PAGINA).unwrap_or(u32::MAX))?;
        match r.a {
            SALIO_BIEN => self.meta = r.b as usize,
            VOLVER_A_EMPEZAR => return self.empezar(),
            OCUPADO => return Ok(()),
            otro => return Err(Fallo::protocolo(format!("VMware no dio la meta del globo (estado {})", otro))),
        }
        let mut movidas = 0;
        while movidas < PAGINAS_POR_VUELTA && self.globo.paginas() < self.meta {
            let Some(bloque) = self.globo.reservar(self.meta - self.globo.paginas()) else {
                break;
            };
            movidas += bloque.paginas();
            if !self.entregar(bloque)? {
                break;
            }
        }
        while movidas < PAGINAS_POR_VUELTA && self.globo.paginas() > self.meta {
            let Some(bloque) = self.globo.sacar() else {
                break;
            };
            movidas += bloque.paginas();
            match recuperar(&bloque, bloque.paginas()) {
                Ok(SALIO_BIEN) => {}
                Ok(VOLVER_A_EMPEZAR) => return self.empezar(),
                // VMware la sigue teniendo: no se puede usar.
                otro => {
                    self.globo.guardar(bloque);
                    return otro.map(drop);
                }
            }
        }
        Ok(())
    }

    /// Entrega las páginas de un bloque; `false` si VMware no quiso alguna y el
    /// bloque entero vuelve.
    fn entregar(&mut self, bloque: Bloque) -> Result<bool, Fallo> {
        let primero = bloque.direccion_fisica() / comun_globo::PAGINA;
        for hechas in 0..bloque.paginas() {
            let marco = u32::try_from(primero + hechas as u64)
                .map_err(|_| Fallo::protocolo("una página fuera del alcance del globo"))?;
            let estado = orden(ENTREGAR, marco)?.a;
            if estado == VOLVER_A_EMPEZAR {
                self.empezar()?;
                return Ok(false);
            }
            if estado != SALIO_BIEN {
                if recuperar(&bloque, hechas)? != SALIO_BIEN {
                    self.globo.guardar(bloque);
                }
                return Ok(false);
            }
        }
        self.globo.guardar(bloque);
        Ok(true)
    }
}

/// Pide de vuelta las primeras `cuantas` páginas del bloque; el primer estado que
/// no sea bueno.
fn recuperar(bloque: &Bloque, cuantas: usize) -> Result<u32, Fallo> {
    for marco in bloque.marcos().take(cuantas) {
        let estado = orden(RECUPERAR, marco as u32)?.a;
        if estado != SALIO_BIEN {
            return Ok(estado);
        }
    }
    Ok(SALIO_BIEN)
}
