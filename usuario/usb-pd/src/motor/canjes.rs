//! Los canjes de papeles: datos (DR_Swap), energía (PR_Swap) y VCONN.

use super::{Accion, Datos, Energia, Espera, Fase, Intencion, Motor, Paso, Reloj, Suceso, Tras};
use crate::mensaje::control;
use crate::plazos;

impl Motor {
    pub(super) fn piden_canje_de_datos(&mut self, ahora: u64) {
        if !self.conocido.activos.is_empty() {
            // La especificación manda reiniciar con un modo activo.
            self.reinicio_duro(ahora, "pidieron canjear datos con un modo alterno activo");
        } else if !self.conf.doble_datos {
            self.enviar_control(control::REJECT, Tras::Nada, ahora);
        } else if self.fase != Fase::Listo || self.espera.is_some() {
            self.enviar_control(control::WAIT, Tras::Nada, ahora);
        } else {
            self.enviar_control(control::ACCEPT, Tras::CambiarDatos, ahora);
        }
    }

    pub(super) fn cambiar_datos(&mut self) {
        self.datos = match self.datos {
            Datos::Anfitrion => Datos::Dispositivo,
            Datos::Dispositivo => Datos::Anfitrion,
        };
        self.anunciar_papeles();
        self.olvidar_modos();
        self.conocido.identidad = None;
        self.suceso(Suceso::Papeles);
        self.descubrir();
    }

    pub(super) fn piden_canje_de_energia(&mut self, ahora: u64) {
        if !self.conf.doble_energia || self.conf.fuente.is_empty() {
            self.enviar_control(control::REJECT, Tras::Nada, ahora);
        } else if self.fase != Fase::Listo || self.espera.is_some() || self.epr {
            self.enviar_control(control::WAIT, Tras::Nada, ahora);
        } else {
            let tras = match self.energia {
                Energia::Fuente => Tras::CederEnergia,
                Energia::Sumidero => Tras::TomarEnergia,
            };
            self.enviar_control(control::ACCEPT, tras, ahora);
        }
    }

    /// Era fuente y pasa a sumidero: primero deja de dar VBUS.
    pub(super) fn ceder_energia(&mut self, ahora: u64) {
        self.fase = Fase::Negociando;
        self.quitar(Reloj::Capacidades);
        self.paso_en(Paso::QuitarVbusParaCanje, ahora + plazos::FUENTE_TRANSICION);
    }

    pub(super) fn quitar_vbus_para_canje(&mut self, ahora: u64) {
        self.acciones.push(Accion::Vbus(false));
        self.acciones.push(Accion::Terminaciones(Energia::Sumidero));
        self.energia = Energia::Sumidero;
        self.conocido.contrato = None;
        self.anunciar_papeles();
        self.paso_en(Paso::AvisarApagada, ahora + plazos::FUENTE_LISTA);
    }

    /// Era sumidero y pasa a fuente: espera a que la otra fuente se apague.
    pub(super) fn esperar_fuente_apagada(&mut self, ahora: u64) {
        self.fase = Fase::Negociando;
        self.quitar(Reloj::Renovar);
        self.acciones.push(Accion::DejarDeConsumir);
        self.espera = Some(Espera::FuenteApagada);
        self.poner(Reloj::Respuesta, ahora + plazos::APAGADO_DE_LA_FUENTE);
    }

    pub(super) fn ps_rdy(&mut self, ahora: u64) {
        match self.dejar_de_esperar() {
            Some(Espera::PsRdy) => self.contrato_de_sumidero(ahora),
            Some(Espera::FuenteApagada) => {
                self.acciones.push(Accion::Terminaciones(Energia::Fuente));
                self.acciones.push(Accion::Rp(self.conf.rp_fuente));
                self.acciones.push(Accion::Vbus(true));
                self.energia = Energia::Fuente;
                self.conocido.contrato = None;
                self.anunciar_papeles();
                self.paso_en(Paso::AvisarEncendida, ahora + plazos::FUENTE_LISTA);
                self.suceso(Suceso::Papeles);
            }
            Some(Espera::FuenteEncendida) => {
                self.ids = [0; 3];
                self.recibidos = [None; 3];
                self.suceso(Suceso::Papeles);
                self.esperar_capacidades(ahora);
            }
            Some(Espera::VconnListo) => {
                self.vconn = false;
                self.acciones.push(Accion::Vconn(false));
                self.suceso(Suceso::Papeles);
            }
            _ => self.reinicio_suave(ahora),
        }
    }

    pub(super) fn piden_canje_de_vconn(&mut self, ahora: u64) {
        if self.fase != Fase::Listo || self.espera.is_some() {
            self.enviar_control(control::WAIT, Tras::Nada, ahora);
        } else {
            self.enviar_control(control::ACCEPT, Tras::CambiarVconn, ahora);
        }
    }

    pub(super) fn cambiar_vconn(&mut self, ahora: u64) {
        if self.vconn {
            self.espera = Some(Espera::VconnListo);
            self.poner(Reloj::Respuesta, ahora + plazos::ENCENDIDO_DE_VCONN);
        } else {
            self.vconn = true;
            self.acciones.push(Accion::Vconn(true));
            self.paso_en(Paso::ListoVconn, ahora + plazos::ENCENDIDO_DE_VCONN / 2);
            self.suceso(Suceso::Papeles);
            // Con VCONN se puede preguntar al cable.
            if self.conocido.cable.is_none() {
                self.intenciones.push_back(Intencion::CablePrimero);
            }
        }
    }
}
