//! Espacios de nombres: el de usuario, el de red y el de comunicación (System V
//! y colas POSIX). Quien no pidió ninguno está en los de su distribución.
//!
//! Las capacidades de un espacio de usuario valen solo sobre lo que ese espacio
//! posee: `Credenciales::puede` es siempre sobre la distribución y dentro de
//! uno da falso; lo que un espacio sí deja pregunta `puede_en_su_espacio`.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};

use biblioteca::sinc::Mutex;

use super::nacer::clon;
use crate::errno::{Errno, Res};
use crate::eventos::EspacioIpc;
use crate::hilo::Hilo;
use crate::sistema::Credenciales;
use crate::sistema::identidad::{self, cap};

/// Espacios de usuario uno dentro de otro, como mucho.
const NIVELES: u32 = 32;
/// Con quién se ve lo que no está en el mapa.
pub const SIN_MAPA: u32 = 65534;

/// Los que abre `clone` y `unshare`; los demás dan `EPERM`.
const PROPIOS: u64 = clon::USUARIOS | clon::RED | clon::COMUNICACION;

/// Números de `/proc/<pid>/ns`: los de la distribución quedan debajo.
static SIGUIENTE: AtomicU64 = AtomicU64::new(4_026_532_000);

fn numero_nuevo() -> u64 {
    SIGUIENTE.fetch_add(1, Ordering::Relaxed)
}

#[derive(Default)]
struct Mapas {
    uid: Option<u32>,
    gid: Option<u32>,
    sin_grupos: bool,
}

/// Un espacio de usuario. Su mapa nombra a una sola persona, la que lo creó, y
/// con su mismo número: los identificadores no se traducen.
pub struct EspacioUsuario {
    pub numero: u64,
    padre: Option<Arc<EspacioUsuario>>,
    nivel: u32,
    mapas: Mutex<Mapas>,
}

impl EspacioUsuario {
    pub fn con_uid(&self) -> bool {
        self.mapas.tomar().uid.is_some()
    }

    pub fn con_gid(&self) -> bool {
        self.mapas.tomar().gid.is_some()
    }
}

/// Un espacio de red aparte: sin interfaces, con sus propios nombres abstractos.
pub struct EspacioRed {
    pub numero: u64,
}

/// En cuáles está un hilo; `None` = en el de su distribución.
#[derive(Clone, Default)]
pub struct Espacios {
    pub red: Option<Arc<EspacioRed>>,
    pub ipc: Option<Arc<EspacioIpc>>,
    /// Hizo `unshare(CLONE_NEWPID)`: sus hijos irían a un espacio de procesos
    /// que aquí no puede tener ninguno, como uno cuyo primer proceso ya murió.
    pub sin_hijos: bool,
}

/// El espacio de red de `h`, si no es el de su distribución.
pub fn red(h: &Hilo) -> Option<Arc<EspacioRed>> {
    h.datos.espacios.tomar().red.clone()
}

/// Si quien tiene `a` puede mirar dentro de quien tiene `b`: están en el mismo
/// espacio de usuario o el de `b` cuelga del de `a`.
pub fn alcanza(a: &Credenciales, b: &Credenciales) -> bool {
    let Some(mio) = &a.espacio else { return true };
    let mut otro = b.espacio.as_ref();
    while let Some(o) = otro {
        if Arc::ptr_eq(o, mio) {
            return true;
        }
        otro = o.padre.as_ref();
    }
    false
}

fn usuario_nuevo(h: &Hilo, c: &Credenciales) -> Res<Arc<Credenciales>> {
    let nivel = c.espacio.as_ref().map_or(0, |e| e.nivel) + 1;
    if nivel > NIVELES {
        return Err(Errno::ENOSPC);
    }
    // Quien no tiene número en el suyo no puede dárselo a otro, y con la raíz
    // cambiada las capacidades nuevas dejarían salir de ella.
    let con_numeros = c.espacio.as_ref().is_none_or(|e| e.con_uid() && e.con_gid());
    if !con_numeros || h.rutas().raiz.tomar().ruta != b"/" {
        return Err(Errno::EPERM);
    }
    let nuevo = EspacioUsuario { numero: numero_nuevo(), padre: c.espacio.clone(), nivel, mapas: Mutex::new(Mapas::default()) };
    identidad::en_espacio(c, Arc::new(nuevo))
}

