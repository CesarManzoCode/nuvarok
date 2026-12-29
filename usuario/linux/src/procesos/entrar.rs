//! Los espacios de nombres como archivos: `/proc/<pid>/ns/*`, sus `ioctl` y
//! `setns`.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;

use super::espacios::{
    self, Dueno, EspacioGrupos, EspacioNombres, EspacioPid, EspacioRed, EspacioTiempo, mismo_usuario, puede_sobre,
};
use super::nacer::clon;
use crate::archivo::{Abierto, Archivo, Estado, Nodo, modo, o};
use crate::archivos::montajes::Montajes;
use crate::archivos::rutas::Lugar;
use crate::errno::{Errno, Res};
use crate::eventos::EspacioIpc;
use crate::hilo::Hilo;
use crate::memoria::llamadas::puede_ver;
use crate::mundo::Mundo;
use crate::proceso::TABLA;
use crate::sistema::identidad::{self, cap};
use crate::sistema::{limite, vdso};
use crate::usuario;

/// `CAP_SYS_CHROOT`.
const CAMBIAR_RAIZ: u32 = 18;

/// Un espacio de nombres; `None` = el de la distribución.
#[derive(Clone)]
enum Cual {
    Usuario(Dueno),
    Red(Option<Arc<EspacioRed>>),
    Comunicacion(Option<Arc<EspacioIpc>>),
    Nombres(Option<Arc<EspacioNombres>>),
    Grupos(Option<Arc<EspacioGrupos>>),
    Procesos(Option<Arc<EspacioPid>>),
    Tiempo(Option<Arc<EspacioTiempo>>),
    Montajes(Arc<Montajes>),
}

impl Cual {
    /// La bandera de `clone` que lo abre, su nombre y el número que Linux le da
    /// al inicial.
    fn clase(&self) -> (u64, &'static str, u64) {
        match self {
            Cual::Usuario(_) => (clon::USUARIOS, "user", 4_026_531_837),
            Cual::Red(_) => (clon::RED, "net", 4_026_531_840),
            Cual::Comunicacion(_) => (clon::COMUNICACION, "ipc", 4_026_531_839),
            Cual::Nombres(_) => (clon::EQUIPO, "uts", 4_026_531_838),
            Cual::Grupos(_) => (clon::GRUPOS, "cgroup", 4_026_531_835),
            Cual::Procesos(_) => (clon::PROCESOS, "pid", 4_026_531_836),
            Cual::Tiempo(_) => (clon::TIEMPO, "time", 4_026_531_834),
            Cual::Montajes(_) => (clon::MONTAJES, "mnt", 4_026_531_841),
        }
    }

    fn numero(&self) -> u64 {
        let suyo = match self {
            Cual::Usuario(e) => e.as_ref().map(|e| e.numero),
            Cual::Red(e) => e.as_ref().map(|e| e.numero),
            Cual::Comunicacion(e) => e.as_ref().map(|e| e.numero),
            Cual::Nombres(e) => e.as_ref().map(|e| e.numero),
            Cual::Grupos(e) => e.as_ref().map(|e| e.numero),
            Cual::Procesos(e) => e.as_ref().map(|e| e.numero),
            Cual::Tiempo(e) => e.as_ref().map(|e| e.numero),
            Cual::Montajes(m) => Some(m.espacio).filter(|n| *n != 0),
        };
        suyo.unwrap_or(self.clase().2)
    }

    /// El espacio de usuario al que pertenece (el de uno de usuario, su padre).
    fn dueno(&self) -> Dueno {
        match self {
            Cual::Usuario(e) => e.as_ref().and_then(|e| e.padre.clone()),
            Cual::Red(e) => e.as_ref().and_then(|e| e.dueno.clone()),
            Cual::Comunicacion(e) => e.as_ref().and_then(|e| e.dueno.clone()),
            Cual::Nombres(e) => e.as_ref().and_then(|e| e.dueno.clone()),
            Cual::Grupos(e) => e.as_ref().and_then(|e| e.dueno.clone()),
            Cual::Procesos(e) => e.as_ref().and_then(|e| e.dueno.clone()),
            Cual::Tiempo(e) => e.as_ref().and_then(|e| e.dueno.clone()),
            Cual::Montajes(m) => m.dueno.clone(),
        }
    }
}

