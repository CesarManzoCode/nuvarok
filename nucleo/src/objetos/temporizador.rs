//! Temporizador de usuario (`TemporizadorCrear`).
//!
//! Envuelve un `reloj::temporizadores::Temporizador`. Al vencer activa
//! `VENCIDO` y, si se creó con `TEMPORIZADOR_AVISA`, envía un aviso al hilo
//! elegido con el identificador del temporizador como dato. Armarlo o
//! cancelarlo limpia `VENCIDO`.
//!
//! La función de vencimiento corre en la interrupción del reloj: no pide
//! memoria ni suelta referencias. Usa el hilo del aviso con el candado
//! `aviso` tomado, así que `al_cerrar_ultima_manija` (que lo suelta) nunca lo
//! libera mientras se usa.

use alloc::sync::Arc;

use comun::llamadas::{Error, Instante, TipoObjeto, derechos, senales};

use super::{Objeto, Senales, nuevo_id};
use crate::reloj::temporizadores::Temporizador;
use crate::sinc::Candado;
use crate::tareas::Hilo;

/// Temporizador de usuario.
pub struct TemporizadorUsuario {
    temporizador: Temporizador,
    id: u64,
    senales: Senales,
    /// Hilo y número de aviso que se envía en cada vencimiento.
    aviso: Candado<Option<(Arc<Hilo>, u32)>>,
}

impl TemporizadorUsuario {
    /// Temporizador nuevo, desarmado; con `aviso`, cada vencimiento envía ese aviso a ese hilo.
    pub fn nuevo(aviso: Option<(Arc<Hilo>, u32)>) -> Arc<TemporizadorUsuario> {
        Arc::new(TemporizadorUsuario {
            temporizador: Temporizador::new(),
            id: nuevo_id(),
            senales: Senales::new(0),
            aviso: Candado::new(aviso),
        })
    }

    /// Arma (o rearma) el temporizador para `plazo` con `holgura_ns`.
    pub fn armar(self: &Arc<Self>, plazo: Instante, holgura_ns: u64) {
        self.senales.limpiar(senales::VENCIDO);
        self.temporizador.armar(plazo, holgura_ns, vencer, Arc::as_ptr(self) as usize);
    }

    /// Cancela el temporizador.
    pub fn cancelar(&self) {
        self.temporizador.cancelar();
        self.senales.limpiar(senales::VENCIDO);
    }
}

/// Función de vencimiento: corre en la interrupción del reloj.
fn vencer(dato: usize) {
    // SEGURIDAD: `dato` es la dirección del `TemporizadorUsuario` dentro de su
    // `Arc`; el temporizador del reloj vive dentro de él y se cancela (esperando
    // a esta función si está corriendo) antes de que se libere, así que
    // mientras esta función corre el objeto existe.
    let temporizador = unsafe { &*(dato as *const TemporizadorUsuario) };
    temporizador.senales.activar(senales::VENCIDO);
    let aviso = temporizador.aviso.lock();
    if let Some((hilo, numero)) = aviso.as_ref() {
        // Si el hilo ya terminó, el aviso no tiene a quién llegar.
        let _ = crate::avisos::enviar(hilo, *numero, temporizador.id, 0);
    }
}

impl Objeto for TemporizadorUsuario {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::Temporizador
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn al_cerrar_ultima_manija(&self) {
        self.temporizador.cancelar();
        let hilo = self.aviso.lock().take();
        drop(hilo);
    }

    fn derechos_por_defecto(&self) -> u32 {
        derechos::DUPLICAR
            | derechos::TRANSFERIR
            | derechos::ESPERAR
            | derechos::ESCRIBIR
            | derechos::LEER_PROPIEDADES
            | derechos::ESCRIBIR_PROPIEDADES
    }
}

impl Drop for TemporizadorUsuario {
    fn drop(&mut self) {
        // Antes de liberar nada: la función de vencimiento usa este objeto.
        self.temporizador.cancelar();
    }
}

/// Error si un número de aviso no es válido para un temporizador.
pub fn validar_numero_aviso(numero: u32) -> Result<(), Error> {
    if (1..=63).contains(&numero) {
        Ok(())
    } else {
        Err(Error::ArgumentoInvalido)
    }
}