/// Las credenciales y los espacios que piden `banderas`, sin ponérselos a nadie.
/// `separar`: lo pide `unshare`, y el de procesos es para los hijos.
pub fn pedir(h: &Hilo, banderas: u64, separar: bool) -> Res<(Arc<Credenciales>, Espacios)> {
    let mut c = h.credenciales();
    let mut e = h.datos.espacios.tomar().clone();
    let pedidos = banderas & (clon::ESPACIOS | clon::TIEMPO);
    if pedidos == 0 {
        return Ok((c, e));
    }
    let deja = PROPIOS | if separar { clon::PROCESOS } else { 0 };
    if pedidos & !deja != 0 {
        return Err(Errno::EPERM);
    }
    if pedidos & clon::USUARIOS != 0 {
        c = usuario_nuevo(h, &c)?;
    }
    if pedidos & !clon::USUARIOS != 0 && !c.puede_en_su_espacio(cap::SYS_ADMIN) {
        return Err(Errno::EPERM);
    }
    if pedidos & clon::RED != 0 {
        e.red = Some(Arc::new(EspacioRed { numero: numero_nuevo() }));
    }
    if pedidos & clon::COMUNICACION != 0 {
        e.ipc = Some(EspacioIpc::aislado(numero_nuevo()));
    }
    e.sin_hijos |= pedidos & clon::PROCESOS != 0;
    Ok((c, e))
}

/// El número de un espacio de `h` para `/proc/<pid>/ns`; `None` = el de fábrica.
pub fn numero(h: &Hilo, cual: &str) -> Option<u64> {
    match cual {
        "user" => h.credenciales().espacio.as_ref().map(|e| e.numero),
        "net" => red(h).map(|r| r.numero),
        "ipc" => h.datos.espacios.tomar().ipc.as_ref().map(|i| i.numero),
        _ => None,
    }
}

// ---- `uid_map`, `gid_map` y `setgroups` --------------------------------------

/// Cuál de los tres archivos.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mapa {
    Uid,
    Gid,
    Grupos,
}

pub fn leer_mapa(q: &Hilo, cual: Mapa) -> String {
    let renglon = |n: u32, cuantos: u32| format!("{:>10} {:>10} {:>10}\n", n, n, cuantos);
    let c = q.credenciales();
    let Some(e) = &c.espacio else {
        return if cual == Mapa::Grupos { String::from("allow\n") } else { renglon(0, u32::MAX) };
    };
    let m = e.mapas.tomar();
    match cual {
        Mapa::Uid => m.uid.map_or_else(String::new, |n| renglon(n, 1)),
        Mapa::Gid => m.gid.map_or_else(String::new, |n| renglon(n, 1)),
        Mapa::Grupos => String::from(if m.sin_grupos { "deny\n" } else { "allow\n" }),
    }
}

/// Lo que `h` escribe en el mapa de `q`.
pub fn escribir_mapa(h: &Hilo, q: &Hilo, cual: Mapa, datos: &[u8]) -> Res<()> {
    let (yo, suyas) = (h.credenciales(), q.credenciales());
    let e = suyas.espacio.as_ref().ok_or(Errno::EPERM)?;
    // Desde dentro o desde el espacio que lo contiene.
    let mio = yo.espacio.as_ref();
    let dentro = mio.is_some_and(|m| Arc::ptr_eq(m, e));
    let encima = match (mio, &e.padre) {
        (None, None) => true,
        (Some(m), Some(p)) => Arc::ptr_eq(m, p),
        _ => false,
    };
    if !dentro && !encima {
        return Err(Errno::EPERM);
    }
    let texto = core::str::from_utf8(datos).map_err(|_| Errno::EINVAL)?.trim();
    let mut m = e.mapas.tomar();
    if cual == Mapa::Grupos {
        return match texto {
            "deny" if m.gid.is_none() || m.sin_grupos => {
                m.sin_grupos = true;
                Ok(())
            }
            "allow" if !m.sin_grupos => Ok(()),
            "deny" | "allow" => Err(Errno::EPERM),
            _ => Err(Errno::EINVAL),
        };
    }
    let mut numeros = [0u32; 3];
    let mut partes = texto.split_ascii_whitespace();
    for n in &mut numeros {
        *n = partes.next().and_then(|p| p.parse().ok()).ok_or(Errno::EINVAL)?;
    }
    let [adentro, afuera, cuantos] = numeros;
    if cuantos == 0 {
        return Err(Errno::EINVAL);
    }
    let sin_grupos = m.sin_grupos;
    let (lugar, propio) = match cual {
        Mapa::Uid => (&mut m.uid, yo.euid),
        _ => (&mut m.gid, yo.egid),
    };
    // Se escribe una vez, y solo a uno mismo con su número.
    if lugar.is_some()
        || partes.next().is_some()
        || cuantos != 1
        || afuera != propio
        || adentro != afuera
        || cual == Mapa::Gid && !sin_grupos
    {
        return Err(Errno::EPERM);
    }
    *lugar = Some(adentro);
    Ok(())
}
