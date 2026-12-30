//! El indicador de Wi-Fi de la barra. Se pregunta a `wifi` sin esperar: el
//! escritorio no se para por él.

use alloc::format;
use alloc::string::String;

use biblioteca as nv;
use entorno::llamar::Pendiente;
use entorno::sesion::{self, Sesion};
use wifi::Cliente;
use wifi::mando;
use wifi::protocolo::{Fase, Panel};

use crate::barras::iconos::Senal;

const CADA_NS: u64 = 2_000_000_000;
/// Tras no alcanzar el servicio.
const REINTENTO_NS: u64 = 30_000_000_000;

#[derive(Default)]
pub struct Indicador {
    cliente: Option<Cliente>,
    pedido: Option<Pendiente>,
    proximo: u64,
    panel: Option<Panel>,
    /// Lo último que se dijo en un aviso.
    dicho: String,
}

/// Qué hacer después de `mirar`.
pub enum Novedad {
    Nada,
    /// Hay que despertar con este canal.
    Esperar,
    /// Algo que contarle a la persona.
    Avisar(String),
}

impl Indicador {
    /// Lo que la barra dibuja; `None` si no se sabe nada del servicio.
    pub fn senal(&self) -> Option<Senal> {
        let p = self.panel.as_ref()?;
        Some(if p.tarjetas == 0 {
            Senal::SinTarjeta
        } else if !p.lista || (p.sin_direccion && p.fase == Fase::Conectada) {
            Senal::Problema
        } else if !p.encendida {
            Senal::Apagada
        } else if p.fase == Fase::Conectada {
            Senal::Barras(mando::barras(p.calidad) as u8)
        } else {
            Senal::Barras(0)
        })
    }

    /// La red a la que está y su calidad, de 0 a 100.
    pub fn red(&self) -> (String, u32) {
        self.panel.as_ref().filter(|p| p.fase == Fase::Conectada).map_or_else(Default::default, |p| (mando::nombre(&p.ssid), u32::from(p.calidad)))
    }

    pub fn canal(&self) -> Option<&nv::Canal> {
        self.cliente.as_ref().map(Cliente::canal)
    }

    pub fn mirar(&mut self, sesion_: &Sesion, momento: u64) -> Novedad {
        if let Some(p) = self.pedido {
            let Some(c) = &self.cliente else {
                self.pedido = None;
                return Novedad::Nada;
            };
            let Some(hecho) = c.mirar_panel(&p) else { return Novedad::Nada };
            self.pedido = None;
            return match hecho {
                Ok(panel) => self.recibir(panel),
                Err(f) => {
                    nv::eprintln!("escritorio: wifi: {}", f);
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
            match sesion_.sistema.canal(sesion::WIFI) {
                Ok(c) => self.cliente = Some(Cliente::nuevo(c)),
                Err(_) => {
                    self.soltar(momento);
                    return Novedad::Nada;
                }
            }
        }
        match self.cliente.as_ref().map(Cliente::pedir_panel) {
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
        self.panel = None;
        self.proximo = momento + REINTENTO_NS;
    }

    fn recibir(&mut self, panel: Panel) -> Novedad {
        let texto = if !panel.fallo.is_empty() {
            mando::explicar(&panel.fallo)
        } else if panel.fase == Fase::Conectada {
            format!("Conectada a «{}»", mando::nombre(&panel.ssid))
        } else {
            String::new()
        };
        // La primera respuesta es cómo estaba: no es novedad.
        let primera = self.panel.is_none();
        self.panel = Some(panel);
        if texto == self.dicho {
            return Novedad::Nada;
        }
        self.dicho = texto.clone();
        if primera || texto.is_empty() { Novedad::Nada } else { Novedad::Avisar(texto) }
    }
}
