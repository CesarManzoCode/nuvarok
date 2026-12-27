//! Lo que pasa con un aviso antes de traducirlo, para quien no puede teclear
//! como los demás: teclas lentas, de rebote y la repetición propia. De fábrica
//! todo pasa igual.

use biblioteca::tiempo::{Duracion, Instante};
use usb::{EventoUsb, estado_tecla};

use crate::opciones::{ESPERA_MS, Opciones, RITMO};

const PRIMER_MODIFICADOR: u16 = 0xe0;

#[derive(Debug, Default)]
pub struct Filtros {
    /// Teclas lentas: apretada que todavía no cuenta.
    lenta: Option<(EventoUsb, Instante)>,
    /// La última soltada, para el rebote.
    soltada: Option<(u16, Instante)>,
    /// Apretadas que no contaron: tampoco se suelta nada.
    anulada: Option<u16>,
    repetida: Option<(EventoUsb, Instante)>,
}

fn dentro_de(ms: u32) -> Instante {
    Instante::ahora().mas(Duracion::desde_ms(u64::from(ms)))
}

impl Filtros {
    pub fn olvidar(&mut self) {
        *self = Filtros::default();
    }

    fn propia(o: &Opciones) -> bool {
        o.espera_ms != ESPERA_MS || o.ritmo != RITMO
    }

    /// El aviso, si cuenta ya.
    pub fn pasar(&mut self, e: &EventoUsb, o: &Opciones) -> Option<EventoUsb> {
        let modificador = e.codigo >= PRIMER_MODIFICADOR;
        match e.estado {
            estado_tecla::PRESIONADA => {
                if o.rebote_ms > 0
                    && self.soltada.is_some_and(|(c, t)| c == e.codigo && Instante::ahora() < t.mas(Duracion::desde_ms(u64::from(o.rebote_ms))))
                {
                    self.anulada = Some(e.codigo);
                    return None;
                }
                if o.lentas_ms > 0 && !modificador {
                    self.lenta = Some((*e, dentro_de(o.lentas_ms)));
                    return None;
                }
                self.empezar(e, o);
            }
            estado_tecla::SOLTADA => {
                self.soltada = Some((e.codigo, Instante::ahora()));
                if self.anulada == Some(e.codigo) {
                    self.anulada = None;
                    return None;
                }
                if self.lenta.is_some_and(|l| l.0.codigo == e.codigo) {
                    self.lenta = None;
                    return None;
                }
                if self.repetida.is_some_and(|r| r.0.codigo == e.codigo) {
                    self.repetida = None;
                }
            }
            _ => {
                if Self::propia(o) || self.anulada == Some(e.codigo) || self.lenta.is_some_and(|l| l.0.codigo == e.codigo) {
                    return None;
                }
            }
        }
        Some(*e)
    }

    fn empezar(&mut self, e: &EventoUsb, o: &Opciones) {
        if Self::propia(o) && e.codigo < PRIMER_MODIFICADOR {
            self.repetida = (o.ritmo > 0).then(|| (*e, dentro_de(o.espera_ms)));
        }
    }

    pub fn proximo_plazo(&self) -> Option<Instante> {
        [self.lenta.map(|l| l.1), self.repetida.map(|r| r.1)].into_iter().flatten().min()
    }

    /// El aviso que ya toca dar.
    pub fn vencer(&mut self, o: &Opciones) -> Option<EventoUsb> {
        let ahora = Instante::ahora();
        if let Some((e, t)) = self.lenta
            && ahora >= t
        {
            self.lenta = None;
            self.empezar(&e, o);
            return Some(e);
        }
        let (mut e, t) = self.repetida?;
        if ahora < t {
            return None;
        }
        // Desde ahora: con el programa atrasado no salen en ráfaga.
        self.repetida = Some((e, dentro_de(1000 / o.ritmo.max(1))));
        e.estado = estado_tecla::REPETIDA;
        Some(e)
    }
}
