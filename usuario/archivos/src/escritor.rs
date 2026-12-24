//! El hilo que escribe en un disco mientras el servicio sigue atendiendo.
//!
//! Tiene su propia conexión con el disco y no toca nada del servicio: recibe
//! una copia de los bloques, los escribe y dice hasta dónde llegó. Hay un solo
//! encargo a la vez, y quien lo da no escribe ni vacía el aparato por su cuenta
//! hasta recogerlo (ver `bloques`).

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca::sinc::{Condvar, Mutex};
use biblioteca::{Error, Puerto, hilo};
use comun::bloques::{AparatoBloques, ErrorBloques};

/// Qué hacer si el escritor no ha terminado.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Espera {
    /// Nada: se recoge después.
    No,
    /// Esperar a que escriba todo.
    Todo,
    /// Esperar solo el tramo que está escribiendo; lo demás no se escribe.
    Cortar,
}

/// Bloques seguidos: el primero y sus bytes.
pub(crate) type Tramo = (u64, Vec<u8>);

enum Encargo {
    Ninguno,
    Por(Vec<Tramo>),
    EnCurso,
    /// Cuántos tramos escribió y con qué falló el siguiente.
    Hecho(usize, Option<ErrorBloques>),
    /// El hilo termina.
    Fin,
}

struct Comun {
    encargo: Mutex<Encargo>,
    /// Hay un encargo, o hay que terminar.
    hay: Condvar,
    hecho: Condvar,
    /// Alguien espera el encargo: se deja en el tramo que se está escribiendo.
    cortar: AtomicBool,
}

pub(crate) struct Escritor {
    comun: Arc<Comun>,
}

impl Escritor {
    /// Al terminar cada encargo se encola en `puerto` un paquete con `clave`.
    pub fn nuevo(aparato: Box<dyn AparatoBloques + Send>, puerto: Arc<Puerto>, clave: u64) -> Result<Escritor, Error> {
        let comun = Arc::new(Comun {
            encargo: Mutex::new(Encargo::Ninguno),
            hay: Condvar::new(),
            hecho: Condvar::new(),
            cortar: AtomicBool::new(false),
        });
        let suyo = comun.clone();
        hilo::lanzar("archivos-escritor", move || escribir_encargos(&suyo, aparato, &puerto, clave))?.desprender();
        Ok(Escritor { comun })
    }

    /// Da un encargo; el anterior ya se recogió.
    pub fn encargar(&self, tramos: Vec<Tramo>) {
        self.comun.cortar.store(false, Ordering::Release);
        *self.comun.encargo.tomar() = Encargo::Por(tramos);
        self.comun.hay.avisar_uno();
    }

    /// Lo que se hizo del encargo: cuántos tramos se escribieron y el fallo que
    /// lo paró. `None` si sigue (solo con `Espera::No`).
    pub fn recoger(&self, espera: Espera) -> Option<(usize, Option<ErrorBloques>)> {
        if espera == Espera::Cortar {
            self.comun.cortar.store(true, Ordering::Release);
        }
        let mut encargo = self.comun.encargo.tomar();
        loop {
            if let Encargo::Hecho(escritos, fallo) = *encargo {
                *encargo = Encargo::Ninguno;
                return Some((escritos, fallo));
            }
            if espera == Espera::No {
                return None;
            }
            encargo = self.comun.hecho.esperar(encargo);
        }
    }
}

impl Drop for Escritor {
    fn drop(&mut self) {
        *self.comun.encargo.tomar() = Encargo::Fin;
        self.comun.hay.avisar_uno();
    }
}

fn escribir_encargos(comun: &Comun, mut aparato: Box<dyn AparatoBloques + Send>, puerto: &Puerto, clave: u64) -> i64 {
    loop {
        let mut encargo = comun.encargo.tomar();
        let tramos = loop {
            match core::mem::replace(&mut *encargo, Encargo::EnCurso) {
                Encargo::Por(tramos) => break tramos,
                Encargo::Fin => return 0,
                otro => {
                    *encargo = otro;
                    encargo = comun.hay.esperar(encargo);
                }
            }
        };
        drop(encargo);
        let mut escritos = 0;
        let mut fallo = None;
        for (bloque, datos) in &tramos {
            // El primero se escribe siempre: quien espera, avanza.
            if escritos > 0 && comun.cortar.load(Ordering::Acquire) {
                break;
            }
            if let Err(e) = aparato.escribir(*bloque, datos) {
                fallo = Some(e);
                break;
            }
            escritos += 1;
        }
        let mut encargo = comun.encargo.tomar();
        if matches!(*encargo, Encargo::Fin) {
            return 0;
        }
        *encargo = Encargo::Hecho(escritos, fallo);
        drop(encargo);
        comun.hecho.avisar_uno();
        // Solo despierta al servicio; si no cabe, él vuelve a mirar por su cuenta.
        let _ = puerto.encolar_usuario(clave, [0; 4]);
    }
}
