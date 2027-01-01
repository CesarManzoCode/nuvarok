//! `fork`, `vfork`, `clone`, `clone3` y el primer proceso de un trabajo.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use biblioteca::interfaz::EstadoHuesped;
use biblioteca::sinc::Mutex;

use super::bucle::{self, Comienzo};
use super::{carga, espacios, landlock, planificacion, ptrace, seccomp};
use crate::archivo::{Abierto, o};
use crate::archivos::rutas::ContextoRutas;
use crate::descriptores::Tabla;
use crate::errno::{Errno, Res};
use crate::espera::{self, ev};
use crate::hilo::{self, Hilo};
use crate::memoria::EspacioLinux;
use crate::mundo::Mundo;
use crate::proceso::{self, Proceso, TABLA};
use crate::senales::entrega::Vectorial;
use crate::senales::{Accion, Acciones, PilaAlterna, SenalesHilo, num};
use crate::sistema::{Credenciales, Limites, limite, vdso};
use crate::terminal::Terminal;
use crate::usuario;

/// `CLONE_*`.
pub mod clon {
    pub const SENAL: u64 = 0xff;
    pub const VM: u64 = 0x100;
    pub const FS: u64 = 0x200;
    pub const ARCHIVOS: u64 = 0x400;
    pub const SENALES: u64 = 0x800;
    pub const PIDFD: u64 = 0x1000;
    pub const VFORK: u64 = 0x4000;
    pub const PADRE: u64 = 0x8000;
    pub const HILO: u64 = 0x1_0000;
    pub const MONTAJES: u64 = 0x2_0000;
    pub const SEMAFOROS: u64 = 0x4_0000;
    pub const TLS: u64 = 0x8_0000;
    pub const TID_AL_PADRE: u64 = 0x10_0000;
    pub const LIMPIAR_TID: u64 = 0x20_0000;
    pub const DESPRENDIDO: u64 = 0x40_0000;
    pub const TID_AL_HIJO: u64 = 0x100_0000;
    pub const GRUPOS: u64 = 0x200_0000;
    pub const EQUIPO: u64 = 0x400_0000;
    pub const COMUNICACION: u64 = 0x800_0000;
    pub const USUARIOS: u64 = 0x1000_0000;
    pub const PROCESOS: u64 = 0x2000_0000;
    pub const RED: u64 = 0x4000_0000;
    /// En `clone3` y `unshare`, no en `clone`.
    pub const TIEMPO: u64 = 0x80;
    pub const SENALES_LIMPIAS: u64 = 1 << 32;
    pub const EN_GRUPO: u64 = 1 << 33;
    /// Los espacios de nombres.
    pub const ESPACIOS: u64 = MONTAJES | GRUPOS | EQUIPO | COMUNICACION | USUARIOS | PROCESOS | RED;
}

const PUEDE_ADMINISTRAR: u32 = 21;
const PUEDE_RECURSOS: u32 = 24;

/// Lo que se le pide a `crear`.
#[derive(Clone, Copy, Debug, Default)]
struct Pedido {
    banderas: u64,
    senal_salida: i32,
    /// Tope de la pila del hijo (0 = la misma).
    pila: u64,
    tid_padre: u64,
    tid_hijo: u64,
    tls: u64,
    pidfd: u64,
}

pub fn fork(h: &Arc<Hilo>) -> Res {
    crear(h, &Pedido { senal_salida: num::CHLD, ..Pedido::default() })
}

pub fn vfork(h: &Arc<Hilo>) -> Res {
    crear(h, &Pedido { banderas: clon::VM | clon::VFORK, senal_salida: num::CHLD, ..Pedido::default() })
}

/// `clone(banderas, pila, tid_padre, tid_hijo, tls)`.
pub fn clone(h: &Arc<Hilo>, a: &[u64; 6]) -> Res {
    let banderas = a[0] & 0xffff_ffff;
    // El `pidfd` se escribe donde iría el número del hijo.
    if banderas & clon::PIDFD != 0 && banderas & (clon::TID_AL_PADRE | clon::DESPRENDIDO) != 0 {
        return Err(Errno::EINVAL);
    }
    crear(
        h,
        &Pedido {
            banderas: banderas & !(clon::SENAL | clon::DESPRENDIDO),
            senal_salida: (banderas & clon::SENAL) as i32,
            pila: a[1],
            tid_padre: a[2],
            tid_hijo: a[3],
            tls: a[4],
            pidfd: a[2],
        },
    )
}

