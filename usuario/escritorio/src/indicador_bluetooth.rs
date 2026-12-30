//! El rótulo de Bluetooth de la barra: si está encendido y la menor batería de
//! lo conectado. Solo mira los avisos del servicio; pulsarlo abre la ventana de
//! Bluetooth, donde se hace todo lo demás.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;

use bluetooth::Cliente;
use bluetooth::cliente::Avisos;
use bluetooth::protocolo::{Aviso, SIN_BATERIA};
use bluetooth_pila::datos::Direccion;
use entorno::sesion;
use entorno::sistema::Sistema;
use nv::Canal;

use biblioteca as nv;

#[derive(Default)]
pub struct Indicador {
    avisos: Option<Avisos>,
    encendido: bool,
    /// Los conectados y su batería.
    conectados: BTreeMap<Direccion, u8>,
}

impl Indicador {
    /// Sin servicio de Bluetooth queda vacío y la barra no muestra nada.
    pub fn nuevo(sistema: &Sistema) -> Indicador {
        let avisos = sistema.canal(sesion::BLUETOOTH).ok().and_then(|c| Cliente::nuevo(c).observar().ok());
        Indicador { avisos, ..Indicador::default() }
    }

    /// Por dónde llegan los avisos, para despertar con ellos.
    pub fn canal(&self) -> Option<&Canal> {
        self.avisos.as_ref().map(|a| &a.0)
    }

    pub fn texto(&self) -> Option<String> {
        if self.avisos.is_none() || !self.encendido {
            return None;
        }
        let menor = self.conectados.values().copied().filter(|b| *b != SIN_BATERIA).min();
        Some(match menor {
            Some(b) => format!("BT {b}%"),
            None if self.conectados.is_empty() => String::from("BT"),
            None => format!("BT ({})", self.conectados.len()),
        })
    }

    pub fn conectados(&self) -> u32 {
        self.conectados.len() as u32
    }

    /// Recoge lo que haya llegado. `true` si cambió algo; `perdido` si el
    /// servicio se fue.
    pub fn atender(&mut self) -> (bool, bool) {
        let Some(avisos) = &self.avisos else { return (false, false) };
        let mut cambio = false;
        for _ in 0..64 {
            match avisos.leer() {
                Ok(Some(Aviso::Estado(e))) => {
                    self.encendido = e.encendido;
                    if !e.listo {
                        self.conectados.clear();
                    }
                    cambio = true;
                }
                Ok(Some(Aviso::Aparato(a))) => {
                    if a.conectado {
                        self.conectados.insert(a.direccion, a.bateria);
                    } else {
                        self.conectados.remove(&a.direccion);
                    }
                    cambio = true;
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => {
                    self.avisos = None;
                    return (true, true);
                }
            }
        }
        (cambio, false)
    }
}
