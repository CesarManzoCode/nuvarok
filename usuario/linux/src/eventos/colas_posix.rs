//! Colas de mensajes de POSIX (`mq_*`), un nombre por distribución.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicU64, Ordering};

use biblioteca::sinc::Mutex;

use super::base::{self, ceros};
use super::ipc::{self, Permisos};
use crate::archivo::{Archivo, Estado, modo, o};
use crate::errno::{Errno, Res};
use crate::espera::{Cola, ev};
use crate::hilo::Hilo;
use crate::proceso::TABLA;
use crate::senales::{Info, codigo};
use crate::usuario::{self, Destino};

const MENSAJES_POR_OMISION: i64 = 10;
const TAMANO_POR_OMISION: i64 = 8192;
const MENSAJES_TOPE: i64 = 65536;
const TAMANO_TOPE: i64 = 16 << 20;
const PRIORIDADES: u32 = 32768;
const AVISAR_CON_SENAL: i32 = 0;
const AVISAR_NADA: i32 = 1;
const CAP_SYS_RESOURCE: u32 = 24;

struct Aviso {
    pid: i32,
    /// 0 = registrado sin señal.
    senal: i32,
    valor: u64,
}

struct Datos {
    /// Por prioridad; dentro de cada una, en orden de llegada.
    mensajes: BTreeMap<u32, VecDeque<Vec<u8>>>,
    cuantos: i64,
    bytes: u64,
    aviso: Option<Aviso>,
    receptores: u32,
}

struct Mq {
    nodo: u64,
    permisos: Permisos,
    maximo: i64,
    tamano: i64,
    datos: Mutex<Datos>,
    cola: Cola,
}

type Nombres = BTreeMap<(usize, Vec<u8>), Arc<Mq>>;

static NOMBRES: Mutex<Nombres> = Mutex::new(BTreeMap::new());
static SIGUIENTE: AtomicU64 = AtomicU64::new(2);

struct Abierta {
    mq: Arc<Mq>,
}

impl Archivo for Abierta {
    fn leer(&self, h: &Hilo, posicion: u64, d: &mut Destino<'_>, _espera: bool) -> Res<usize> {
        let texto = {
            let g = self.mq.datos.tomar();
            let (senal, pid) = g.aviso.as_ref().map_or((0, 0), |a| (a.senal, h.visto(a.pid)));
            alloc::format!("QSIZE:{:<10} NOTIFY:{:<5} SIGNO:{:<5} NOTIFY_PID:{:<6}\n", g.bytes, 0, senal, pid)
        };
        let desde = usize::try_from(posicion).unwrap_or(usize::MAX).min(texto.len());
        d.poner(&texto.as_bytes()[desde..])
    }

    fn posicionable(&self) -> bool {
        true
    }

    fn estado(&self, h: &Hilo) -> Res<Estado> {
        let mut e = base::estado_anonimo(h, self.mq.nodo, modo::REGULAR);
        let p = self.mq.permisos;
        e.modo = modo::REGULAR | p.modo;
        e.dueno = p.uid;
        e.grupo = p.gid;
        Ok(e)
    }

    fn listo(&self, _h: &Hilo) -> u32 {
        let g = self.mq.datos.tomar();
        let mut r = 0;
        if g.cuantos > 0 {
            r |= ev::LECTURA;
        }
        if g.cuantos < self.mq.maximo {
            r |= ev::ESCRITURA;
        }
        r
    }

    fn colas(&self) -> Vec<&Cola> {
        alloc::vec![&self.mq.cola]
    }

    fn descriptor_cerrado(&self, h: &Hilo) {
        let mut g = self.mq.datos.tomar();
        if g.aviso.as_ref().is_some_and(|a| a.pid == h.proceso.pid) {
            g.aviso = None;
        }
    }

