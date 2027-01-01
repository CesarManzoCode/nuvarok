//! Un proceso de Linux (su grupo de hilos), la tabla de todos los de esta
//! personalidad y los grupos y sesiones a que pertenecen.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};

use biblioteca::sinc::Mutex;
use biblioteca::tiempo::Instante;

use crate::espera::Cola;
use crate::hilo::Hilo;
use crate::mundo::Mundo;
use crate::procesos::espacios::EspacioPid;
use crate::senales::{Acciones, Pendientes};
use crate::sistema::{Limites, RelojesProceso};
use crate::terminal::Terminal;

/// En qué está un proceso para quien lo espera (`wait4`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Situacion {
    Vivo,
    /// Parado por esta señal.
    Parado(i32),
    /// Ya terminó; el estado como lo da `wait4`. Sigue en la tabla hasta que
    /// su padre lo recoja.
    Zombi(i32),
}

/// Tiempos de procesador, en nanosegundos.
#[derive(Clone, Copy, Debug, Default)]
pub struct Tiempos {
    pub usuario: u64,
    pub sistema: u64,
}

/// Lo que un proceso leyó y escribió, para `/proc/<pid>/io`.
#[derive(Default)]
pub struct ContadoresEs {
    pub leidos: AtomicU64,
    pub escritos: AtomicU64,
    pub lecturas: AtomicU64,
    pub escrituras: AtomicU64,
}

pub struct Proceso {
    pub pid: i32,
    /// Su espacio de procesos (`None` = el de la distribución) y su número en él.
    pub espacio: Option<Arc<EspacioPid>>,
    pub pid_visto: i32,
    pub mundo: Arc<Mundo>,
    pub padre: AtomicI32,
    pub grupo: AtomicI32,
    pub sesion: AtomicI32,
    pub hilos: Mutex<Vec<Arc<Hilo>>>,
    pub situacion: Mutex<Situacion>,
    /// Cambios de situación que el padre todavía no vio con `WUNTRACED` o `WCONTINUED`.
    pub parada_sin_ver: AtomicBool,
    pub continuo_sin_ver: AtomicBool,
    /// Despierta cuando un hijo suyo cambia de situación.
    pub hijos_cambiaron: Cola,
    /// Despierta cuando él mismo termina (pidfd) o suelta la memoria del
    /// padre (`vfork`).
    pub cambio: Cola,
    /// Lo que solo usa `procesos`.
    pub datos: crate::procesos::DatosProceso,
    /// Señal con que le avisa a su padre al terminar (0 = ninguna).
    pub senal_salida: AtomicI32,
    pub acciones: Mutex<Arc<Mutex<Acciones>>>,
    pub pendientes: Mutex<Pendientes>,
    /// Despierta cuando le llega una señal (`signalfd`, `sigwait`).
    pub llegada: Cola,
    /// Terminal de control.
    pub terminal: Mutex<Option<Arc<Terminal>>>,
    pub limites: Mutex<Limites>,
    pub relojes: Mutex<RelojesProceso>,
    /// Ruta del programa dentro de su distribución y argumentos, para `/proc`.
    pub ejecutable: Mutex<String>,
    /// La grabación de mediciones en la que ya se dijo cuál es.
    pub medido: AtomicU32,
    pub argumentos: Mutex<Vec<u8>>,
    pub entorno: Mutex<Vec<u8>>,
    pub inicio: Instante,
    /// Tiempos de los hilos que ya terminaron y de los hijos recogidos.
    pub tiempos_idos: Mutex<Tiempos>,
    pub tiempos_hijos: Mutex<Tiempos>,
    /// Ya hizo `exec` (cambia lo que `setpgid` permite).
    pub ejecuto: AtomicBool,
    pub cosechador: AtomicBool,
    pub no_privilegios_nuevos: AtomicBool,
    pub volcable: AtomicU32,
    pub senal_muerte_padre: AtomicI32,
    pub personalidad: AtomicU64,
    /// Código decidido por `exit_group` o una señal; el primero gana.
    pub saliendo: Mutex<Option<i32>>,
    /// El vector auxiliar que puso `execve`, para `/proc/<pid>/auxv`.
    pub auxv: Mutex<Vec<u8>>,
    /// `oom_score_adj` y `loginuid` (`u32::MAX` = sin fijar); los heredan los hijos.
    pub ajuste_oom: AtomicI32,
    /// `coredump_filter`; también se hereda.
    pub filtro_volcado: AtomicU32,
    pub uid_inicio: AtomicU32,
    pub es: ContadoresEs,
}