/// Un espacio de nombres como nodo. Sostiene al espacio: mientras haya uno
/// abierto o montado, se puede entrar en él.
#[derive(Clone)]
pub struct NodoEspacio {
    cual: Cual,
    /// La distribución de la que salió: sus espacios no son los de otra.
    mundo: Arc<Mundo>,
}

/// Los nombres de `/proc/<pid>/ns`.
pub const NOMBRES: [&str; 10] =
    ["cgroup", "ipc", "mnt", "net", "pid", "pid_for_children", "time", "time_for_children", "user", "uts"];

/// El que `nombre` (de `NOMBRES`) es para `q`.
pub fn nodo_de(q: &Hilo, nombre: &str) -> Res<NodoEspacio> {
    let e = q.datos.espacios.tomar().clone();
    let cual = match nombre {
        "cgroup" => Cual::Grupos(e.grupos),
        "ipc" => Cual::Comunicacion(e.ipc),
        "mnt" => Cual::Montajes(q.rutas().montajes.clone()),
        "net" => Cual::Red(e.red),
        "pid" => Cual::Procesos(q.proceso.espacio.clone()),
        "pid_for_children" => Cual::Procesos(espacios::de_los_hijos(q, &e)),
        "time" => Cual::Tiempo(e.tiempo),
        "time_for_children" => Cual::Tiempo(e.tiempo_hijos),
        "user" => Cual::Usuario(q.credenciales().espacio.clone()),
        "uts" => Cual::Nombres(e.nombres),
        _ => return Err(Errno::ENOENT),
    };
    Ok(NodoEspacio { cual, mundo: q.proceso.mundo.clone() })
}

/// El inicial de `nombre`: el de la distribución.
pub fn inicial(mundo: &Arc<Mundo>, nombre: &str) -> Res<NodoEspacio> {
    let cual = match nombre {
        "cgroup" => Cual::Grupos(None),
        "ipc" => Cual::Comunicacion(None),
        "mnt" => Cual::Montajes(mundo.montajes.clone()),
        "net" => Cual::Red(None),
        "pid" | "pid_for_children" => Cual::Procesos(None),
        "time" | "time_for_children" => Cual::Tiempo(None),
        "user" => Cual::Usuario(None),
        "uts" => Cual::Nombres(None),
        _ => return Err(Errno::ENOENT),
    };
    Ok(NodoEspacio { cual, mundo: mundo.clone() })
}

impl NodoEspacio {
    /// `mnt:[4026531841]`.
    pub fn texto(&self) -> String {
        format!("{}:[{}]", self.cual.clase().1, self.cual.numero())
    }

    pub fn lugar(self) -> Lugar {
        let ruta = self.texto().into_bytes();
        Lugar { nodo: Arc::new(self), montaje: None, ruta, al_dia: 0 }
    }

    fn datos(&self) -> Estado {
        Estado { aparato: 0x4, nodo: self.cual.numero(), modo: modo::REGULAR | 0o444, enlaces: 1, ..Estado::default() }
    }
}

