//! El controlador de enlace de los Thunderbolt 2 y 3: hace lo que en USB4 está
//! en los registros del puerto.

use controlador::{Causa, Fallo};

use crate::dominio::Dominio;
use crate::enrutador::Despertar;
use crate::registros::{lc, poner, sacar, tipo};
use crate::topologia::{Ad, Modelo};

impl Dominio {
    fn lc_descriptor(&mut self, e: u32) -> Result<(u32, u32), Fallo> {
        let cap = self.topo.enr(e)?.cap_lc;
        if cap == 0 {
            return Err(Fallo::no_soportado("un enrutador sin controlador de enlace"));
        }
        Ok((cap, self.enr1(e, cap + lc::DESCRIPTOR)?))
    }

    /// Dónde empiezan los registros de cada controlador de enlace.
    fn lc_todos(&mut self, e: u32) -> Result<impl Iterator<Item = u32> + use<>, Fallo> {
        let (cap, d) = self.lc_descriptor(e)?;
        let (cuantos, comienzo, paso) = (d & 0xF, d >> 8 & 0xFF, d >> 16 & 0xFFF);
        Ok((0..cuantos).map(move |n| cap + comienzo + n * paso))
    }

    /// Los registros del puerto físico al que pertenece un carril.
    fn lc_puerto(&mut self, a: Ad) -> Result<u32, Fallo> {
        let (cap, d) = self.lc_descriptor(a.e)?;
        let fisico = u32::from(a.p.saturating_sub(1)) / 2;
        Ok(cap + (d >> 8 & 0xFF) + fisico * (d >> 16 & 0xFFF))
    }

    fn generacion(&self, e: u32) -> u8 {
        self.topo.ver(e).map_or(0, |x| x.generacion)
    }

    pub(crate) fn lc_uuid(&mut self, e: u32) -> Result<[u32; 4], Fallo> {
        let cap = self.topo.enr(e)?.cap_lc;
        if cap == 0 {
            return Err(Fallo::no_soportado("un enrutador sin controlador de enlace"));
        }
        let mut v = [0; 4];
        self.leer_enr(e, cap + lc::IDENTIFICADOR, &mut v)?;
        Ok(v)
    }

    pub(crate) fn lc_reiniciar_puerto(&mut self, a: Ad) -> Result<(), Fallo> {
        if self.generacion(a.e) < 2 {
            return Err(Fallo::no_soportado("reiniciar un puerto de Thunderbolt 1"));
        }
        let r = self.lc_puerto(a)? + lc::MODO;
        self.cambiar_enr(a.e, r, 0, lc::MODO_REINICIAR)?;
        controlador::espera::pausa_ms(10);
        self.cambiar_enr(a.e, r, lc::MODO_REINICIAR, 0)
    }

    /// Marca el carril como configurado, para que sobreviva al reposo; con
    /// `equipo`, como conectado a otro equipo.
    pub(crate) fn lc_configurado(&mut self, a: Ad, si: bool, equipo: bool) -> Result<(), Fallo> {
        if self.generacion(a.e) < 2 {
            return Ok(());
        }
        let r = self.lc_puerto(a)? + lc::REPOSO;
        let mut bits = match (a.p % 2 == 1, equipo) {
            (true, false) => lc::REPOSO_CARRIL1,
            (false, false) => lc::REPOSO_CARRIL2,
            (true, true) => lc::REPOSO_CARRIL1_EQUIPO,
            (false, true) => lc::REPOSO_CARRIL2_EQUIPO,
        };
        if !equipo && self.topo.es_subida(a) {
            bits |= lc::REPOSO_ARRIBA;
        }
        if si { self.cambiar_enr(a.e, r, 0, bits) } else { self.cambiar_enr(a.e, r, bits, 0) }
    }

    /// Vuelve a iniciar un carril sin nada conectado al despertar.
    pub(crate) fn lc_iniciar_carril(&mut self, a: Ad) -> Result<(), Fallo> {
        if self.topo.ruta(a.e) == 0 || self.generacion(a.e) < 2 {
            return Ok(());
        }
        let r = self.lc_puerto(a)? + lc::REPOSO;
        self.cambiar_enr(a.e, r, 0, lc::REPOSO_INICIAR_CARRIL)
    }

    pub(crate) fn lc_admite_clx(&mut self, a: Ad) -> Result<bool, Fallo> {
        let r = self.lc_puerto(a)? + lc::ENLACE;
        Ok(self.enr1(a.e, r)? & lc::ENLACE_CLX != 0)
    }

    pub(crate) fn lc_admite_union(&mut self, subida: Ad) -> Result<bool, Fallo> {
        if self.generacion(subida.e) < 2 {
            return Ok(false);
        }
        let r = self.lc_puerto(subida)? + lc::ATRIBUTOS;
        Ok(self.enr1(subida.e, r)? & lc::ATRIBUTOS_UNION != 0)
    }