/// Lo que cambia de un proceso nuevo a otro.
pub struct Partes {
    /// Con número ya en `espacio`.
    pub pid: i32,
    pub espacio: Option<Arc<EspacioPid>>,
    pub mundo: Arc<Mundo>,
    pub padre: i32,
    pub grupo: i32,
    pub sesion: i32,
    pub senal_salida: i32,
    pub acciones: Arc<Mutex<Acciones>>,
    pub terminal: Option<Arc<Terminal>>,
    pub limites: Limites,
    pub ejecutable: String,
    pub argumentos: Vec<u8>,
    pub entorno: Vec<u8>,
}

impl Proceso {
    pub fn nuevo(p: Partes) -> Arc<Proceso> {
        Arc::new(Proceso {
            pid: p.pid,
            pid_visto: p.espacio.as_ref().map_or(p.pid, |e| e.visto(p.pid)),
            espacio: p.espacio,
            mundo: p.mundo,
            padre: AtomicI32::new(p.padre),
            grupo: AtomicI32::new(p.grupo),
            sesion: AtomicI32::new(p.sesion),
            hilos: Mutex::new(Vec::new()),
            situacion: Mutex::new(Situacion::Vivo),
            parada_sin_ver: AtomicBool::new(false),
            continuo_sin_ver: AtomicBool::new(false),
            hijos_cambiaron: Cola::nueva(),
            cambio: Cola::nueva(),
            datos: Default::default(),
            senal_salida: AtomicI32::new(p.senal_salida),
            acciones: Mutex::new(p.acciones),
            pendientes: Mutex::new(Pendientes::default()),
            llegada: Cola::nueva(),
            terminal: Mutex::new(p.terminal),
            limites: Mutex::new(p.limites),
            relojes: Mutex::new(RelojesProceso::default()),
            ejecutable: Mutex::new(p.ejecutable),
            medido: AtomicU32::new(0),
            argumentos: Mutex::new(p.argumentos),
            entorno: Mutex::new(p.entorno),
            inicio: Instante::ahora(),
            tiempos_idos: Mutex::new(Tiempos::default()),
            tiempos_hijos: Mutex::new(Tiempos::default()),
            ejecuto: AtomicBool::new(false),
            cosechador: AtomicBool::new(false),
            no_privilegios_nuevos: AtomicBool::new(false),
            volcable: AtomicU32::new(1),
            senal_muerte_padre: AtomicI32::new(0),
            personalidad: AtomicU64::new(0),
            saliendo: Mutex::new(None),
            auxv: Mutex::new(Vec::new()),
            ajuste_oom: AtomicI32::new(0),
            filtro_volcado: AtomicU32::new(0x33),
            uid_inicio: AtomicU32::new(u32::MAX),
            es: ContadoresEs::default(),
        })
    }

    /// Cómo ve este proceso el número `global`; 0 si no lo ve.
    pub fn visto(&self, global: i32) -> i32 {
        self.espacio.as_ref().map_or(global, |e| e.visto(global))
    }

    /// Qué número es el que este proceso llama `visto`; `None` si ninguno.
    pub fn global(&self, visto: i32) -> Option<i32> {
        self.espacio.as_ref().map_or(Some(visto), |e| e.global(visto))
    }

    pub fn es_zombi(&self) -> bool {
        matches!(*self.situacion.tomar(), Situacion::Zombi(_))
    }

    /// Copia de la lista de hilos.
    pub fn hilos(&self) -> Vec<Arc<Hilo>> {
        self.hilos.tomar().clone()
    }

    /// El hilo principal o, si ya terminó, cualquiera.
    pub fn hilo_principal(&self) -> Option<Arc<Hilo>> {
        let hilos = self.hilos.tomar();
        hilos.iter().find(|h| h.tid == self.pid).or_else(|| hilos.first()).cloned()
    }
}

