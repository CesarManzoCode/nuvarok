//! Pila sombra de usuario de cada hilo (I-022).
//!
//! Cada hilo de usuario arranca con su propia pila sombra: memoria anónima
//! del grupo de su proceso, mapeada en su espacio como región de pila sombra
//! (`Espacio::mapear_pila_sombra`): el programa solo puede leerla; la
//! escriben las instrucciones de pila sombra (`call`, `ret`) y el núcleo con
//! `WRUSS`. Las páginas se llenan por demanda.
//!
//! El estado CET de usuario del hilo (`U_CET` y `PL3_SSP`) se guarda y se
//! restaura con el resto de su estado al cambiar de hilo (`planificador`), y
//! se aparta mientras el hilo corre en modo huésped (código de otra
//! personalidad, que no promete respetarla).
//!
//! La palabra de arriba de la pila sombra queda en 0 y el puntero inicial
//! apunta a ella: un `ret` de más (sin su `call`) compara contra 0 y da #CP.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};

use comun::llamadas::{Error, InfoPilaSombra};

use crate::cpu::pila_sombra::{self, SH_STK_EN};
use crate::memoria::ObjetoMemoria;
use crate::sinc::Candado;

/// Tamaño de la pila sombra de usuario de un hilo: el de la pila que da el
/// núcleo a un programa (1 MiB), así nunca se llena antes que la pila de
/// datos de un programa con marcos de al menos 8 bytes. Se llena por demanda.
pub const TAMANO_PILA_SOMBRA_USUARIO: u64 = 1 << 20;

/// Estado de la pila sombra de usuario de un hilo.
pub struct CetHilo {
    /// `U_CET` con que corre el hilo (0 = sin pila sombra; 0 también en huésped).
    u_cet: AtomicU64,
    /// `PL3_SSP` guardado al sacar el hilo de la CPU.
    ssp: AtomicU64,
    /// `U_CET` y `PL3_SSP` del anfitrión mientras el hilo corre en huésped.
    u_cet_anfitrion: AtomicU64,
    ssp_anfitrion: AtomicU64,
    /// Región de la pila sombra en el espacio del proceso.
    base: AtomicU64,
    tamano: AtomicU64,
    memoria: Candado<Option<Arc<ObjetoMemoria>>>,
}

impl CetHilo {
    pub const fn nuevo() -> CetHilo {
        CetHilo {
            u_cet: AtomicU64::new(0),
            ssp: AtomicU64::new(0),
            u_cet_anfitrion: AtomicU64::new(0),
            ssp_anfitrion: AtomicU64::new(0),
            base: AtomicU64::new(0),
            tamano: AtomicU64::new(0),
            memoria: Candado::new(None),
        }
    }

    /// Crea y mapea la pila sombra de usuario del hilo en `espacio`, cargada
    /// a `grupo`. Si la pila sombra de usuario no está elegida o el hilo ya la
    /// tiene, no hace nada. Devuelve si la creó.
    pub fn crear(
        &self,
        espacio: &crate::memoria::Espacio,
        grupo: Arc<super::Grupo>,
    ) -> Result<bool, Error> {
        if !pila_sombra::usuario_activa() || self.memoria.lock().is_some() {
            return Ok(false);
        }
        let memoria = ObjetoMemoria::nueva_anonima_de(TAMANO_PILA_SOMBRA_USUARIO, false, Some(grupo))?;
        let base = espacio.mapear_pila_sombra(&memoria)?;
        let tope = base + TAMANO_PILA_SOMBRA_USUARIO;
        self.base.store(base, Ordering::Release);
        self.tamano.store(TAMANO_PILA_SOMBRA_USUARIO, Ordering::Release);
        self.ssp.store(tope - 8, Ordering::Release);
        self.u_cet.store(SH_STK_EN, Ordering::Release);
        *self.memoria.lock() = Some(memoria);
        pila_sombra::contar_creada_usuario();
        Ok(true)
    }

    /// Quita la pila sombra del espacio (el hilo ya no vuelve a usuario). Con
    /// interrupciones apagadas no se toca el espacio (quitar una región puede
    /// esperar a otras CPU): la región queda hasta que el espacio se destruya
    /// con el proceso.
    pub fn soltar(&self, espacio: &crate::memoria::Espacio) {
        if crate::cpu::registros::leer_rflags() & crate::cpu::registros::rflags::IF == 0 {
            return;
        }
        let memoria = self.memoria.lock().take();
        if let Some(memoria) = memoria {
            espacio.desmapear_pila_sombra(self.base.load(Ordering::Acquire), &memoria);
        }
    }

    /// Fin (exclusivo) de la región de la pila sombra de usuario.
    pub fn fin(&self) -> u64 {
        self.base.load(Ordering::Acquire) + self.tamano.load(Ordering::Acquire)
    }

    /// El hilo corre con pila sombra (ahora: en huésped no).
    pub fn activa(&self) -> bool {
        self.u_cet.load(Ordering::Acquire) & SH_STK_EN != 0
    }

    /// Guarda `PL3_SSP` del hilo que sale de la CPU (interrupciones apagadas).
    pub(super) fn guardar_de_cpu(&self) {
        if self.activa() {
            self.ssp.store(pila_sombra::leer_pl3(), Ordering::Release);
        }
    }

    /// Carga `U_CET` y `PL3_SSP` del hilo que entra a la CPU (interrupciones apagadas).
    pub(super) fn cargar_en_cpu(&self) {
        // SEGURIDAD: lo exige la función; los valores son de este hilo.
        unsafe { pila_sombra::cargar_usuario(self.u_cet.load(Ordering::Acquire), self.ssp.load(Ordering::Acquire)) };
    }

    /// El hilo actual entra al modo huésped: aparta su estado CET de usuario
    /// y corre el huésped sin pila sombra. Interrupciones apagadas.
    pub fn entrar_huesped(&self) {
        let u_cet = self.u_cet.swap(0, Ordering::AcqRel);
        self.u_cet_anfitrion.store(u_cet, Ordering::Release);
        if u_cet & SH_STK_EN != 0 {
            self.ssp_anfitrion.store(pila_sombra::leer_pl3(), Ordering::Release);
        }
        // SEGURIDAD: hilo actual, interrupciones apagadas (lo exige la función).
        unsafe { pila_sombra::cargar_usuario(0, 0) };
    }

    /// El hilo actual sale del modo huésped: vuelve su estado CET de usuario.
    /// Interrupciones apagadas.
    pub fn salir_huesped(&self) {
        let u_cet = self.u_cet_anfitrion.swap(0, Ordering::AcqRel);
        let ssp = self.ssp_anfitrion.load(Ordering::Acquire);
        self.u_cet.store(u_cet, Ordering::Release);
        self.ssp.store(ssp, Ordering::Release);
        // SEGURIDAD: hilo actual, interrupciones apagadas; los valores son
        // los que tenía el anfitrión al entrar al huésped.
        unsafe { pila_sombra::cargar_usuario(u_cet, ssp) };
    }

    /// Descripción para `HiloPilaSombra`. `actual`: el hilo es el que llama
    /// (su puntero está en `PL3_SSP`).
    pub fn info(&self, actual: bool) -> InfoPilaSombra {
        let activa = self.activa();
        let ssp = if activa && actual { pila_sombra::leer_pl3() } else { self.ssp.load(Ordering::Acquire) };
        InfoPilaSombra {
            base: self.base.load(Ordering::Acquire),
            tamano: self.tamano.load(Ordering::Acquire),
            ssp,
            activa: u32::from(activa),
            _relleno: 0,
        }
    }
}
