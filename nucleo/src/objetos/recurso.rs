//! Recurso privilegiado.
//!
//! El recurso raíz da acceso a todo lo privilegiado (aparatos, puertos E/S,
//! memoria física, energía, ACPI, reloj de pared, registro, mediciones,
//! interrupciones de la plataforma, virtualización, pantalla, variables de
//! UEFI, estadísticas del núcleo, errores de hardware). Se entrega solo
//! al primer programa; de él se derivan recursos de una sola parte
//! (`RecursoDerivar`) para repartir a cada manejador lo que necesita y nada
//! más. Cada llamada privilegiada lo comprueba con `exigir`.

use alloc::sync::Arc;

use comun::llamadas::{Error, Manija, TipoObjeto, TipoRecurso, derechos};

use super::{Objeto, Senales, nuevo_id};
use crate::sinc::Una;

/// Recurso privilegiado (raíz o una parte).
pub struct Recurso {
    id: u64,
    senales: Senales,
    tipo: TipoRecurso,
}

static RAIZ: Una<Arc<Recurso>> = Una::new();

impl Recurso {
    /// El recurso raíz (único).
    pub fn raiz() -> Arc<Recurso> {
        RAIZ.obtener_o_iniciar(|| Arc::new(Recurso { id: nuevo_id(), senales: Senales::new(0), tipo: TipoRecurso::Raiz }))
            .clone()
    }

    /// Parte que da este recurso.
    pub fn tipo_recurso(&self) -> TipoRecurso {
        self.tipo
    }

    /// Indica si este recurso permite las operaciones de `tipo`.
    pub fn permite(&self, tipo: TipoRecurso) -> bool {
        self.tipo == TipoRecurso::Raiz || self.tipo == tipo
    }

    /// Deriva un recurso de una sola parte. Del raíz se deriva cualquiera; de
    /// uno derivado, solo el mismo tipo.
    pub fn derivar(&self, tipo: TipoRecurso) -> Result<Arc<Recurso>, Error> {
        if !self.permite(tipo) {
            return Err(Error::SinDerechos);
        }
        Ok(Arc::new(Recurso { id: nuevo_id(), senales: Senales::new(0), tipo }))
    }
}

/// `TipoRecurso` desde su número en la interfaz.
pub fn tipo_desde(numero: u32) -> Result<TipoRecurso, Error> {
    Ok(match numero {
        0 => TipoRecurso::Raiz,
        1 => TipoRecurso::Aparatos,
        2 => TipoRecurso::PuertosEs,
        3 => TipoRecurso::MemoriaFisica,
        4 => TipoRecurso::Energia,
        5 => TipoRecurso::Acpi,
        6 => TipoRecurso::Reloj,
        7 => TipoRecurso::Registro,
        8 => TipoRecurso::Mediciones,
        9 => TipoRecurso::Interrupciones,
        10 => TipoRecurso::Virtualizacion,
        11 => TipoRecurso::Pantalla,
        12 => TipoRecurso::VariablesEfi,
        13 => TipoRecurso::Seguridad,
        14 => TipoRecurso::ErroresHardware,
        15 => TipoRecurso::Hibernacion,
        16 => TipoRecurso::Estadisticas,
        17 => TipoRecurso::Depuracion,
        18 => TipoRecurso::RespaldoMemoria,
        19 => TipoRecurso::Ancla,
        20 => TipoRecurso::Anfitrion,
        _ => return Err(Error::ArgumentoInvalido),
    })
}

/// Comprueba que `manija`, en el proceso actual, sea un recurso que permita
/// `tipo` (el raíz o uno derivado de ese tipo). `SinDerechos` si es un
/// recurso de otra parte.
pub fn exigir(manija: Manija, tipo: TipoRecurso) -> Result<Arc<Recurso>, Error> {
    let proceso = crate::tareas::proceso_actual().ok_or(Error::EstadoIncorrecto)?;
    let recurso = proceso.manijas().obtener_como::<Recurso>(manija, 0)?;
    if !recurso.permite(tipo) {
        return Err(Error::SinDerechos);
    }
    Ok(recurso)
}

impl Objeto for Recurso {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::Recurso
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    /// Si con este recurso se tomó una imagen de hibernación que sigue sin
    /// terminar, el núcleo la cancela (ver la declaración `hibernacion`).
    fn al_cerrar_ultima_manija(&self) {
        crate::energia::hibernacion::recurso_cerrado(self.id);
    }

    fn derechos_por_defecto(&self) -> u32 {
        derechos::DUPLICAR | derechos::TRANSFERIR | derechos::LEER_PROPIEDADES
    }
}
