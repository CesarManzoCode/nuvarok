//! Un hilo de Linux: su identidad, lo que comparte con otros y su estado de
//! huésped. Lo corre un hilo del núcleo (`procesos::bucle`), que cambia por
//! otro cuando el programa hace `exec`.

use alloc::string::String;
use alloc::sync::{Arc, Weak};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};

use biblioteca as nv;
use nv::sinc::Mutex;
use nv::interfaz::{EstadoHuesped, PLAZO_INFINITO};
use nv::tiempo::Instante;

use crate::archivos::rutas::ContextoRutas;
use crate::descriptores::Tabla;
use crate::espera::Avisable;
use crate::memoria::EspacioLinux;
use crate::proceso::Proceso;
use crate::senales::{Conjunto, SenalesHilo};
use crate::sistema::Credenciales;

/// Con lo que se despierta a un hilo dormido en la personalidad.
pub struct Timbre {
    palabra: AtomicU32,
}

impl Timbre {
    pub const fn nuevo() -> Timbre {
        Timbre { palabra: AtomicU32::new(0) }
    }

    pub fn limpiar(&self) {
        self.palabra.store(0, Ordering::SeqCst);
    }

    pub fn tocar(&self) {
        if self.palabra.swap(1, Ordering::SeqCst) == 0 {
            // Un futex sin nadie esperando no es un error.
            let _ = nv::llamada::futex_despertar(&self.palabra, u32::MAX, 0);
        }
    }

    /// Duerme hasta que lo toquen o venza el plazo. Puede volver antes.
    pub fn dormir(&self, plazo: Option<Instante>) {
        let hasta = plazo.map_or(PLAZO_INFINITO, |p| p.plazo());
        let _ = nv::llamada::futex_esperar(&self.palabra, 0, hasta, 0);
    }

    /// Como `dormir`, prestándole su prioridad a `dueno`, de quien depende.
    pub fn dormir_por(&self, plazo: Option<Instante>, dueno: &nv::Hilo) {
        let hasta = plazo.map_or(PLAZO_INFINITO, |p| p.plazo());
        match nv::llamada::futex_esperar(&self.palabra, 0, hasta, dueno.en_bruto()) {
            Ok(()) | Err(nv::Error::PlazoVencido | nv::Error::Interrumpido | nv::Error::DebeEsperar) => {}
            // Ya terminó, o el préstamo haría un círculo: se espera sin él.
            Err(_) => self.dormir(plazo),
        }
    }
}

impl Avisable for Timbre {
    fn avisar(&self, _eventos: u32) {
        self.tocar();
    }
}

/// Lo que solo toca el propio hilo (o quien lo crea, antes de arrancarlo, y
/// quien lo depura, con él parado).
pub struct EstadoPropio {
    /// Registros con que entra y sale del modo huésped.
    pub huesped: EstadoHuesped,
    /// Número de la llamada en curso (`-1` si no hay): con él se repite.
    pub llamada: i64,
    /// Máscara que `sigsuspend`, `ppoll`, `pselect` y `epoll_pwait` guardan
    /// para reponer al volver al programa.
    pub mascara_guardada: Option<Conjunto>,
}

pub struct Hilo {
    pub tid: i32,
    /// Su número en el espacio de su proceso: el que conoce el programa.
    pub tid_visto: i32,
    pub proceso: Arc<Proceso>,
    propio: UnsafeCell<EstadoPropio>,
    /// El hilo del núcleo que lo corre ahora.
    pub nucleo: Mutex<Option<Arc<nv::Hilo>>>,
    /// Corre el programa, o está por hacerlo (`memoria::pausa`).
    pub en_programa: AtomicBool,
    pub timbre: Arc<Timbre>,
    /// Hay algo que mirar antes de volver al programa (señal, parada, muerte).
    pub mirar: AtomicBool,
    /// Tiene que terminar ya (`exit_group`, `SIGKILL`, `exec` de otro hilo).
    pub morir: AtomicBool,
    pub senales: Mutex<SenalesHilo>,
    /// Lo que de sus señales solo usa `senales`.
    pub senales_internas: Mutex<crate::senales::Internas>,
    /// La memoria en la que corre. Cambia solo en `exec`.
    pub memoria: Mutex<Arc<EspacioLinux>>,
    pub descriptores: Mutex<Arc<Tabla>>,
    pub rutas: Mutex<Arc<ContextoRutas>>,
    pub credenciales: Mutex<Arc<Credenciales>>,
    /// Nombre corto (`prctl(PR_SET_NAME)`), hasta 15 bytes.
    pub nombre: Mutex<String>,
    /// Lo que solo usa `procesos`.
    pub datos: crate::procesos::DatosHilo,
    /// `set_tid_address` / `CLONE_CHILD_CLEARTID`.
    pub limpiar_tid: AtomicU64,
    pub lista_robusta: AtomicU64,
    pub rseq: Mutex<Option<(u64, u32, u32)>>,
    pub nice: AtomicI32,
    /// Política, afinidad y demás (`procesos::planificacion`).
    pub planificacion: Mutex<crate::procesos::planificacion::Planificacion>,
    /// Lo que falta de una llamada que se repite con `restart_syscall`.
    pub reinicio: Mutex<Option<Reinicio>>,
    pub depuracion: Mutex<crate::procesos::ptrace::Depuracion>,
}

