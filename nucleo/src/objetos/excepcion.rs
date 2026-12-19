//! Objeto excepción: una excepción de un hilo entregada por un canal de
//! excepciones (I-011, sección 5).
//!
//! El hilo que falló queda detenido mientras exista alguna manija de este
//! objeto. Al cerrarse la última, se activa `SENALADO` y el hilo continúa: si
//! el manejador marcó la propiedad `PROPIEDAD_EXCEPCION_RESUELTA`, vuelve a
//! correr con su estado (quizá modificado); si no, la excepción pasa al
//! siguiente manejador.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};

use comun::llamadas::{TipoObjeto, derechos, senales};

use super::{Objeto, Senales, nuevo_id};
use crate::avisos;
use crate::tareas::Hilo;

/// Excepción pendiente de un hilo.
pub struct Excepcion {
    id: u64,
    senales: Senales,
    hilo: Arc<Hilo>,
    datos: avisos::Excepcion,
    /// 1 = primera oportunidad (depurador), 2 = segunda.
    oportunidad: u32,
    resuelta: AtomicBool,
}

impl Excepcion {
    pub fn nueva(hilo: Arc<Hilo>, datos: avisos::Excepcion, oportunidad: u32) -> Arc<Excepcion> {
        Arc::new(Excepcion {
            id: nuevo_id(),
            senales: Senales::new(0),
            hilo,
            datos,
            oportunidad,
            resuelta: AtomicBool::new(false),
        })
    }

    pub fn hilo(&self) -> &Arc<Hilo> {
        &self.hilo
    }

    pub fn datos(&self) -> &avisos::Excepcion {
        &self.datos
    }

    pub fn oportunidad(&self) -> u32 {
        self.oportunidad
    }

    pub fn resuelta(&self) -> bool {
        self.resuelta.load(Ordering::Acquire)
    }

    pub fn fijar_resuelta(&self, resuelta: bool) {
        self.resuelta.store(resuelta, Ordering::Release);
    }
}

impl Objeto for Excepcion {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::Excepcion
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn id_relacionado(&self) -> u64 {
        Objeto::id(&*self.hilo)
    }

    fn al_cerrar_ultima_manija(&self) {
        self.senales.activar(senales::SENALADO);
    }

    fn derechos_por_defecto(&self) -> u32 {
        derechos::TRANSFERIR | derechos::ESPERAR | derechos::LEER_PROPIEDADES | derechos::ESCRIBIR_PROPIEDADES
    }
}
