//! El túnel PCIe. Al encenderse, el puente de bajada del equipo ve conectarse
//! algo: el núcleo lo encuentra con sus ranuras en caliente, igual que una
//! tarjeta. Aquí no se toca el bus.

use alloc::format;

use controlador::{Causa, Fallo};

use super::{Clase, Tunel};
use crate::dominio::Dominio;
use crate::registros::{pcie, tipo};
use crate::rutas::{Camino, Freno};
use crate::topologia::Ad;

/// Los adaptadores PCIe usan este salto en los dos sentidos.
const SALTO: u16 = 8;
const PRIORIDAD: u32 = 3;
pub const PESO: i32 = 1;
const CREDITOS_MINIMOS: u16 = 6;
/// Lo que se le deja siempre en un enlace de USB4 v2, en Mbit/s.
pub const RESERVA_V2: i32 = 1500 * PESO;

impl Dominio {
    pub(crate) fn encender_pcie(&mut self, a: Ad, si: bool) -> Result<(), Fallo> {
        let r = self.de_protocolo(a, pcie::CS_0)?;
        self.escribir_ad(a, r, &[if si { pcie::CS_0_ENCENDIDO } else { 0 }])
    }

    pub(crate) fn pcie_encendido(&mut self, a: Ad) -> bool {
        self.de_protocolo(a, pcie::CS_0).and_then(|r| self.ad1(a, r)).is_ok_and(|v| v & pcie::CS_0_ENCENDIDO != 0)
    }

    /// Los paquetes grandes de USB4 v2: los dos extremos a la vez.
    fn pcie_ampliar(&mut self, t: &Tunel, si: bool) -> Result<(), Fallo> {
        let v2 = |d: &Dominio, e: u32| d.topo.ver(e).is_some_and(|x| x.usb4 >= 2);
        if !v2(self, t.origen.e) || !v2(self, t.destino.e) {
            return Ok(());
        }
        if si && self.generacion_enlace(self.topo.subida(t.destino.e))? < 4 {
            return Ok(());
        }
        for a in [t.origen, t.destino] {
            let r = self.de_protocolo(a, pcie::CS_1)?;
            let bit = pcie::CS_1_AMPLIADO;
            match self.cambiar_ad(a, r, if si { 0 } else { bit }, if si { bit } else { 0 }) {
                Err(f) if !si && f.causa == Causa::Ausente => {}
                r => r?,
            }
        }
        Ok(())
    }

    pub(super) fn pcie_extremos(&mut self, t: &Tunel, si: bool) -> Result<(), Fallo> {
        if si {
            self.pcie_ampliar(t, true)?;
            self.encender_pcie(t.destino, true)?;
            return self.encender_pcie(t.origen, true);
        }
        self.encender_pcie(t.origen, false)?;
        // El de abajo pudo haberse ido.
        let _ = self.encender_pcie(t.destino, false);
        self.pcie_ampliar(t, false)
    }

    fn pcie_vestir(&self, camino: &mut Camino) -> Result<(), Fallo> {
        camino.prioridad = PRIORIDAD;
        camino.peso = PESO as u32;
        camino.freno = Freno::Interno;
        for s in &mut camino.saltos {
            let x = self.topo.ad(s.entrada);
            s.creditos = if self.reparte_creditos(s.entrada) {
                let quiere = self.topo.enr(s.entrada.e)?.creditos.pcie;
                let hay = quiere.min(self.creditos_libres(s.entrada).0);
                if hay < CREDITOS_MINIMOS {
                    return Err(Fallo::nuevo(Causa::Lleno, format!("al carril {} no le quedan búferes para PCIe", s.entrada.p)));
                }
                hay
            } else if x.es_carril() {
                if x.unido { 32 } else { 16 }
            } else {
                7
            };
        }
        Ok(())
    }

    /// Un túnel PCIe entre el puente de bajada de un enrutador y el de subida
    /// del siguiente, sin encender.
    pub(crate) fn pcie_nuevo(&mut self, abajo: Ad, arriba: Ad) -> Result<Tunel, Fallo> {
        let mut t = Tunel::nuevo(Clase::Pcie, abajo, arriba);
        for (desde, hasta, nombre) in [(abajo, arriba, "PCIe de bajada"), (arriba, abajo, "PCIe de subida")] {
            let r = self.trazar((desde, SALTO), (hasta, SALTO), 0, nombre).and_then(|mut c| {
                let r = self.pcie_vestir(&mut c);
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

    pub(super) fn pcie_descubrir(&mut self, abajo: Ad, apartar: bool) -> Result<Option<Tunel>, Fallo> {
        if !self.pcie_encendido(abajo) {
            return Ok(None);
        }
        let mut t = Tunel::nuevo(Clase::Pcie, abajo, abajo);
        let r = self.descubrir_ida_y_vuelta(abajo, SALTO, apartar, ["PCIe de bajada", "PCIe de subida"], &mut t);
        let r = r.and_then(|()| {
            if !self.topo.ad(t.destino).es(tipo::PCIE_ARRIBA) || !self.pcie_encendido(t.destino) {
                return Err(Fallo::ausente("el otro extremo PCIe encendido"));
            }
            for c in &mut t.caminos {
                self.pcie_vestir(c)?;
            }
            Ok(())
        });
        match r {
            Ok(()) => {
                t.estado = super::Estado::Activo;
                Ok(Some(t))
            }
            Err(f) => {
                self.desechar_tunel(t);
                Err(f)
            }
        }
    }
}
