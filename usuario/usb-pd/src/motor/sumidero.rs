//! El papel de sumidero: esperar capacidades, pedir, esperar la tensión.

use alloc::vec::Vec;

use super::{Accion, Energia, Espera, Fase, Intencion, Motor, Reloj, Rp, Suceso, Tras};
use crate::mensaje::{Sop, datos};
use crate::pdo::{self, Contexto, SEGURO_MA, bandera};
use crate::plazos;

impl Motor {
    /// Lo que se puede tomar sin contrato: lo que anuncia Rp, sin pasar de lo
    /// que admite el equipo.
    pub(super) fn ma_sin_contrato(&self) -> u32 {
        let rp: Rp = self.rp_socio;
        rp.ma().min(self.conf.perfil.ma_max.max(SEGURO_MA))
    }

    pub(super) fn esperar_capacidades(&mut self, ahora: u64) {
        self.fase = Fase::Negociando;
        self.espera = None;
        self.quitar(Reloj::Respuesta);
        self.acciones.push(Accion::Consumir { mv: 5_000, ma: self.ma_sin_contrato() });
        self.poner(Reloj::Capacidades, ahora + plazos::ESPERA_CAPACIDADES);
    }

    pub(super) fn capacidades_recibidas(&mut self, pdos: Vec<u32>, ahora: u64) {
        if self.energia != Energia::Sumidero {
            // Contestación a un `Get_Source_Cap` propio tras un canje.
            self.conocido.ofrecidos = pdos;
            return;
        }
        self.quitar(Reloj::Capacidades);
        self.conocido.ofrecidos = pdos;
        self.fase = Fase::Negociando;
        self.pedir(ahora);
    }

    /// Manda la petición del mejor PDO de lo ofrecido.
    pub(super) fn pedir(&mut self, ahora: u64) {
        if self.energia != Energia::Sumidero {
            return;
        }
        let cable = self.conocido.cable.as_ref().and_then(|c| c.cable());
        let ctx = Contexto {
            mv_usuario: self.mv_usuario,
            mw_usuario: self.mw_usuario,
            ma_cable: cable.map_or(0, |c| c.ma),
            revision3: self.revision >= 2,
            epr: self.epr,
        };
        let Some(p) = pdo::elegir(&self.conocido.ofrecidos, &self.conf.perfil, ctx) else {
            self.fallo("ninguno de los PDO ofrecidos cabe en lo que admite el equipo");
            return;
        };
        // Al bajar de corriente o cambiar de tensión se deja de consumir de más antes.
        if let Some(antes) = self.conocido.contrato
            && (antes.mv != p.mv || p.ma < antes.ma)
        {
            self.acciones.push(Accion::Consumir { mv: antes.mv, ma: antes.ma.min(p.ma) });
        }
        self.conocido.contrato = Some(p);
        self.fase = Fase::Negociando;
        let tras = Tras::Esperar(Espera::Aceptacion, plazos::RESPUESTA);
        if self.epr {
            self.enviar_datos(Sop::Sop, datos::EPR_REQUEST, alloc::vec![p.rdo, p.pdo], tras, ahora);
        } else {
            self.enviar_datos(Sop::Sop, datos::REQUEST, alloc::vec![p.rdo], tras, ahora);
        }
    }

    /// La fuente llegó a la tensión pedida.
    pub(super) fn contrato_de_sumidero(&mut self, ahora: u64) {
        let Some(p) = self.conocido.contrato else { return };
        self.acciones.push(Accion::Consumir { mv: p.mv, ma: p.ma });
        let primero = self.fase != Fase::Listo;
        self.fase = Fase::Listo;
        self.reinicios = 0;
        if p.programable && !self.epr {
            self.poner(Reloj::Renovar, ahora + plazos::RENOVAR_PPS);
        }
        self.suceso(Suceso::Contrato);
        if !primero {
            return;
        }
        let quiere_epr = !self.epr && self.conf.perfil.quiere_epr() && self.revision >= 2 && self.ofrece(bandera::EPR);
        if quiere_epr && !self.intenciones.contains(&Intencion::Epr) {
            self.intenciones.push_back(Intencion::Epr);
        }
        self.descubrir();
    }
}
