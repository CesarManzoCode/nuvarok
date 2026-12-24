//! Qué sistema de archivos hay en cada punto de una distribución.
//!
//! Los montajes son de la distribución entera: los ven todos sus procesos. Se
//! guardan en orden de montaje; en un mismo punto manda el último.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use biblioteca::sinc::Mutex;

use super::reales::{self, Real};
use super::{memoria_temporal, virtuales};
use crate::archivo::Nodo;
use crate::errno::{Errno, Res};
use crate::mundo::Mundo;

#[derive(Clone)]
pub struct Montaje {
    pub id: u32,
    pub padre: u32,
    /// Punto donde está, absoluto dentro de la distribución.
    pub punto: Vec<u8>,
    pub raiz: Arc<dyn Nodo>,
    /// Lo que muestra `/proc/self/mounts`: fuente, tipo y opciones.
    pub fuente: String,
    pub tipo: String,
    pub opciones: String,
    pub solo_lectura: bool,
}

#[derive(Default)]
pub struct Montajes {
    pub lista: Mutex<Vec<Arc<Montaje>>>,
}

static SIGUIENTE: AtomicU32 = AtomicU32::new(20);

/// Un número de montaje que nadie más tiene.
pub fn numero_nuevo() -> u32 {
    SIGUIENTE.fetch_add(1, Ordering::Relaxed)
}

impl Montajes {
    /// Monta `raiz` en `punto` (una ruta física de la distribución).
    pub fn montar(
        &self,
        punto: &[u8],
        raiz: Arc<dyn Nodo>,
        fuente: &str,
        tipo: &str,
        opciones: &str,
        solo_lectura: bool,
    ) -> Arc<Montaje> {
        let mut lista = self.lista.tomar();
        let padre = contiene(&lista, punto).map(|m| m.id).unwrap_or(1);
        let m = Arc::new(Montaje {
            id: numero_nuevo(),
            padre,
            punto: punto.to_vec(),
            raiz,
            fuente: fuente.to_string(),
            tipo: tipo.to_string(),
            opciones: opciones.to_string(),
            solo_lectura,
        });
        lista.push(m.clone());
        m
    }

    /// Quita el último montado en `punto`. Con montajes debajo, `EBUSY` salvo
    /// que se suelten con él.
    pub fn desmontar(&self, punto: &[u8], con_lo_de_abajo: bool) -> Res<()> {
        let mut lista = self.lista.tomar();
        let i = lista.iter().rposition(|m| m.punto == punto).ok_or(Errno::EINVAL)?;
        // La raíz de la distribución no se quita.
        if punto == b"/" && lista.iter().filter(|m| m.punto == b"/").count() == 1 {
            return Err(Errno::EBUSY);
        }
        let dentro = |m: &Montaje| m.punto != punto && super::rutas::debajo_de(&m.punto, punto).is_some();
        if lista.iter().any(|m| dentro(m)) {
            if !con_lo_de_abajo {
                return Err(Errno::EBUSY);
            }
        }
        let mut quitados = alloc::vec![lista.remove(i)];
        if con_lo_de_abajo {
            quitados.extend(lista.iter().filter(|m| dentro(m)).cloned());
            lista.retain(|m| !dentro(m));
        }
        // La raíz de un enlazado puede tener la última referencia a un
        // directorio abierto, y cerrarlo le habla al servicio: sin la lista.
        drop(lista);
        drop(quitados);
        Ok(())
    }

    /// El texto de `/proc/self/mounts`; `raiz` es la del proceso (`chroot`).
    pub fn texto_mounts(&self, raiz: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        for (m, punto) in self.visibles(raiz) {
            v.extend_from_slice(&escapar(m.fuente.as_bytes()));
            v.push(b' ');
            v.extend_from_slice(&escapar(&punto));
            v.extend_from_slice(format!(" {} {} 0 0\n", m.tipo, m.opciones_completas()).as_bytes());
        }
        v
    }

    /// El texto de `/proc/self/mountinfo`.
    pub fn texto_mountinfo(&self, raiz: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        for (m, punto) in self.visibles(raiz) {
            let (acceso, super_opciones) =
                if m.solo_lectura { ("ro", "ro") } else { ("rw", "rw") };
            let extras: String =
                m.opciones.split(',').filter(|o| !o.is_empty() && *o != "rw" && *o != "ro").map(|o| format!(",{}", o)).collect();
            // Los mismos números que da `st_dev`.
            let dispositivo = if let Some(r) = m.raiz.como_cualquiera().downcast_ref::<Real>() {
                let volumen = crate::contexto::contexto().archivos.resolver(0, r.ruta(), 0, 0).map(|x| x.volumen);
                format!("8:{}", volumen.unwrap_or(0))
            } else if let Some(n) = memoria_temporal::numero_de(&m.raiz) {
                format!("0:{}", n)
            } else {
                format!("0:{}", m.id)
            };
            v.extend_from_slice(format!("{} {} {} / ", m.id, m.padre, dispositivo).as_bytes());
            v.extend_from_slice(&escapar(&punto));
            v.extend_from_slice(format!(" {}{} - {} ", acceso, extras, m.tipo).as_bytes());
            v.extend_from_slice(&escapar(m.fuente.as_bytes()));
            v.extend_from_slice(format!(" {}\n", super_opciones).as_bytes());
        }
        v
    }

    /// Los montajes que se ven desde `raiz`, con su punto visto desde ella.
    fn visibles(&self, raiz: &[u8]) -> Vec<(Arc<Montaje>, Vec<u8>)> {
        let lista = self.lista.tomar().clone();
        lista
            .into_iter()
            .filter_map(|m| {
                let resto = super::rutas::debajo_de(&m.punto, raiz)?;
                let punto = reales::unir(b"/", resto);
                Some((m, punto))
            })
            .collect()
    }
}

