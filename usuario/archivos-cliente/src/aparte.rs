//! Un hilo propio para el disco. Un servicio del que `archivos` puede depender
//! (una carpeta de red llega por `red`, `wifi` o un módem; un disco, por
//! Thunderbolt) no puede esperarlo en su hilo: los dos quedarían detenidos.
//! Le manda a este lo que hay que hacer y sigue; las tareas se cumplen en orden.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;

use biblioteca::sinc::{Condvar, Mutex};
use biblioteca::tiempo::{Duracion, plazo_en};
use biblioteca::{Error, hilo};

use crate::Cliente;

type Tarea = Box<dyn FnOnce(&Cliente) + Send>;

#[derive(Default)]
struct Cola {
    tareas: VecDeque<Tarea>,
    ocupado: bool,
    cerrada: bool,
}

struct Comun {
    cola: Mutex<Cola>,
    hay: Condvar,
    hecho: Condvar,
}

/// El hilo termina cuando se suelta la última copia y ya no le queda nada.
struct Asa(Arc<Comun>);

impl Drop for Asa {
    fn drop(&mut self) {
        self.0.cola.tomar().cerrada = true;
        self.0.hay.avisar_todos();
    }
}

/// Lo que salió mal en las escrituras de una petición, para contestárselo a
/// quien la hizo. Lo anota la tarea que escribe y lo lee la que contesta, que va
/// detrás en la cola.
#[derive(Clone, Default)]
pub struct Anotado(Arc<Mutex<Option<String>>>);

impl Anotado {
    pub fn anotar(&self, fallo: String) {
        *self.0.tomar() = Some(fallo);
    }

    pub fn tomar(&self) -> Option<String> {
        self.0.tomar().take()
    }
}

#[derive(Clone)]
pub struct Aparte(Arc<Asa>);

impl Aparte {
    pub fn lanzar(nombre: &str, archivos: Cliente) -> Result<Aparte, Error> {
        let comun = Arc::new(Comun { cola: Mutex::new(Cola::default()), hay: Condvar::new(), hecho: Condvar::new() });
        let suyo = Arc::clone(&comun);
        // Sin unirlo: soltar el manejador lo desprende.
        hilo::lanzar(nombre, move || atender(&archivos, &suyo))?;
        Ok(Aparte(Arc::new(Asa(comun))))
    }

    /// Deja la tarea en la cola y vuelve.
    pub fn hacer(&self, tarea: impl FnOnce(&Cliente) + Send + 'static) {
        let comun = &self.0.0;
        comun.cola.tomar().tareas.push_back(Box::new(tarea));
        comun.hay.avisar_todos();
    }

    /// Espera a que se cumpla lo pendiente, para antes de dormir. Con plazo:
    /// `archivos` puede estar esperando a quien llama. `false` si venció.
    pub fn esperar(&self, plazo_ms: u64) -> bool {
        let comun = &self.0.0;
        let plazo = plazo_en(Duracion::desde_ms(plazo_ms));
        let mut cola = comun.cola.tomar();
        while cola.ocupado || !cola.tareas.is_empty() {
            let (guarda, vencio) = comun.hecho.esperar_hasta(cola, plazo);
            cola = guarda;
            if vencio {
                return false;
            }
        }
        true
    }
}

fn atender(archivos: &Cliente, comun: &Comun) -> i64 {
    let mut cola = comun.cola.tomar();
    loop {
        if let Some(tarea) = cola.tareas.pop_front() {
            cola.ocupado = true;
            drop(cola);
            tarea(archivos);
            cola = comun.cola.tomar();
            cola.ocupado = false;
            comun.hecho.avisar_todos();
        } else if cola.cerrada {
            return 0;
        } else {
            cola = comun.hay.esperar(cola);
        }
    }
}
