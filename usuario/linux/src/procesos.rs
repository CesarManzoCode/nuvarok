//! Hilos y procesos: el bucle que corre un programa, cargarlo, `fork` y
//! `clone`, terminar, esperar a los hijos, `futex` y planificación.
//!
//! Declaración: `docs/declaraciones/linux-procesos.md`.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU64};

use biblioteca::sinc::Mutex;

pub mod bucle;
pub mod carga;
pub mod copia;
pub mod entrar;
pub mod espacios;
pub mod fin;
pub mod futex;
pub mod informe;
pub mod landlock;
pub mod llamadas;
pub mod nacer;
pub mod planificacion;
pub mod prctl;
pub mod ptrace;
pub mod rseq;
pub mod seccomp;
pub mod uno;
pub mod yama;

pub use llamadas::atender;

/// Lo que de cada hilo solo usa este módulo.
#[derive(Default)]
pub struct DatosHilo {
    /// Con qué terminó (`exit`), como lo da `wait4`.
    pub codigo: AtomicI32,
    /// Ya no usa la memoria con que nació: quien hizo `vfork` puede seguir.
    pub solto_memoria: AtomicBool,
    pub filtros: Mutex<seccomp::Estado>,
    /// Lo que se prohibió a sí mismo o heredó prohibido.
    pub dominio: Mutex<Option<Arc<landlock::Dominio>>>,
    /// Hay algo que mirar antes de cada llamada (`filtros` o `desvio`).
    pub vigilado: AtomicBool,
    /// `PR_SET_SYSCALL_USER_DISPATCH`.
    pub desvio: Mutex<Option<prctl::Desvio>>,
    /// `PR_SET_TIMERSLACK` (0 = el de fábrica).
    pub holgura: AtomicU64,
    pub espacios: Mutex<espacios::Espacios>,
    /// Qué está haciendo, desde cuándo y con qué, para `informe`.
    pub en: AtomicI64,
    pub desde: AtomicU64,
    pub argumentos: [AtomicU64; 2],
}

/// Lo que de cada proceso solo usa este módulo.
#[derive(Default)]
pub struct DatosProceso {
    /// Con qué salió su hilo principal, si salió antes que otros.
    pub codigo_principal: AtomicI32,
    /// Un hilo está haciendo `exec` y los demás se van.
    pub ejecutando: AtomicBool,
    /// Quién sigue con el programa nuevo: lo arranca el hilo del núcleo viejo.
    pub relevo: Mutex<Option<Arc<crate::hilo::Hilo>>>,
    /// Usuario real, para cuando ya no queden hilos.
    pub uid: AtomicU32,
    /// `PR_SET_THP_DISABLE` y `PR_MCE_KILL`, que se guardan y se devuelven.
    pub sin_paginas_grandes: AtomicBool,
    pub fallo_memoria: AtomicU32,
    /// `PR_SET_PTRACER`.
    pub rastreador: Mutex<yama::Permitido>,
}
