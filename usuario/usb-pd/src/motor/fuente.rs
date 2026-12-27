//! El papel de fuente: ofrecer lo que el equipo declara, conceder y entregar.

use super::{Accion, Energia, Fase, Motor, Paso, Reloj, Suceso, Tras};
use crate::mensaje::{Sop, control, datos};
use crate::pdo::{Pdo, Peticion};
use crate::plazos;

impl Motor {
    pub(super) fn mandar_capacidades(&mut self, ahora: u64) {
        if self.energia != Energia::Fuente || self.conf.fuente.is_empty() {
            return;
        }
        self.quitar(Reloj::Capacidades);
        self.fase = Fase::Negociando;
        self.cuenta_capacidades += 1;
        let pdos = self.conf.fuente.clone();
        self.enviar_datos(Sop::Sop, datos::SOURCE_CAPABILITIES, pdos, Tras::CapacidadesDeFuente, ahora);
    }

    pub(super) fn peticion_recibida(&mut self, rdo: u32, ahora: u64) {
        if self.energia != Energia::Fuente {
            self.no_soportado(ahora);
            return;
        }
        self.dejar_de_esperar();
        self.cuenta_capacidades = 0;
        let posicion = (rdo >> 28) as u8;
        let pdo = posicion.checked_sub(1).and_then(|i| self.conf.fuente.get(usize::from(i))).copied();
        let concedido = pdo.and_then(|crudo| match Pdo::leer(crudo) {
            // Solo se ofrecen PDO fijos: la corriente pedida no pasa de la ofrecida.
            Pdo::Fija { mv, ma, .. } => {
                let pide = (rdo & 0x3ff) * 10;
                let opera = ((rdo >> 10) & 0x3ff) * 10;
                (opera <= ma && (pide <= ma || rdo & (1 << 26) != 0)).then_some(Peticion {
                    posicion,
                    mv,
                    ma: opera,
                    pdo: crudo,
                    rdo,
                    programable: false,
                    epr: false,
                    desajuste: rdo & (1 << 26) != 0,
                })
            }
            _ => None,
        });
        match concedido {
            Some(p) => {
                self.conocido.contrato = Some(p);
                self.enviar_control(control::ACCEPT, Tras::FuenteTransicion, ahora);
            }
            None => {
                self.fallo(alloc::format!("se rechazó la petición {:#010x}: no corresponde a lo ofrecido", rdo));
                self.enviar_control(control::REJECT, Tras::Nada, ahora);
                if self.conocido.contrato.is_some() {
                    self.fase = Fase::Listo;
                }
            }
        }
    }

    pub(super) fn aplicar_tension(&mut self, ahora: u64) {
        if let Some(p) = self.conocido.contrato {
            self.acciones.push(Accion::Tension { mv: p.mv, ma: p.ma });
        }
        self.paso_en(Paso::AnunciarListo, ahora + plazos::FUENTE_LISTA);
    }

    pub(super) fn contrato_de_fuente(&mut self, _ahora: u64) {
        let primero = self.fase != Fase::Listo;
        self.fase = Fase::Listo;
        self.espera = None;
        self.reinicios = 0;
        self.acciones.push(Accion::Rp(self.conf.rp_fuente));
        self.turno = false;
        self.suceso(Suceso::Contrato);
        if primero {
            self.descubrir();
        }
    }
}