/// `clone3(argumentos, tamano)`.
pub fn clone3(h: &Arc<Hilo>, dir: u64, tamano: u64) -> Res {
    const PALABRAS: usize = 11;
    if tamano > 4096 {
        return Err(Errno::E2BIG);
    }
    if tamano < 64 {
        return Err(Errno::EINVAL);
    }
    let mut crudo = alloc::vec![0u8; tamano as usize];
    usuario::leer_bytes(dir, &mut crudo)?;
    // Lo que este sistema no conoce tiene que venir en cero.
    if crudo.iter().skip(PALABRAS * 8).any(|b| *b != 0) {
        return Err(Errno::E2BIG);
    }
    let mut v = [0u64; PALABRAS];
    for (v, b) in v.iter_mut().zip(crudo.chunks_exact(8)) {
        *v = u64::from_le_bytes(b.try_into().unwrap_or_default());
    }
    let [banderas, pidfd, tid_hijo, tid_padre, senal, pila, largo, tls, numeros, cuantos, _grupo] = v;
    let conocidas = 0xffff_ffff | clon::SENALES_LIMPIAS | clon::EN_GRUPO;
    if banderas & !conocidas != 0
        || banderas & (clon::DESPRENDIDO | clon::SENAL & !clon::TIEMPO) != 0
        || senal > num::MAXIMA as u64
        || banderas & (clon::HILO | clon::PADRE) != 0 && senal != 0
        || banderas & clon::SENALES != 0 && banderas & clon::SENALES_LIMPIAS != 0
        || (pila == 0) != (largo == 0)
        || (numeros == 0) != (cuantos == 0)
        || cuantos > 32
    {
        return Err(Errno::EINVAL);
    }
    if cuantos != 0 {
        // Elegir el número es para quien restaura procesos guardados.
        return Err(Errno::EPERM);
    }
    if banderas & clon::EN_GRUPO != 0 {
        return Err(Errno::EOPNOTSUPP);
    }
    usuario::comprobar(pila, largo as usize).map_err(|_| Errno::EINVAL)?;
    let pila = pila + largo;
    crear(h, &Pedido { banderas, senal_salida: senal as i32, pila, tid_padre, tid_hijo, tls, pidfd })
}

fn comprobar(h: &Hilo, q: &Pedido) -> Res<()> {
    let b = q.banderas;
    let con = |x: u64| b & x != 0;
    if con(clon::FS) && con(clon::MONTAJES | clon::USUARIOS)
        || con(clon::HILO) && !con(clon::SENALES)
        || con(clon::SENALES) && !con(clon::VM)
        || con(clon::HILO) && con(clon::USUARIOS | clon::PROCESOS)
        || con(clon::COMUNICACION) && con(clon::SEMAFOROS)
        // El primero de un espacio de procesos no tiene hermanos.
        || con(clon::PADRE) && h.proceso.espacio.as_ref().is_some_and(|e| e.primero() == h.proceso.pid)
        // Un `pidfd` nombra procesos, no hilos.
        || con(clon::PIDFD) && con(clon::HILO)
        || q.senal_salida > num::MAXIMA
    {
        return Err(Errno::EINVAL);
    }
    if con(clon::TLS) && q.tls >= 1 << 47 {
        return Err(Errno::EPERM);
    }
    let yo = h.credenciales();
    let tope = h.proceso.limites.tomar().0[limite::PROCESOS].0;
    if tope != u64::MAX && yo.uid != 0 && !yo.puede(PUEDE_ADMINISTRAR) && !yo.puede(PUEDE_RECURSOS) {
        let suyos = TABLA.todos().iter().flat_map(|p| p.hilos()).filter(|x| x.credenciales().uid == yo.uid).count();
        if suyos as u64 >= tope {
            return Err(Errno::EAGAIN);
        }
    }
    Ok(())
}

