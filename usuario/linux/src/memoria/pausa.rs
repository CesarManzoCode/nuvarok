//! Detener el programa mientras se copia su memoria (`fork`): el hijo tiene que
//! recibirla como estaba en un solo instante. Copiada zona por zona con otros hilos
//! escribiendo, le llegan estructuras a medias, y la libc las recorre al nacer.
//!
//! Cada hilo dice en `Hilo::en_programa` si corre el programa, y después mira `pausa`;
//! quien detiene pone `pausa` y después mira a los hilos. Así nadie se escapa: o el hilo
//! ve la pausa, o se le ve corriendo y se le saca. Los que están dentro de la
//! personalidad siguen, y esperan al volver al programa.

use core::sync::atomic::{AtomicU32, Ordering};

use biblioteca as nv;
use nv::interfaz::PLAZO_INFINITO;
use nv::sinc::{GuardaMutex, Mutex};

use super::EspacioLinux;
use crate::hilo::Hilo;
use crate::proceso::TABLA;

#[derive(Default)]
pub(super) struct Pausa {
    /// Uno a la vez detiene.
    turno: Mutex<()>,
    puesta: AtomicU32,
    /// Cuántas veces salió alguien del programa con la pausa puesta.
    salidas: AtomicU32,
}

/// Mientras exista, ningún otro hilo corre el programa.
pub struct Detenido<'a> {
    pausa: &'a Pausa,
    _turno: GuardaMutex<'a, ()>,
    /// Tampoco avanza quien corre una instrucción aparte (`paso`).
    _paso: GuardaMutex<'a, Option<nv::Memoria>>,
}

impl Drop for Detenido<'_> {
    fn drop(&mut self) {
        self.pausa.puesta.store(0, Ordering::SeqCst);
        despertar(&self.pausa.puesta);
    }
}

fn dormir(donde: &AtomicU32, valor: u32) {
    // Si ya cambió, o llegó un aviso, quien llama vuelve a mirar.
    let _ = nv::llamada::futex_esperar(donde, valor, PLAZO_INFINITO, 0);
}

fn despertar(donde: &AtomicU32) {
    // Sin nadie dormido no hay nada que hacer.
    let _ = nv::llamada::futex_despertar(donde, u32::MAX, 0);
}

impl EspacioLinux {
    /// Saca del programa a los demás hilos que corren en esta memoria, de cualquier
    /// proceso, y no los deja volver. `None`: no hay otros.
    pub fn detener(&self, yo: &Hilo) -> Option<Detenido<'_>> {
        if self.cuantos_lo_usan() <= 1 {
            // Solo este hilo podría crear otro.
            return None;
        }
        let turno = self.pausa.turno.tomar();
        self.pausa.puesta.store(1, Ordering::SeqCst);
        let mut faltan = alloc::vec::Vec::new();
        for h in TABLA.todos().iter().flat_map(|p| p.hilos()) {
            if h.tid == yo.tid || !h.en_programa.load(Ordering::SeqCst) || !core::ptr::eq(&*h.memoria(), self) {
                continue;
            }
            if let Some(n) = h.nucleo.tomar().as_ref() {
                // Si acaba de salir, la consume su próxima entrada.
                let _ = n.expulsar_huesped();
            }
            faltan.push(h);
        }
        loop {
            let vistas = self.pausa.salidas.load(Ordering::SeqCst);
            faltan.retain(|h| h.en_programa.load(Ordering::SeqCst));
            if faltan.is_empty() {
                break;
            }
            dormir(&self.pausa.salidas, vistas);
        }
        let paso = self.paso.tomar();
        Some(Detenido { pausa: &self.pausa, _turno: turno, _paso: paso })
    }

    /// `h` va a correr el programa; si está detenido, espera.
    pub fn al_entrar(&self, h: &Hilo) {
        loop {
            h.en_programa.store(true, Ordering::SeqCst);
            if self.pausa.puesta.load(Ordering::SeqCst) == 0 {
                return;
            }
            self.al_salir(h);
            while self.pausa.puesta.load(Ordering::SeqCst) != 0 {
                dormir(&self.pausa.puesta, 1);
            }
        }
    }

    /// `h` dejó de correr el programa.
    pub fn al_salir(&self, h: &Hilo) {
        h.en_programa.store(false, Ordering::SeqCst);
        if self.pausa.puesta.load(Ordering::SeqCst) != 0 {
            self.pausa.salidas.fetch_add(1, Ordering::SeqCst);
            despertar(&self.pausa.salidas);
        }
    }
}