impl Montaje {
    fn opciones_completas(&self) -> String {
        let acceso = if self.solo_lectura { "ro" } else { "rw" };
        let resto: String =
            self.opciones.split(',').filter(|o| !o.is_empty() && *o != "rw" && *o != "ro").map(|o| format!(",{}", o)).collect();
        format!("{}{}", acceso, resto)
    }
}

/// El montaje que contiene a `punto`.
fn contiene<'a>(lista: &'a [Arc<Montaje>], punto: &[u8]) -> Option<&'a Arc<Montaje>> {
    lista.iter().filter(|m| super::rutas::debajo_de(punto, &m.punto).is_some()).max_by_key(|m| m.punto.len())
}

/// Espacios, tabuladores, saltos y barras invertidas, como en `/proc/mounts`.
fn escapar(v: &[u8]) -> Vec<u8> {
    let mut s = Vec::with_capacity(v.len());
    for &b in v {
        match b {
            b' ' | b'\t' | b'\n' | b'\\' => {
                s.extend_from_slice(&[b'\\', b'0' + (b >> 6), b'0' + ((b >> 3) & 7), b'0' + (b & 7)]);
            }
            _ => s.push(b),
        }
    }
    s
}

/// Arma los montajes de una distribución: su raíz (`/linux/<id>` con la
/// conexión de cada quien), `/home` → `/personas`, `/proc`, `/sys`, `/dev`,
/// `/dev/pts`, `/dev/shm`, `/run`, `/run/user/<uid>`, `/tmp` y `/nuvarok` (toda
/// la raíz de Nuvarok).
pub fn armar(mundo: &Mundo) -> Res<()> {
    let m = &mundo.montajes;
    if !m.lista.tomar().is_empty() {
        return Ok(());
    }
    let persona = &crate::contexto::contexto().persona;
    // La raíz de un montaje es una ruta física. En Nuvarok instalado `/linux` y
    // `/personas` son enlaces a la partición: se siguen aquí, porque son de
    // Nuvarok y no de la distribución (E-277).
    let disco = |ruta: &str| -> Arc<dyn Nodo> {
        let fisica = crate::aplicaciones::resolver("", ruta).map_or_else(|| ruta.to_string(), |(fin, _)| fin);
        Real::nuevo(fisica.into_bytes())
    };
    // El formato de verdad del volumen de cada uno.
    let formato = |ruta: &str| {
        let c = &crate::contexto::contexto().archivos;
        c.info_volumen_en(0, ruta.as_bytes()).map(|i| i.formato).unwrap_or_else(|_| String::from("ext4"))
    };
    let temporal = |permisos: u32, dueno: u32, grupo: u32| memoria_temporal::nueva(permisos, dueno, grupo);
    // La raíz se apunta con el número 1, que es su propio padre.
    m.lista.tomar().push(Arc::new(Montaje {
        id: 1,
        padre: 1,
        punto: b"/".to_vec(),
        raiz: disco(&mundo.raiz),
        fuente: String::from("nuvarok"),
        tipo: formato(&mundo.raiz),
        opciones: String::from("relatime"),
        solo_lectura: false,
    }));
    m.montar(b"/home", disco("/personas"), "nuvarok", &formato("/personas"), "relatime", false);
    m.montar(b"/nuvarok", disco("/"), "nuvarok", &formato("/"), "relatime", false);
    m.montar(b"/proc", virtuales::raiz_proc(), "proc", "proc", "nosuid,nodev,noexec", false);
    m.montar(b"/sys", virtuales::raiz_sys(), "sysfs", "sysfs", "nosuid,nodev,noexec", false);
    m.montar(b"/dev", virtuales::raiz_dev(), "devtmpfs", "devtmpfs", "nosuid", false);
    m.montar(b"/dev/pts", crate::terminal::pty::raiz(), "devpts", "devpts", "nosuid,noexec", false);
    m.montar(b"/dev/shm", temporal(0o1777, 0, 0), "tmpfs", "tmpfs", "nosuid,nodev", false);
    m.montar(b"/run", temporal(0o755, 0, 0), "tmpfs", "tmpfs", "nosuid,nodev", false);
    m.montar(b"/tmp", temporal(0o1777, 0, 0), "tmpfs", "tmpfs", "nosuid,nodev", false);
    // `/run/user/<uid>` de quien abrió la sesión.
    let usuario = format!("{}", persona.uid);
    let propio = temporal(0o700, persona.uid, persona.gid);
    memoria_temporal::crear_directorios(
        m.lista.tomar().iter().find(|x| x.punto == b"/run").map(|x| x.raiz.clone()).ok_or(Errno::EINVAL)?,
        &[(b"user", 0o755, 0, 0), (usuario.as_bytes(), 0o700, persona.uid, persona.gid)],
    )?;
    memoria_temporal::crear_directorios(
        m.lista.tomar().iter().find(|x| x.punto == b"/run").map(|x| x.raiz.clone()).ok_or(Errno::EINVAL)?,
        &[(b"udev", 0o755, 0, 0)],
    )?;
    m.montar(b"/run/udev", virtuales::raiz_udev(), "tmpfs", "tmpfs", "ro,nosuid,nodev", true);
    m.montar(format!("/run/user/{}", persona.uid).as_bytes(), propio, "tmpfs", "tmpfs", "nosuid,nodev", false);
    Ok(())
}