/// El proceso de un hijo que no es un hilo más.
fn proceso_hijo(h: &Hilo, q: &Pedido, pid: i32, espacio: Option<Arc<espacios::EspacioPid>>) -> Arc<Proceso> {
    let p = &h.proceso;
    let acciones = p.acciones.tomar().clone();
    let acciones = if q.banderas & clon::SENALES != 0 {
        acciones
    } else {
        let mut copia: Acciones = acciones.tomar().clone();
        if q.banderas & clon::SENALES_LIMPIAS != 0 {
            for a in copia.0.iter_mut() {
                *a = Accion { manejador: u64::from(a.manejador == 1), ..Accion::default() };
            }
        }
        Arc::new(Mutex::new(copia))
    };
    let (padre, senal_salida) = if q.banderas & clon::PADRE != 0 {
        (p.padre.load(Ordering::SeqCst), p.senal_salida.load(Ordering::SeqCst))
    } else {
        (p.pid, q.senal_salida)
    };
    let terminal = p.terminal.tomar().clone();
    let limites = *p.limites.tomar();
    let ejecutable = p.ejecutable.tomar().clone();
    let argumentos = p.argumentos.tomar().clone();
    let entorno = p.entorno.tomar().clone();
    let nuevo = Proceso::nuevo(proceso::Partes {
        pid,
        espacio,
        mundo: p.mundo.clone(),
        padre,
        grupo: p.grupo.load(Ordering::SeqCst),
        sesion: p.sesion.load(Ordering::SeqCst),
        senal_salida,
        acciones,
        terminal,
        limites,
        ejecutable,
        argumentos,
        entorno,
    });
    nuevo.no_privilegios_nuevos.store(p.no_privilegios_nuevos.load(Ordering::SeqCst), Ordering::SeqCst);
    nuevo.volcable.store(p.volcable.load(Ordering::Relaxed), Ordering::Relaxed);
    nuevo.personalidad.store(p.personalidad.load(Ordering::Relaxed), Ordering::Relaxed);
    nuevo.ajuste_oom.store(p.ajuste_oom.load(Ordering::Relaxed), Ordering::Relaxed);
    nuevo.filtro_volcado.store(p.filtro_volcado.load(Ordering::Relaxed), Ordering::Relaxed);
    nuevo.uid_inicio.store(p.uid_inicio.load(Ordering::Relaxed), Ordering::Relaxed);
    let auxv = p.auxv.tomar().clone();
    *nuevo.auxv.tomar() = auxv;
    let (de, a) = (&p.datos, &nuevo.datos);
    a.sin_paginas_grandes.store(de.sin_paginas_grandes.load(Ordering::Relaxed), Ordering::Relaxed);
    a.fallo_memoria.store(de.fallo_memoria.load(Ordering::Relaxed), Ordering::Relaxed);
    nuevo
}

/// Le da a `h` un `pidfd` de `p` y lo escribe en `donde`.
fn poner_pidfd(h: &Hilo, p: &Arc<Proceso>, donde: u64) -> Res<i32> {
    let tope = h.proceso.limites.tomar().0[limite::DESCRIPTORES].0;
    let abierto = Abierto::nuevo(crate::eventos::pidfd(p), o::LEER_ESCRIBIR, None);
    let n = h.descriptores().poner(abierto, true, 0, tope)?;
    if let Err(e) = usuario::escribir(donde, &n) {
        // Se acaba de poner: solo falta si otro hilo ya lo cerró.
        let _ = h.descriptores().cerrar(h, n);
        return Err(e);
    }
    Ok(n)
}