    pub(crate) fn lc_despertar(&mut self, e: u32, con: Despertar) -> Result<(), Fallo> {
        if self.generacion(e) < 2 || self.topo.ruta(e) == 0 {
            return Ok(());
        }
        let mut bits = 0;
        if con.conexion {
            bits |= lc::REPOSO_CONEXION | lc::REPOSO_DESCONEXION;
        }
        if con.usb4 {
            bits |= lc::REPOSO_USB4;
        }
        if con.pcie {
            bits |= lc::REPOSO_PCIE;
        }
        if con.dp {
            bits |= lc::REPOSO_DP_CONEXION | lc::REPOSO_DP_DESCONEXION;
        }
        const TODOS: u32 = lc::REPOSO_CONEXION
            | lc::REPOSO_DESCONEXION
            | lc::REPOSO_USB4
            | lc::REPOSO_PCIE
            | lc::REPOSO_DP_CONEXION
            | lc::REPOSO_DP_DESCONEXION;
        for r in self.lc_todos(e)? {
            self.cambiar_enr(e, r + lc::REPOSO, TODOS, bits)?;
        }
        Ok(())
    }

    pub(crate) fn lc_dormir(&mut self, e: u32) -> Result<(), Fallo> {
        if self.generacion(e) < 2 {
            return Ok(());
        }
        for r in self.lc_todos(e)? {
            self.cambiar_enr(e, r + lc::REPOSO, 0, lc::REPOSO_DORMIR)?;
        }
        Ok(())
    }

    /// Mantiene la energía de los controladores de enlace (los que la pierden
    /// con un monitor directo).
    pub(crate) fn lc_forzar_energia(&mut self, e: u32) -> Result<(), Fallo> {
        self.escribir_enr(e, lc::ENERGIA, &[0xFFFF])
    }

    // --- Sumideros DisplayPort: dos, y cada uno es de quien lo tomó ---

    fn lc_sumidero(&self, entrada: Ad) -> u32 {
        if self.topo.puertos_de(entrada.e, tipo::DP_ENTRADA).first() == Some(&entrada) { 0xF } else { 0xF0 }
    }

    pub(crate) fn lc_sumidero_libre(&mut self, entrada: Ad) -> Result<bool, Fallo> {
        if self.generacion(entrada.e) < 3 {
            return Ok(true);
        }
        let (cap, _) = self.lc_descriptor(entrada.e)?;
        let v = self.enr1(entrada.e, cap + lc::SUMIDEROS)?;
        // 0 es de nadie y 1 del administrador de conexiones.
        Ok(sacar(v, self.lc_sumidero(entrada)) <= 1)
    }

    pub(crate) fn lc_sumidero_tomar(&mut self, entrada: Ad, tomar: bool) -> Result<(), Fallo> {
        if self.generacion(entrada.e) < 3 {
            return Ok(());
        }
        if !self.lc_sumidero_libre(entrada)? {
            return Err(Fallo::nuevo(Causa::Lleno, "el sumidero DisplayPort es de otro"));
        }
        let (cap, _) = self.lc_descriptor(entrada.e)?;
        let v = self.enr1(entrada.e, cap + lc::SUMIDEROS)?;
        let v = poner(v, self.lc_sumidero(entrada), u32::from(tomar));
        self.escribir_enr(entrada.e, cap + lc::SUMIDEROS, &[v])
    }

    // --- El xHCI de dentro del chip, cuando no hay túnel USB 3 ---

    fn lc_xhci(&mut self, a: Ad, conectar: bool) -> Result<(), Fallo> {
        let r = self.lc_puerto(a)? + lc::PEDIDO;
        if conectar {
            self.cambiar_enr(a.e, r, 0, lc::PEDIDO_XHCI)
        } else {
            self.cambiar_enr(a.e, r, lc::PEDIDO_XHCI, 0)
        }
    }

    /// Los dos puertos físicos de un Thunderbolt 3: carriles 1 y 3.
    fn lc_puertos_usb(&self, e: u32) -> impl Iterator<Item = Ad> + use<> {
        let ultimo = self.topo.ver(e).map_or(0, |x| x.ultimo());
        [1u8, 3].into_iter().filter(move |p| *p <= ultimo).map(move |p| Ad { e, p })
    }

    pub(crate) fn xhci_conectar(&mut self, e: u32) -> Result<(), Fallo> {
        let x = self.topo.enr(e)?;
        if x.generacion != 3 {
            return Ok(());
        }
        let modelo = x.modelo;
        for a in self.lc_puertos_usb(e) {
            let hace_falta = match modelo {
                Modelo::TitanRidge => true,
                Modelo::AlpineRidge => {
                    let r = self.lc_puerto(a)?;
                    self.enr1(e, r + lc::USB)? & lc::USB_CONECTADO != 0 && self.enr1(e, r + lc::PEDIDO)? & lc::PEDIDO_XHCI == 0
                }
                _ => false,
            };
            if hace_falta {
                self.lc_xhci(a, true)?;
            }
        }
        Ok(())
    }

    pub(crate) fn xhci_desconectar(&mut self, e: u32) {
        if self.generacion(e) != 3 {
            return;
        }
        for a in self.lc_puertos_usb(e) {
            if let Err(f) = self.lc_xhci(a, false) {
                self.anotar(alloc::format!("al soltar el USB del puerto {}: {}", a.p, f));
            }
        }
    }
}
