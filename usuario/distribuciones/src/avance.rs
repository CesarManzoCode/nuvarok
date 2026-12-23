//! Lo que un trabajo va diciendo a quien lo pidió, y si le pidieron que pare.

use alloc::string::String;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use entorno::distribuciones::Avance;
use nv::interfaz::senales;
use nv::tiempo::{Duracion, monotonico, plazo_en};
use nv::{Canal, Error};

/// Lo más seguido que se repite el avance de un mismo paso.
const CADA_NS: i64 = 200_000_000;
/// Lo que dice un trabajo cancelado.
pub const CANCELADO: &str = "cancelado; quedó a medias y se puede volver a empezar";

pub struct Progreso {
    canal: Canal,
    pub cancelar: Arc<AtomicBool>,
    texto: String,
    /// Lo que ya va del paso antes de lo que cuenta `va`.
    pub base: u64,
    hecho: u64,
    total: u64,
    enviado_ns: i64,
}

impl Progreso {
    pub fn nuevo(canal: Canal, cancelar: Arc<AtomicBool>) -> Progreso {
        Progreso { canal, cancelar, texto: String::new(), base: 0, hecho: 0, total: 0, enviado_ns: 0 }
    }

    /// `Err` si el trabajo tiene que parar.
    pub fn seguir(&self) -> Result<(), String> {
        if self.cancelar.load(Ordering::Relaxed) { Err(String::from(CANCELADO)) } else { Ok(()) }
    }

    /// Empieza un paso; `total` 0 = no se sabe cuánto es.
    pub fn paso(&mut self, texto: impl Into<String>, total: u64) -> Result<(), String> {
        self.texto = texto.into();
        (self.base, self.hecho, self.total) = (0, 0, total);
        self.enviar();
        self.seguir()
    }

    /// Por dónde va el paso.
    pub fn va(&mut self, hecho: u64) -> Result<(), String> {
        self.hecho = self.base.saturating_add(hecho);
        if monotonico().saturating_sub(self.enviado_ns) >= CADA_NS {
            self.enviar();
        }
        self.seguir()
    }

    pub fn sumar(&mut self, mas: u64) -> Result<(), String> {
        self.va(self.hecho.saturating_sub(self.base).saturating_add(mas))
    }

    fn enviar(&mut self) {
        self.enviado_ns = monotonico();
        let a = Avance::Paso { texto: self.texto.clone(), hecho: self.hecho, total: self.total };
        // Si quien mira no lee o ya se fue, el trabajo sigue igual.
        let _ = self.canal.escribir(&a.bytes());
    }

    /// El último mensaje: este sí espera a que haya lugar.
    pub fn terminar(self, resultado: Result<(), String>) {
        let bytes = match resultado {
            Ok(()) => Avance::Lista,
            Err(t) => Avance::Fallo(t),
        }
        .bytes();
        let plazo = plazo_en(Duracion::desde_s(30));
        while let Err(Error::DebeEsperar) = self.canal.escribir(&bytes) {
            if self.canal.esperar(senales::ESCRIBIBLE | senales::PAR_CERRADO, plazo).is_err_and(|e| e != Error::Interrumpido) {
                break;
            }
        }
    }
}
