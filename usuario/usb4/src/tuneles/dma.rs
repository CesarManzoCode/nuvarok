//! El túnel entre equipos: une un anillo del NHI con el puerto donde está el
//! otro equipo. Lo que pasa por él es cosa de los dos extremos.

use alloc::format;

use controlador::{Causa, Fallo};

use super::{Clase, Tunel};
use crate::dominio::Dominio;
use crate::registros::tipo;
use crate::rutas::Freno;
use crate::topologia::Ad;

/// Búferes que se piden para cada uno.
pub const CREDITOS: u16 = 14;
const PRIORIDAD: u32 = 5;
const PESO: u32 = 1;

/// Los saltos por los que hablan dos equipos y los anillos de este lado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cruce {
    pub salto_envio: u16,
    pub anillo_envio: u16,
    pub salto_recepcion: u16,
    pub anillo_recepcion: u16,
}

impl Dominio {
    /// Aparta búferes para un salto. Por el puerto del otro equipo no pasa ningún
    /// otro túnel (`solo`): puede usar todos los que haya.
    fn dma_apartar(&mut self, a: Ad, solo: bool) -> Result<u16, Fallo> {
        let x = self.topo.ad(a);
        if !self.reparte_creditos(a) {
            return Ok(match (x.es_carril(), x.unido) {
                (true, true) => 14,
                (true, false) => 6,
                _ => x.creditos.min(CREDITOS),
            });
        }
        let pcie = if self.permitidos.pcie { self.topo.enr(a.e)?.creditos.pcie } else { 0 };
        let libres = if solo {
            x.creditos.saturating_sub(x.creditos_control)
        } else {
            self.creditos_libres(a).0.saturating_sub(pcie).saturating_sub(x.creditos_equipos)
        };
        if libres == 0 {
            return Err(Fallo::nuevo(Causa::Lleno, format!("al carril {} no le quedan búferes para otro equipo", a.p)));
        }
        let toma = libres.min(self.dma_quiere());
        self.topo.cambiar(a, |x| x.creditos_equipos = x.creditos_equipos.saturating_add(toma));
        Ok(toma)
    }

    fn dma_quiere(&self) -> u16 {
        match self.topo.raiz.and_then(|r| self.topo.ver(r)).map_or(0, |x| x.creditos.equipos) {
            0 => CREDITOS,
            n => n.min(CREDITOS),
        }
    }

    pub(super) fn dma_devolver(&mut self, t: &mut Tunel) {
        for s in t.caminos.iter_mut().flat_map(|c| c.saltos.iter_mut()) {
            if self.reparte_creditos(s.entrada) {
                let toma = core::mem::take(&mut s.creditos);
                self.topo.cambiar(s.entrada, |x| x.creditos_equipos = x.creditos_equipos.saturating_sub(toma));
            }
        }
    }

    /// El túnel con el equipo conectado en el carril `puerto`, sin encender.
    pub(crate) fn dma_nuevo(&mut self, puerto: Ad, cruce: Cruce) -> Result<Tunel, Fallo> {
        let raiz = self.topo.raiz.ok_or_else(|| Fallo::ausente("el enrutador del equipo"))?;
        let nhi = self.topo.enr(raiz)?.primero(tipo::NHI).ok_or_else(|| Fallo::no_soportado("un enrutador sin adaptador NHI"))?;
        let nhi = Ad { e: raiz, p: nhi };
        if cruce.anillo_envio == 0 || cruce.anillo_recepcion == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "el anillo 0 es el de control"));
        }
        let mut t = Tunel::nuevo(Clase::Equipos, nhi, puerto);
        let tramos = [
            ((puerto, cruce.salto_recepcion), (nhi, cruce.anillo_recepcion), Freno::Interno, "del otro equipo"),
            ((nhi, cruce.anillo_envio), (puerto, cruce.salto_envio), Freno::Todo, "al otro equipo"),
        ];
        for (desde, hasta, freno, nombre) in tramos {
            let r = self.trazar(desde, hasta, 0, nombre).and_then(|mut c| {
                c.prioridad = PRIORIDAD;
                c.peso = PESO;
                c.freno = freno;
                c.limpiar = true;
                let mut r = Ok(());
                for s in &mut c.saltos {
                    match self.dma_apartar(s.entrada, s.entrada == puerto) {
                        Ok(n) => s.creditos = n,
                        Err(f) => {
                            r = Err(f);
                            break;
                        }
                    }
                }
                t.caminos.push(c);
                r
            });
            if let Err(f) = r {
                self.descartar_tunel(&mut t);
                return Err(f);
            }
        }
        Ok(t)
    }

    /// Deshace los túneles con el equipo de un puerto.
    pub(crate) fn dma_deshacer(&mut self, puerto: Ad) {
        while let Some(id) = self.buscar_tunel(Clase::Equipos, None, Some(puerto)) {
            self.deshacer_tunel(id);
        }
    }
}
