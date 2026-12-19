//! Eventos y pares de eventos: objetos que solo tienen señales.
//!
//! Un `Evento` sirve para avisar entre hilos o procesos con `ObjetoSenalar`.
//! Un `ParEventos` son dos objetos unidos: `ObjetoSenalarPar` cambia las
//! señales del otro, y cuando se cierra la última manija de uno, el otro
//! recibe `PAR_CERRADO`.

use alloc::sync::{Arc, Weak};
use core::sync::atomic::{AtomicBool, Ordering};

use comun::llamadas::{Error, TipoObjeto, derechos};

use super::{Objeto, Senales, nuevo_id};
use crate::sinc::Una;

/// Evento.
pub struct Evento {
    id: u64,
    senales: Senales,
}

impl Evento {
    pub fn nuevo() -> Arc<Evento> {
        Arc::new(Evento { id: nuevo_id(), senales: Senales::new(0) })
    }

    /// Evento con señales iniciales (lo usan otras piezas del núcleo).
    pub fn con_senales(iniciales: u32) -> Arc<Evento> {
        Arc::new(Evento { id: nuevo_id(), senales: Senales::new(iniciales) })
    }
}

impl Objeto for Evento {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::Evento
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn derechos_por_defecto(&self) -> u32 {
        derechos::DUPLICAR
            | derechos::TRANSFERIR
            | derechos::ESPERAR
            | derechos::SENALAR
            | derechos::LEER_PROPIEDADES
            | derechos::ESCRIBIR_PROPIEDADES
    }
}

/// Un lado de un par de eventos.
pub struct ParEventos {
    id: u64,
    id_par: u64,
    senales: Senales,
    par: Una<Weak<ParEventos>>,
    /// Ya se avisó al otro lado que este se cerró.
    avisado: AtomicBool,
}

impl ParEventos {
    /// Crea los dos lados.
    pub fn crear_par() -> (Arc<ParEventos>, Arc<ParEventos>) {
        let id_a = nuevo_id();
        let id_b = nuevo_id();
        let a = Arc::new(ParEventos { id: id_a, id_par: id_b, senales: Senales::new(0), par: Una::new(), avisado: AtomicBool::new(false) });
        let b = Arc::new(ParEventos { id: id_b, id_par: id_a, senales: Senales::new(0), par: Una::new(), avisado: AtomicBool::new(false) });
        if a.par.iniciar(Arc::downgrade(&b)).is_err() || b.par.iniciar(Arc::downgrade(&a)).is_err() {
            panic!("evento: par recién creado ya estaba unido");
        }
        (a, b)
    }

    /// Avisa al otro lado (una sola vez) que este se cerró.
    fn avisar_cierre(&self) {
        if self.avisado.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(par) = self.par.intentar_obtener().and_then(Weak::upgrade) {
            par.senales.activar(comun::llamadas::senales::PAR_CERRADO);
        }
    }

    /// El otro lado, si sigue abierto.
    pub fn par(&self) -> Result<Arc<ParEventos>, Error> {
        if self.senales.estado() & comun::llamadas::senales::PAR_CERRADO != 0 {
            return Err(Error::ParCerrado);
        }
        self.par.intentar_obtener().and_then(Weak::upgrade).ok_or(Error::ParCerrado)
    }
}

impl Objeto for ParEventos {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::ParEventos
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn id_relacionado(&self) -> u64 {
        self.id_par
    }

    fn al_cerrar_ultima_manija(&self) {
        self.avisar_cierre();
    }

    fn derechos_por_defecto(&self) -> u32 {
        derechos::DUPLICAR
            | derechos::TRANSFERIR
            | derechos::ESPERAR
            | derechos::SENALAR
            | derechos::SENALAR_PAR
            | derechos::LEER_PROPIEDADES
            | derechos::ESCRIBIR_PROPIEDADES
    }
}

impl Drop for ParEventos {
    fn drop(&mut self) {
        // Un lado que nunca tuvo manijas también avisa al otro al liberarse.
        self.avisar_cierre();
    }
}