/// Continuación de una llamada cortada por una señal sin manejador.
pub type Reinicio = alloc::boxed::Box<dyn FnOnce(&Hilo) -> crate::errno::Res + Send>;

// SEGURIDAD: `propio` es lo único sin sincronizar; lo rige el contrato de
// `EstadoPropio` (solo su hilo, o con él sin correr).
unsafe impl Sync for Hilo {}

/// Todo lo que hace falta para crear uno.
pub struct Partes {
    pub tid: i32,
    pub proceso: Arc<Proceso>,
    pub estado: EstadoHuesped,
    pub memoria: Arc<EspacioLinux>,
    pub descriptores: Arc<Tabla>,
    pub rutas: Arc<ContextoRutas>,
    pub credenciales: Arc<Credenciales>,
    pub nombre: String,
    pub senales: SenalesHilo,
    pub nice: i32,
}

impl Hilo {
    pub fn nuevo(p: Partes) -> Arc<Hilo> {
        Arc::new(Hilo {
            tid: p.tid,
            tid_visto: p.proceso.visto(p.tid),
            proceso: p.proceso,
            propio: UnsafeCell::new(EstadoPropio { huesped: p.estado, llamada: -1, mascara_guardada: None }),
            nucleo: Mutex::new(None),
            en_programa: AtomicBool::new(false),
            timbre: Arc::new(Timbre::nuevo()),
            mirar: AtomicBool::new(false),
            morir: AtomicBool::new(false),
            senales: Mutex::new(p.senales),
            senales_internas: Mutex::new(Default::default()),
            memoria: Mutex::new(p.memoria),
            descriptores: Mutex::new(p.descriptores),
            rutas: Mutex::new(p.rutas),
            credenciales: Mutex::new(p.credenciales),
            nombre: Mutex::new(p.nombre),
            datos: Default::default(),
            limpiar_tid: AtomicU64::new(0),
            lista_robusta: AtomicU64::new(0),
            rseq: Mutex::new(None),
            nice: AtomicI32::new(p.nice),
            planificacion: Mutex::new(Default::default()),
            reinicio: Mutex::new(None),
            depuracion: Mutex::new(Default::default()),
        })
    }

    /// El estado propio.
    ///
    /// # Seguridad
    /// Solo desde el hilo mismo, desde quien lo creó antes de arrancarlo o
    /// desde su depurador con él parado; sin otra referencia viva a la vez.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn propio(&self) -> &mut EstadoPropio {
        // SEGURIDAD: contrato de la función.
        unsafe { &mut *self.propio.get() }
    }

    pub fn timbre_debil(&self) -> Weak<dyn Avisable> {
        let fuerte: Arc<dyn Avisable> = self.timbre.clone();
        Arc::downgrade(&fuerte)
    }

    pub fn debe_morir(&self) -> bool {
        self.morir.load(Ordering::SeqCst)
    }

    /// Hay una señal que atender (o una parada, o la muerte) antes de seguir.
    pub fn senal_por_atender(&self) -> bool {
        self.debe_morir() || self.mirar.load(Ordering::SeqCst) && crate::senales::hay_por_atender(self)
    }

    /// Pide que el hilo pase por `senales::antes_de_volver`, esté donde esté:
    /// dormido en la personalidad o corriendo el programa.
    pub fn despertar(&self) {
        self.mirar.store(true, Ordering::SeqCst);
        self.timbre.tocar();
        if let Some(n) = self.nucleo.tomar().as_ref() {
            // Si ya salió del modo huésped, la expulsión queda pendiente y la
            // consume la próxima entrada; si terminó, no hay a quién expulsar.
            let _ = n.expulsar_huesped();
        }
    }

    /// El número `global` como lo ve su programa (0 = no lo ve).
    pub fn visto(&self, global: i32) -> i32 {
        self.proceso.visto(global)
    }

    /// El número que dio su programa; `ESRCH` si no nombra a nadie.
    pub fn global(&self, visto: i32) -> crate::errno::Res<i32> {
        self.proceso.global(visto).ok_or(crate::errno::Errno::ESRCH)
    }

    pub fn memoria(&self) -> Arc<EspacioLinux> {
        self.memoria.tomar().clone()
    }

    pub fn descriptores(&self) -> Arc<Tabla> {
        self.descriptores.tomar().clone()
    }

    pub fn rutas(&self) -> Arc<ContextoRutas> {
        self.rutas.tomar().clone()
    }

    pub fn credenciales(&self) -> Arc<Credenciales> {
        self.credenciales.tomar().clone()
    }
}
