//! El indicador de datos móviles de la barra. Como el de Wi-Fi, pregunta sin
//! esperar. Sin módem no se muestra nada.

use alloc::format;
use alloc::string::String;

use biblioteca as nv;
use entorno::llamar::Pendiente;
use entorno::sesion::{self, Sesion};
use modem::mando::{Cliente, InfoModem, sim};

const CADA_NS: u64 = 5_000_000_000;
/// Tras no alcanzar el servicio.
const REINTENTO_NS: u64 = 30_000_000_000;

pub use crate::indicador_wifi::Novedad;

#[derive(Default)]
pub struct IndicadorModem {
    cliente: Option<Cliente>,
    pedido: Option<Pendiente>,
    proximo: u64,
    texto: Option<String>,
    barras: u32,
    /// Lo último que se dijo en un aviso.
    dicho: String,
}

fn resumen(m: &InfoModem) -> String {
    match m.sim {
        sim::AUSENTE => String::from("móvil sin SIM"),
        sim::PIDE_PIN => String::from("móvil: PIN"),
        sim::PIDE_PUK => String::from("móvil: PUK"),
        _ if !m.radio => String::from("móvil apagado"),
        _ if !m.registrado => String::from("móvil sin red"),
        _ => {
            let datos = if m.conexiones.iter().any(|c| c.conectada) { " ⇅" } else { "" };
            format!("{} {}/5{}", m.operador, m.barras, datos)
        }
    }
}

impl IndicadorModem {
    pub fn texto(&self) -> Option<&str> {
        self.texto.as_deref()
    }

    /// De 0 a 5.
    pub fn barras(&self) -> u32 {
        self.barras
    }

    pub fn canal(&self) -> Option<&nv::Canal> {
        self.cliente.as_ref().map(|c| c.0.canal())
    }

    pub fn mirar(&mut self, sesion_: &Sesion, momento: u64) -> Novedad {
        if let Some(p) = self.pedido {
            let Some(c) = &self.cliente else {
                self.pedido = None;
                return Novedad::Nada;
            };
            let Some(hecho) = c.mirar_estado(&p) else { return Novedad::Nada };
            self.pedido = None;
            return match hecho {
                Ok(m) => self.recibir(m.first()),
                Err(f) => {
                    nv::eprintln!("escritorio: modem: {}", f);
                    self.soltar(momento);
                    Novedad::Nada
                }
            };
        }
        if momento < self.proximo {
            return Novedad::Nada;
        }
        self.proximo = momento + CADA_NS;
        if self.cliente.is_none() {
            match sesion_.sistema.canal(sesion::MODEM) {
                Ok(c) => self.cliente = Some(Cliente::nuevo(c)),
                Err(_) => {
                    self.soltar(momento);
                    return Novedad::Nada;
                }
            }
        }
        match self.cliente.as_ref().map(Cliente::pedir_estado) {
            Some(Ok(p)) => {
                self.pedido = Some(p);
                Novedad::Esperar
            }
            _ => {
                self.soltar(momento);
                Novedad::Nada
            }
        }
    }

    fn soltar(&mut self, momento: u64) {
        self.cliente = None;
        self.texto = None;
        self.proximo = momento + REINTENTO_NS;
    }

    fn recibir(&mut self, m: Option<&InfoModem>) -> Novedad {
        self.texto = m.map(resumen);
        self.barras = m.map_or(0, |m| u32::from(m.barras));
        let aviso = match m {
            Some(m) if m.sim == sim::PIDE_PIN => "La SIM pide el PIN.",
            Some(m) if m.sim == sim::PIDE_PUK => "La SIM está bloqueada: pide el PUK.",
            _ => "",
        };
        if aviso == self.dicho {
            return Novedad::Nada;
        }
        self.dicho = String::from(aviso);
        if aviso.is_empty() { Novedad::Nada } else { Novedad::Avisar(String::from(aviso)) }
    }
}