impl Nodo for NodoEspacio {
    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(self.datos())
    }

    fn abrir(self: Arc<Self>, _h: &Hilo, banderas: u32) -> Res<Arc<dyn Archivo>> {
        if banderas & o::RUTA == 0 && banderas & o::MODO != o::SOLO_LEER {
            return Err(Errno::EPERM);
        }
        Ok(Arc::new(ArchivoEspacio { nodo: (*self).clone() }))
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

struct ArchivoEspacio {
    nodo: NodoEspacio,
}

impl ArchivoEspacio {
    /// Un descriptor de otro espacio de la misma distribución.
    fn relacionado(&self, h: &Hilo, cual: Cual) -> Res {
        let lugar = NodoEspacio { cual, mundo: self.nodo.mundo.clone() }.lugar();
        let archivo = lugar.nodo.clone().abrir(h, o::SOLO_LEER)?;
        let tope = h.proceso.limites.tomar().0[limite::DESCRIPTORES].0;
        h.descriptores().poner(Abierto::nuevo(archivo, o::SOLO_LEER, Some(lugar)), true, 0, tope).map(i64::from)
    }
}

impl Archivo for ArchivoEspacio {
    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(self.nodo.datos())
    }

    fn control(&self, h: &Hilo, orden: u32, argumento: u64) -> Res {
        const DUENO: u32 = 0xb701;
        const PADRE: u32 = 0xb702;
        const CLASE: u32 = 0xb703;
        const UID_DEL_CREADOR: u32 = 0xb704;
        let c = h.credenciales();
        // Solo se llega a lo que está dentro del espacio de usuario propio.
        let de_usuario = |e: Dueno| {
            if espacios::contiene(&c.espacio, &e) { self.relacionado(h, Cual::Usuario(e)) } else { Err(Errno::EPERM) }
        };
        match (orden, &self.nodo.cual) {
            // El de la distribución no está en ninguno.
            (DUENO | PADRE, Cual::Usuario(None)) => Err(Errno::EPERM),
            (DUENO, cual) => de_usuario(cual.dueno()),
            (PADRE, Cual::Usuario(Some(e))) => de_usuario(e.padre.clone()),
            (PADRE, Cual::Procesos(e)) => {
                let padre = e.as_ref().ok_or(Errno::EPERM)?.padre.clone();
                if desciende(&padre, &h.proceso.espacio) {
                    self.relacionado(h, Cual::Procesos(padre))
                } else {
                    Err(Errno::EPERM)
                }
            }
            (CLASE, cual) => Ok(cual.clase().0 as i64),
            (UID_DEL_CREADOR, Cual::Usuario(e)) => {
                let uid = e.as_ref().map_or(0, |e| e.creador);
                usuario::escribir(argumento, &espacios::uid_visto(h, uid))?;
                Ok(0)
            }
            (PADRE | UID_DEL_CREADOR, _) => Err(Errno::EINVAL),
            _ => Err(Errno::ENOTTY),
        }
    }

    fn nombre(&self) -> String {
        self.nodo.texto()
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

/// `e` es `de` o cuelga de él.
fn desciende(e: &Option<Arc<EspacioPid>>, de: &Option<Arc<EspacioPid>>) -> bool {
    let Some(de) = de else { return true };
    e.as_ref().is_some_and(|e| e.hacia_arriba().any(|x| x.numero == de.numero))
}

/// Si `nodo` se puede montar (`MS_BIND`) en `en`: es un espacio de nombres, y si
/// es de montajes, creado después que `en`; al revés se sostendrían uno al otro.
pub fn enlazable(nodo: &Arc<dyn Nodo>, en: &Montajes) -> Res<()> {
    let n = nodo.como_cualquiera().downcast_ref::<NodoEspacio>().ok_or(Errno::EINVAL)?;
    match &n.cual {
        Cual::Montajes(m) if m.espacio <= en.espacio => Err(Errno::EINVAL),
        _ => Ok(()),
    }
}

/// `setns`: entra en el espacio que nombra `fd`, o en los que pide `clase` del
/// proceso de un `pidfd`. O en todos, o en ninguno.
pub fn setns(h: &Hilo, fd: i32, clase: u64) -> Res {
    let abierto = h.descriptores().obtener(fd)?;
    if abierto.banderas() & o::RUTA != 0 {
        return Err(Errno::EBADF);
    }
    let pedidos: Vec<NodoEspacio> =
        if let Some(a) = abierto.archivo.como_cualquiera().downcast_ref::<ArchivoEspacio>() {
            if clase != 0 && clase != a.nodo.cual.clase().0 {
                return Err(Errno::EINVAL);
            }
            alloc::vec![a.nodo.clone()]
        } else if let Some(p) = crate::eventos::proceso_de(&*abierto.archivo) {
            if clase == 0 || clase & !(clon::ESPACIOS | clon::TIEMPO) != 0 {
                return Err(Errno::EINVAL);
            }
            let q = p.hilo_principal().filter(|_| !p.es_zombi()).ok_or(Errno::ESRCH)?;
            if !puede_ver(h, &p) {
                return Err(Errno::EPERM);
            }
            // El de usuario primero: da permiso para los demás.
            ["user", "mnt", "uts", "ipc", "pid", "cgroup", "net", "time"]
                .into_iter()
                .map(|n| nodo_de(&q, n))
                .filter(|n| n.as_ref().map_or(true, |n| clase & n.cual.clase().0 != 0))
                .collect::<Res<_>>()?
        } else {
            return Err(Errno::EINVAL);
        };

    let mut c = h.credenciales();
    let mut e = h.datos.espacios.tomar().clone();
    let mut rutas = None;
    let mut otra_hora = false;
    let solo = h.proceso.hilos.tomar().len() == 1;
    let rutas_propias = || {
        let mias = h.rutas();
        TABLA.todos().iter().flat_map(|p| p.hilos()).filter(|x| Arc::ptr_eq(&x.rutas(), &mias)).count() <= 1
    };
    for n in pedidos {
        // Las personas y los archivos de otra distribución no son los de esta.
        if !Arc::ptr_eq(&n.mundo, &h.proceso.mundo) {
            return Err(Errno::EPERM);
        }
        if let Cual::Usuario(u) = &n.cual {
            if mismo_usuario(u, &c.espacio) || !solo || !rutas_propias() {
                return Err(Errno::EINVAL);
            }
            let u = u.as_ref().filter(|u| puede_sobre(&c, Some(u), cap::SYS_ADMIN)).ok_or(Errno::EPERM)?;
            c = identidad::en_espacio(&c, u.clone())?;
            continue;
        }
        if !puede_sobre(&c, n.cual.dueno().as_ref(), cap::SYS_ADMIN) || !c.puede_en_su_espacio(cap::SYS_ADMIN) {
            return Err(Errno::EPERM);
        }
        match n.cual {
            Cual::Usuario(_) => {}
            Cual::Red(x) => e.red = x,
            Cual::Comunicacion(x) => e.ipc = x,
            Cual::Nombres(x) => e.nombres = x,
            Cual::Grupos(x) => e.grupos = x,
            Cual::Procesos(x) => {
                // Uno mismo no cambia de número: entran los hijos.
                if !desciende(&x, &h.proceso.espacio) {
                    return Err(Errno::EINVAL);
                }
                let numero = |e: &Option<Arc<EspacioPid>>| e.as_ref().map(|e| e.numero);
                e.hijos = if numero(&x) == numero(&h.proceso.espacio) { None } else { x };
            }
            Cual::Tiempo(x) => {
                if !solo {
                    return Err(Errno::EUSERS);
                }
                e.tiempo_hijos = x;
                otra_hora |= e.entrar_en_tiempo();
            }
            Cual::Montajes(m) => {
                if !rutas_propias() {
                    return Err(Errno::EINVAL);
                }
                if !c.puede_en_su_espacio(CAMBIAR_RAIZ) {
                    return Err(Errno::EPERM);
                }
                rutas = Some(h.rutas().en(&m));
            }
        }
    }
    if otra_hora {
        vdso::preguntar(&h.memoria())?;
    }
    if let Some(r) = rutas {
        super::landlock::al_montar(h)?;
        let viejas = core::mem::replace(&mut *h.rutas.tomar(), r);
        drop(viejas);
    }
    // Lo que tenía se suelta sin los candados.
    let viejas = core::mem::replace(&mut *h.credenciales.tomar(), c);
    let viejos = core::mem::replace(&mut *h.datos.espacios.tomar(), e);
    drop((viejas, viejos));
    Ok(0)
}