    fn nombre(&self) -> String {
        alloc::format!("mqueue:[{}]", self.mq.nodo)
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

fn clave(h: &Hilo, nombre: u64) -> Res<(usize, Vec<u8>)> {
    let n = usuario::leer_cadena(nombre, 255, Errno::ENAMETOOLONG)?;
    if n.is_empty() {
        return Err(Errno::ENOENT);
    }
    if n.contains(&b'/') || n == b"." || n == b".." {
        return Err(Errno::EACCES);
    }
    let aparte = h.datos.espacios.tomar().ipc.as_ref().map(|e| e.numero as usize);
    Ok((aparte.unwrap_or(Arc::as_ptr(&h.proceso.mundo) as usize), n))
}

/// Se fue el espacio de comunicación `numero`: sus colas ya no tienen nombre.
pub fn olvidar(numero: u64) {
    let idas = {
        let mut nombres = NOMBRES.tomar();
        let (idas, quedan): (Nombres, Nombres) =
            core::mem::take(&mut *nombres).into_iter().partition(|(k, _)| k.0 == numero as usize);
        *nombres = quedan;
        idas
    };
    drop(idas);
}

pub fn mq_open(h: &Hilo, nombre: u64, banderas: u32, permisos: u32, atributos: u64) -> Res {
    let k = clave(h, nombre)?;
    let acceso = banderas & o::MODO;
    if acceso == o::MODO {
        return Err(Errno::EINVAL);
    }
    let mq = {
        let mut nombres = NOMBRES.tomar();
        match nombres.get(&k) {
            Some(mq) => {
                if banderas & (o::CREAR | o::EXCLUSIVO) == o::CREAR | o::EXCLUSIVO {
                    return Err(Errno::EEXIST);
                }
                let quiere = match acceso {
                    o::SOLO_LEER => ipc::LEER,
                    o::SOLO_ESCRIBIR => ipc::ESCRIBIR,
                    _ => ipc::LEER | ipc::ESCRIBIR,
                };
                mq.permisos.comprobar(h, quiere)?;
                mq.clone()
            }
            None => {
                if banderas & o::CREAR == 0 {
                    return Err(Errno::ENOENT);
                }
                let (maximo, tamano) = if atributos == 0 {
                    (MENSAJES_POR_OMISION, TAMANO_POR_OMISION)
                } else {
                    let a = usuario::leer::<[i64; 8]>(atributos)?;
                    let puede = h.credenciales().puede(CAP_SYS_RESOURCE);
                    let topes = if puede {
                        (MENSAJES_TOPE, TAMANO_TOPE)
                    } else {
                        (MENSAJES_POR_OMISION, TAMANO_POR_OMISION)
                    };
                    if !(1..=topes.0).contains(&a[1]) || !(1..=topes.1).contains(&a[2]) {
                        return Err(Errno::EINVAL);
                    }
                    (a[1], a[2])
                };
                let mascara = h.rutas().mascara.load(Ordering::Relaxed);
                let mq = Arc::new(Mq {
                    nodo: SIGUIENTE.fetch_add(1, Ordering::Relaxed),
                    permisos: Permisos::nuevos(h, 0, permisos & !mascara),
                    maximo,
                    tamano,
                    datos: Mutex::new(Datos {
                        mensajes: BTreeMap::new(),
                        cuantos: 0,
                        bytes: 0,
                        aviso: None,
                        receptores: 0,
                    }),
                    cola: Cola::nueva(),
                });
                nombres.insert(k, mq.clone());
                mq
            }
        }
    };
    base::poner(h, Arc::new(Abierta { mq }), acceso, banderas | o::CERRAR_AL_EJECUTAR)
}

pub fn mq_unlink(h: &Hilo, nombre: u64) -> Res {
    let k = clave(h, nombre)?;
    let mut nombres = NOMBRES.tomar();
    let mq = nombres.get(&k).ok_or(Errno::ENOENT)?;
    mq.permisos.duenio(h).map_err(|_| Errno::EACCES)?;
    nombres.remove(&k);
    Ok(0)
}

pub fn mq_timedsend(h: &Hilo, fd: i32, dir: u64, largo: u64, prioridad: u32, tiempo: u64) -> Res {
    if prioridad >= PRIORIDADES {
        return Err(Errno::EINVAL);
    }
    let plazo = base::plazo_de_pared(tiempo)?;
    let a = base::abierto(h, fd)?;
    let mq = &base::como::<Abierta>(&a).map_err(|_| Errno::EBADF)?.mq;
    if !a.puede_escribir() {
        return Err(Errno::EBADF);
    }
    if largo > mq.tamano as u64 {
        return Err(Errno::EMSGSIZE);
    }
    let mut texto = ceros(largo as usize)?;
    usuario::leer_bytes(dir, &mut texto)?;
    let mut texto = Some(texto);
    let avisar = base::esperar_o_plazo(h, &[(&mq.cola, ev::ESCRITURA)], plazo, || {
        let mut g = mq.datos.tomar();
        if g.cuantos >= mq.maximo {
            return (!a.espera()).then_some(Err(Errno::EAGAIN));
        }
        let t = texto.take()?;
        g.bytes += t.len() as u64;
        g.mensajes.entry(prioridad).or_default().push_back(t);
        g.cuantos += 1;
        // Se avisa solo si llega a una vacía sin nadie esperando.
        Some(Ok((g.cuantos == 1 && g.receptores == 0).then(|| g.aviso.take()).flatten()))
    })?
    .ok_or(Errno::ETIMEDOUT)?;
    mq.cola.despertar(ev::LECTURA);
    if let Some(a) = avisar
        && a.senal != 0
        && let Some(p) = TABLA.proceso(a.pid)
    {
        let mut i = Info::de_proceso(a.senal, codigo::MENSAJE, h.proceso.pid, h.credenciales().uid);
        i.datos[1] = a.valor;
        // Quien se registró pudo morir ya.
        let _ = crate::senales::a_proceso(&p, i);
    }
    Ok(0)
}

pub fn mq_timedreceive(h: &Hilo, fd: i32, dir: u64, largo: u64, prioridad: u64, tiempo: u64) -> Res {
    let plazo = base::plazo_de_pared(tiempo)?;
    let a = base::abierto(h, fd)?;
    let mq = &base::como::<Abierta>(&a).map_err(|_| Errno::EBADF)?.mq;
    if !a.puede_leer() {
        return Err(Errno::EBADF);
    }
    if largo < mq.tamano as u64 {
        return Err(Errno::EMSGSIZE);
    }
    mq.datos.tomar().receptores += 1;
    let r = base::esperar_o_plazo(h, &[(&mq.cola, ev::LECTURA)], plazo, || {
        let mut g = mq.datos.tomar();
        let Some((p, t)) = g.mensajes.iter_mut().next_back().and_then(|(p, c)| c.pop_front().map(|t| (*p, t))) else {
            return (!a.espera()).then_some(Err(Errno::EAGAIN));
        };
        if g.mensajes.get(&p).is_some_and(VecDeque::is_empty) {
            g.mensajes.remove(&p);
        }
        g.cuantos -= 1;
        g.bytes -= t.len() as u64;
        Some(Ok((p, t)))
    });
    mq.datos.tomar().receptores -= 1;
    let (p, texto) = r?.ok_or(Errno::ETIMEDOUT)?;
    mq.cola.despertar(ev::ESCRITURA);
    usuario::escribir_bytes(dir, &texto)?;
    if prioridad != 0 {
        usuario::escribir(prioridad, &p)?;
    }
    Ok(texto.len() as i64)
}

pub fn mq_notify(h: &Hilo, fd: i32, dir: u64) -> Res {
    let a = base::abierto(h, fd)?;
    let mq = &base::como::<Abierta>(&a).map_err(|_| Errno::EBADF)?.mq;
    let pid = h.proceso.pid;
    if dir == 0 {
        let mut g = mq.datos.tomar();
        if g.aviso.as_ref().is_some_and(|a| a.pid == pid) {
            g.aviso = None;
        }
        return Ok(0);
    }
    // `sigevent`: valor, señal y forma.
    let [valor, senal_forma] = usuario::leer::<[u64; 2]>(dir)?;
    let (senal, forma) = (senal_forma as i32, (senal_forma >> 32) as i32);
    let senal = match forma {
        AVISAR_NADA => 0,
        AVISAR_CON_SENAL if (1..=64).contains(&senal) => senal,
        AVISAR_CON_SENAL => return Err(Errno::EINVAL),
        // `SIGEV_THREAD` pide un socket netlink por donde avisar, que no hay.
        _ => return Err(Errno::ENOSYS),
    };
    let mut g = mq.datos.tomar();
    if g.aviso.as_ref().is_some_and(|a| TABLA.proceso(a.pid).is_some_and(|p| !p.es_zombi())) {
        return Err(Errno::EBUSY);
    }
    g.aviso = Some(Aviso { pid, senal, valor });
    Ok(0)
}

pub fn mq_getsetattr(h: &Hilo, fd: i32, nuevos: u64, viejos: u64) -> Res {
    let a = base::abierto(h, fd)?;
    let mq = &base::como::<Abierta>(&a).map_err(|_| Errno::EBADF)?.mq;
    let antes = i64::from(a.banderas() & o::SIN_ESPERAR);
    let cuantos = mq.datos.tomar().cuantos;
    if nuevos != 0 {
        let b = usuario::leer::<[i64; 8]>(nuevos)?;
        if b[0] & !i64::from(o::SIN_ESPERAR) != 0 {
            return Err(Errno::EINVAL);
        }
        a.fijar_banderas(a.banderas() & !o::SIN_ESPERAR | b[0] as u32);
    }
    if viejos != 0 {
        usuario::escribir(viejos, &[antes, mq.maximo, mq.tamano, cuantos, 0, 0, 0, 0i64])?;
    }
    Ok(0)
}