fn crear(h: &Arc<Hilo>, q: &Pedido) -> Res {
    comprobar(h, q)?;
    let (credenciales, mut espacios) = espacios::pedir(h, q.banderas)?;
    if espacios.hijos.is_some() && q.banderas & clon::HILO != 0 {
        return Err(Errno::EINVAL);
    }
    let espacio = espacios::de_los_hijos(h, &espacios);
    // Los del hijo nacen con él.
    espacios.hijos = None;
    if h.senal_por_atender() {
        // Que una señal al grupo no se le escape al que está por nacer.
        return Err(Errno::REINICIAR_SIEMPRE);
    }
    let b = q.banderas;
    let con = |x: u64| b & x != 0;
    let tid = TABLA.numero_nuevo();
    let apunte = espacios::Apunte::nuevo(espacio.clone(), tid)?;

    let mut estado = EstadoHuesped::default();
    // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
    estado.registros = unsafe { h.propio() }.huesped.registros;
    let r = &mut estado.registros;
    r.rax = 0;
    r.rflags = ptrace::sin_paso(h, r.rflags);
    if q.pila != 0 {
        r.rsp = q.pila;
    }
    if con(clon::TLS) {
        r.fs_base = q.tls;
    }
    let vectorial = Some(Vectorial::guardar());

    let memoria = if con(clon::VM) {
        h.memoria()
    } else {
        let vieja = h.memoria();
        let nueva = {
            let _detenido = vieja.detener(h);
            Arc::new(vieja.copiar(&format!("linux {tid}"))?)
        };
        crate::eventos::al_copiar_espacio(&vieja, &nueva);
        if espacios.entrar_en_tiempo() {
            vdso::preguntar(&nueva)?;
        }
        nueva
    };
    let descriptores = if con(clon::ARCHIVOS) { h.descriptores() } else { h.descriptores().copiar() };
    let rutas = if con(clon::MONTAJES) {
        espacios::rutas_aparte(h, &credenciales)
    } else if con(clon::FS) {
        h.rutas()
    } else {
        h.rutas().copiar()
    };
    let senales = {
        let s = h.senales.tomar();
        // Dos hilos en la misma memoria no pueden compartir la pila alterna;
        // el de `vfork` sí: su padre está quieto.
        let pila = if b & (clon::VM | clon::VFORK) == clon::VM { PilaAlterna::default() } else { s.pila };
        SenalesHilo { mascara: s.mascara, pila, ..SenalesHilo::default() }
    };
    let proceso = if con(clon::HILO) { h.proceso.clone() } else { proceso_hijo(h, q, tid, espacio.clone()) };
    let nombre = h.nombre.tomar().clone();
    let nuevo = Hilo::nuevo(hilo::Partes {
        tid,
        proceso: proceso.clone(),
        estado,
        memoria: memoria.clone(),
        descriptores,
        rutas,
        credenciales,
        nombre,
        senales,
        nice: h.nice.load(Ordering::Relaxed),
    });
    planificacion::heredar(h, &nuevo);
    *nuevo.datos.espacios.tomar() = espacios;
    nuevo.datos.holgura.store(h.datos.holgura.load(Ordering::Relaxed), Ordering::Relaxed);
    if con(clon::LIMPIAR_TID) {
        nuevo.limpiar_tid.store(q.tid_hijo, Ordering::Relaxed);
    }
    if !con(clon::VM) {
        *nuevo.rseq.tomar() = *h.rseq.tomar();
    }

    // Lo que puede fallar por culpa del programa, antes de que exista.
    // Desde aquí, quien se arrepienta suelta también la memoria.
    memoria.entrar();
    let fd = match con(clon::PIDFD).then(|| poner_pidfd(h, &proceso, q.pidfd)).transpose() {
        Ok(fd) => fd,
        Err(e) => {
            memoria.salir();
            return Err(e);
        }
    };
    proceso.hilos.tomar().push(nuevo.clone());
    if !con(clon::HILO) {
        TABLA.agregar(&proceso);
    }
    TABLA.agregar_hilo(&nuevo);
    seccomp::heredar(h, &nuevo);
    landlock::heredar(h, &nuevo);
    if con(clon::HILO) && (proceso.saliendo.tomar().is_some() || proceso.datos.ejecutando.load(Ordering::SeqCst)) {
        // Quien los cuenta pudo no verlo.
        nuevo.morir.store(true, Ordering::SeqCst);
    }
    if espacio.is_some_and(|e| e.cerrado()) {
        // Igual, con el primero de su espacio muriendo.
        nuevo.morir.store(true, Ordering::SeqCst);
    }
    let visto = h.visto(tid);
    if con(clon::TID_AL_PADRE) {
        // Como Linux: una dirección mala no impide que nazca.
        let _ = usuario::escribir(q.tid_padre, &visto);
    }
    ptrace::preparar_hijo(h, &nuevo, b, q.senal_salida);
    let poner_tid = if con(clon::TID_AL_HIJO) { q.tid_hijo } else { 0 };
    let comienzo = Comienzo { primero: !con(clon::VM), vectorial, poner_tid };
    if let Err(e) = bucle::arrancar(&nuevo, comienzo) {
        proceso.hilos.tomar().retain(|x| !Arc::ptr_eq(x, &nuevo));
        TABLA.quitar_hilo(tid);
        if !con(clon::HILO) {
            TABLA.quitar(tid);
        }
        proceso.cambio.despertar(ev::TODOS);
        memoria.salir();
        if let Some(n) = fd {
            // Igual que arriba.
            let _ = h.descriptores().cerrar(h, n);
        }
        return Err(e);
    }
    apunte.nacido();
    ptrace::hijo_nacido(h, tid, b, q.senal_salida);
    if con(clon::VFORK) {
        let suelta = || nuevo.datos.solto_memoria.load(Ordering::SeqCst).then_some(Ok(()));
        // Solo lo corta su propia muerte, y entonces da igual lo que devuelva.
        let _ = espera::esperar_con(h, &[(&proceso.cambio, ev::TODOS)], None, false, suelta);
        ptrace::vfork_hecho(h, tid);
    }
    Ok(i64::from(visto))
}