/// Todos los procesos e hilos, de todas las distribuciones de la sesión.
pub struct TablaProcesos {
    procesos: Mutex<BTreeMap<i32, Arc<Proceso>>>,
    hilos: Mutex<BTreeMap<i32, Weak<Hilo>>>,
    siguiente: AtomicI32,
}

/// Mayor número de proceso, como `/proc/sys/kernel/pid_max`.
pub const PID_MAXIMO: i32 = 4_194_304;

pub static TABLA: TablaProcesos =
    TablaProcesos { procesos: Mutex::new(BTreeMap::new()), hilos: Mutex::new(BTreeMap::new()), siguiente: AtomicI32::new(2) };

impl TablaProcesos {
    /// Un número que no usa ningún proceso, hilo, grupo ni sesión.
    pub fn numero_nuevo(&self) -> i32 {
        loop {
            let n = self.siguiente.fetch_add(1, Ordering::Relaxed);
            if n <= 1 || n >= PID_MAXIMO {
                self.siguiente.store(300, Ordering::Relaxed);
                continue;
            }
            let usado = self.hilos.tomar().contains_key(&n)
                || self.procesos.tomar().values().any(|p| {
                    p.pid == n || p.grupo.load(Ordering::Relaxed) == n || p.sesion.load(Ordering::Relaxed) == n
                });
            if !usado {
                return n;
            }
        }
    }

    pub fn agregar(&self, p: &Arc<Proceso>) {
        self.procesos.tomar().insert(p.pid, p.clone());
    }

    pub fn quitar(&self, pid: i32) {
        let p = self.procesos.tomar().remove(&pid);
        crate::procesos::informe::olvidar(pid);
        if let Some(p) = p {
            self.soltar_numeros(&p);
        }
    }

    /// Lo saca quien lo recoge. `false`: otro lo recogió antes.
    pub fn recoger(&self, p: &Arc<Proceso>) -> bool {
        let mut procesos = self.procesos.tomar();
        let esta = procesos.get(&p.pid).is_some_and(|q| Arc::ptr_eq(p, q));
        if esta {
            procesos.remove(&p.pid);
            crate::procesos::informe::olvidar(p.pid);
        }
        drop(procesos);
        if esta {
            self.soltar_numeros(p);
        }
        esta
    }

    /// `p` salió de la tabla: los números que ya nadie usa dejan su espacio.
    fn soltar_numeros(&self, p: &Proceso) {
        let Some(e) = &p.espacio else { return };
        for n in [p.pid, p.grupo.load(Ordering::Relaxed), p.sesion.load(Ordering::Relaxed)] {
            let usado = self.procesos.tomar().values().any(|q| {
                q.pid == n || q.grupo.load(Ordering::Relaxed) == n || q.sesion.load(Ordering::Relaxed) == n
            });
            if !usado {
                e.olvidar(n);
            }
        }
    }

    pub fn agregar_hilo(&self, h: &Arc<Hilo>) {
        self.hilos.tomar().insert(h.tid, Arc::downgrade(h));
    }

    pub fn quitar_hilo(&self, tid: i32) {
        self.hilos.tomar().remove(&tid);
    }

    pub fn proceso(&self, pid: i32) -> Option<Arc<Proceso>> {
        self.procesos.tomar().get(&pid).cloned()
    }

    pub fn hilo(&self, tid: i32) -> Option<Arc<Hilo>> {
        self.hilos.tomar().get(&tid).and_then(Weak::upgrade)
    }

    pub fn todos(&self) -> Vec<Arc<Proceso>> {
        self.procesos.tomar().values().cloned().collect()
    }

    pub fn hijos_de(&self, pid: i32) -> Vec<Arc<Proceso>> {
        self.procesos.tomar().values().filter(|p| p.padre.load(Ordering::Relaxed) == pid).cloned().collect()
    }

    pub fn del_grupo(&self, grupo: i32) -> Vec<Arc<Proceso>> {
        self.procesos.tomar().values().filter(|p| p.grupo.load(Ordering::Relaxed) == grupo).cloned().collect()
    }

    pub fn de_la_sesion(&self, sesion: i32) -> Vec<Arc<Proceso>> {
        self.procesos.tomar().values().filter(|p| p.sesion.load(Ordering::Relaxed) == sesion).cloned().collect()
    }
}