/// Un proceso que no nace de otro: el primero de un trabajo.
pub struct Primero {
    pub mundo: Arc<Mundo>,
    pub credenciales: Arc<Credenciales>,
    pub descriptores: Arc<Tabla>,
    /// Terminal de control: el proceso nace líder de su sesión en ella.
    pub terminal: Option<Arc<Terminal>>,
    /// Ruta del programa y directorio actual, dentro de la distribución.
    pub programa: Vec<u8>,
    pub directorio: Vec<u8>,
    pub argumentos: Vec<Vec<u8>>,
    pub entorno: Vec<Vec<u8>>,
}

/// Lo carga y lo arranca. `Err` con el texto que lo explica si no se pudo.
pub fn primero(p: Primero) -> Result<Arc<Proceso>, (Errno, String)> {
    let programa = String::from_utf8_lossy(&p.programa).into_owned();
    let explicar = |que: &str, e: Errno| (e, format!("{que} {programa}: {}", e.nombre()));
    let pid = TABLA.numero_nuevo();
    let memoria = Arc::new(EspacioLinux::nuevo(&format!("linux {pid}")).map_err(|e| explicar("crear el proceso de", e))?);
    let proceso = Proceso::nuevo(proceso::Partes {
        pid,
        espacio: None,
        mundo: p.mundo,
        // Nadie lo recoge: al terminar se va solo.
        padre: super::uno::UNO,
        grupo: pid,
        sesion: pid,
        senal_salida: num::CHLD,
        acciones: Arc::new(Mutex::new(Acciones::default())),
        terminal: None,
        limites: Limites::default(),
        ejecutable: String::new(),
        argumentos: Vec::new(),
        entorno: Vec::new(),
    });
    let h = Hilo::nuevo(hilo::Partes {
        tid: pid,
        proceso: proceso.clone(),
        estado: EstadoHuesped::default(),
        memoria: memoria.clone(),
        descriptores: p.descriptores,
        rutas: ContextoRutas::inicial(&proceso.mundo.montajes, &p.directorio),
        credenciales: p.credenciales,
        nombre: String::new(),
        senales: SenalesHilo::default(),
        nice: 0,
    });
    let origen = carga::Origen::ruta(&p.programa);
    let imagen = carga::preparar(&h, origen, p.argumentos, p.entorno, Some(memoria.clone()))
        .map_err(|e| explicar("cargar", e))?;
    memoria.entrar();
    carga::vestir(&h, imagen);
    proceso.hilos.tomar().push(h.clone());
    TABLA.agregar(&proceso);
    TABLA.agregar_hilo(&h);
    if let Some(t) = &p.terminal {
        t.asignar(&proceso);
    }
    crate::red::crear_nodos_internos(&h);
    if let Err(e) = bucle::arrancar(&h, Comienzo { primero: true, ..Comienzo::default() }) {
        proceso.hilos.tomar().clear();
        *proceso.terminal.tomar() = None;
        TABLA.quitar_hilo(pid);
        TABLA.quitar(pid);
        memoria.salir();
        return Err(explicar("arrancar", e));
    }
    Ok(proceso)
}
