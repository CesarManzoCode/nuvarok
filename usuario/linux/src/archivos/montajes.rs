//! Qué sistema de archivos hay en cada punto de una distribución.
//!
//! Los montajes son de la distribución entera: los ven todos sus procesos. Se
//! guardan en orden de montaje; en un mismo punto manda el último.
//!
//! Lo que cambia la ruta de algo que ya se tiene (renombrar un directorio, mover
//! o remontar un montaje) se anota con un número ([`Cambio`]). Cada
//! [`Lugar`] recuerda hasta cuál está corregido y aplica los que le falten al
//! usarse: así da igual dónde estuviera guardado.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use biblioteca::sinc::Mutex;

use super::reales::{self, Real};
use super::rutas::{Lugar, Par, debajo_de, trasladar};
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
    /// El sistema de archivos que muestra ([`DISCO`] o el número del montaje que
    /// lo estrenó), y la ruta de `raiz` por dentro de él.
    pub sistema: u32,
    pub dentro: Vec<u8>,
    /// Los de su distribución.
    pub conjunto: Weak<Montajes>,
    /// Lo que muestra `/proc/self/mounts`: fuente, tipo y opciones.
    pub fuente: String,
    pub tipo: String,
    pub opciones: String,
    pub solo_lectura: bool,
}

/// `Montaje::sistema` de los archivos de Nuvarok: ahí `dentro` es una ruta suya.
pub const DISCO: u32 = 0;

#[derive(Default)]
pub struct Montajes {
    pub lista: Mutex<Vec<Arc<Montaje>>>,
    /// Los últimos cambios. Se toma solo o con `lista` ya tomada, nunca al revés.
    cambios: Mutex<VecDeque<Arc<Cambio>>>,
    /// El número del último. Solo cambia con los dos candados tomados.
    numero: AtomicU64,
}

/// Cambios que quedan al recortar; se recorta al llegar al doble.
const CAMBIOS_GUARDADOS: usize = 128;

/// Algo que cambió la ruta, o el montaje, de lo que ya se tenía.
pub struct Cambio {
    numero: u64,
    /// Los directorios que cambiaron de nombre, por dentro de `sistema`.
    sistema: u32,
    pares: Vec<Par>,
    movidos: Vec<Movido>,
}

/// Lo que un cambio le hizo a un montaje.
struct Movido {
    id: u32,
    punto: Vec<u8>,
    punto_nuevo: Vec<u8>,
    /// Lo que cambió de nombre dentro de él, visto desde su punto.
    pares: Vec<Par>,
    /// Cómo quedó. No lo sostiene: su raíz puede tener algo abierto.
    montaje: Weak<Montaje>,
}

impl Cambio {
    pub fn aplicar(&self, l: &mut Lugar) {
        if self.sistema == DISCO
            && let Some(real) = l.nodo.como_cualquiera().downcast_ref::<Real>().and_then(|r| r.renombrado(&self.pares))
        {
            l.nodo = real;
        }
        let Some(id) = l.montaje.as_ref().map(|m| m.id) else { return };
        let Some(m) = self.movidos.iter().find(|m| m.id == id) else { return };
        if let Some(resto) = debajo_de(&l.ruta, &m.punto) {
            let resto = trasladar(resto, &m.pares).unwrap_or_else(|| resto.to_vec());
            l.ruta = reales::unir(&m.punto_nuevo, &resto);
        }
        if let Some(nuevo) = m.montaje.upgrade() {
            l.montaje = Some(nuevo);
        }
    }
}

/// El punto de `m` tras los cambios de nombre de dentro de cada montaje, y si se
/// movió uno (`fijo`), con él en su sitio nuevo.
fn punto_tras(
    lista: &[Arc<Montaje>],
    m: &Montaje,
    internos: &BTreeMap<u32, Vec<Par>>,
    fijo: Option<(u32, &[u8])>,
    vueltas: usize,
) -> Vec<u8> {
    if let Some((id, punto)) = fijo
        && id == m.id
    {
        return punto.to_vec();
    }
    let igual = || m.punto.clone();
    if vueltas == 0 {
        return igual();
    }
    let Some(p) = lista.iter().find(|x| x.id == m.padre && x.id != m.id) else { return igual() };
    let Some(resto) = debajo_de(&m.punto, &p.punto) else { return igual() };
    let resto = internos.get(&p.id).and_then(|v| trasladar(resto, v)).unwrap_or_else(|| resto.to_vec());
    reales::unir(&punto_tras(lista, p, internos, fijo, vueltas - 1), &resto)
}

static SIGUIENTE: AtomicU32 = AtomicU32::new(20);

/// Un número de montaje que nadie más tiene.
pub fn numero_nuevo() -> u32 {
    SIGUIENTE.fetch_add(1, Ordering::Relaxed)
}

impl Montajes {
    /// La lista y el número del último cambio que ya tiene.
    pub fn foto(&self) -> (Vec<Arc<Montaje>>, u64) {
        let lista = self.lista.tomar();
        (lista.clone(), self.numero())
    }

    /// El número del último cambio.
    pub fn numero(&self) -> u64 {
        self.numero.load(Ordering::SeqCst)
    }

    /// El número del último cambio y los que siguen al `desde`; `None` si alguno
    /// ya no está.
    pub fn cambios_desde(&self, desde: u64) -> (u64, Option<Vec<Arc<Cambio>>>) {
        let cambios = self.cambios.tomar();
        let ultimo = self.numero();
        let primero = cambios.front().map_or(ultimo + 1, |c| c.numero);
        let faltan = (desde + 1 >= primero).then(|| cambios.iter().filter(|c| c.numero > desde).cloned().collect());
        (ultimo, faltan)
    }

    /// Anota un cambio. Se llama con la lista tomada, para que nadie la vea
    /// cambiada con el número viejo.
    fn anotar(&self, sistema: u32, pares: Vec<Par>, movidos: Vec<Movido>) {
        let mut cambios = self.cambios.tomar();
        let numero = self.numero() + 1;
        cambios.push_back(Arc::new(Cambio { numero, sistema, pares, movidos }));
        self.numero.store(numero, Ordering::SeqCst);
    }

    /// Toca corregir todo lo que se tiene y recortar.
    pub fn por_recortar(&self) -> bool {
        self.cambios.tomar().len() >= 2 * CAMBIOS_GUARDADOS
    }

    /// Olvida los cambios viejos, con todo corregido al menos hasta `hasta`.
    pub fn recortar(&self, hasta: u64) {
        let mut cambios = self.cambios.tomar();
        while cambios.front().is_some_and(|c| c.numero + CAMBIOS_GUARDADOS as u64 <= hasta) {
            cambios.pop_front();
        }
    }

    /// Unos directorios de `sistema` cambiaron de nombre a la vez (rutas por
    /// dentro de él): se mueven los montajes que había debajo, por cualquiera de
    /// los que los muestran.
    pub fn renombrado(&self, sistema: u32, pares: &[Par]) {
        // Se sueltan después que la lista: pueden cerrar algo en el servicio.
        let mut viejos: Vec<Arc<Montaje>> = Vec::new();
        let mut lista = self.lista.tomar();
        if lista.iter().all(|m| m.sistema != sistema) {
            return;
        }
        let mut internos: BTreeMap<u32, Vec<Par>> = BTreeMap::new();
        for m in lista.iter().filter(|m| m.sistema == sistema) {
            let suyos = pares.iter().filter_map(|(viejo, nuevo)| {
                let viejo = debajo_de(viejo, &m.dentro).filter(|r| !r.is_empty())?;
                let nuevo = debajo_de(nuevo, &m.dentro).filter(|r| !r.is_empty())?;
                Some((viejo.to_vec(), nuevo.to_vec()))
            });
            internos.insert(m.id, suyos.collect());
        }
        let puntos: Vec<Vec<u8>> = lista.iter().map(|m| punto_tras(&lista, m, &internos, None, lista.len())).collect();
        let mut movidos = Vec::new();
        for (m, punto) in lista.iter_mut().zip(puntos) {
            let dentro = if m.sistema == sistema { trasladar(&m.dentro, pares) } else { None };
            let suyos = internos.remove(&m.id).unwrap_or_default();
            if dentro.is_none() && suyos.is_empty() && punto == m.punto {
                continue;
            }
            let antes = m.punto.clone();
            if dentro.is_some() || punto != m.punto {
                let mut nuevo = (**m).clone();
                nuevo.punto = punto;
                if let Some(d) = dentro {
                    if let Some(r) = m.raiz.como_cualquiera().downcast_ref::<Real>().and_then(|r| r.renombrado(pares)) {
                        nuevo.raiz = r;
                    }
                    nuevo.dentro = d;
                }
                viejos.push(core::mem::replace(m, Arc::new(nuevo)));
            }
            movidos.push(Movido {
                id: m.id,
                punto: antes,
                punto_nuevo: m.punto.clone(),
                pares: suyos,
                montaje: Arc::downgrade(m),
            });
        }
        self.anotar(sistema, pares.to_vec(), movidos);
    }

    /// `MS_MOVE`: el último montado en `de` pasa a `a`, dentro del montaje
    /// `padre`, con lo que tiene debajo.
    pub fn mover(&self, de: &[u8], a: &[u8], padre: u32) -> Res<()> {
        let mut viejos: Vec<Arc<Montaje>> = Vec::new();
        let mut lista = self.lista.tomar();
        let i = lista.iter().rposition(|m| m.punto == de).ok_or(Errno::EINVAL)?;
        let id = lista[i].id;
        let puntos: Vec<Vec<u8>> =
            lista.iter().map(|m| punto_tras(&lista, m, &BTreeMap::new(), Some((id, a)), lista.len())).collect();
        let mut movidos = Vec::new();
        for (m, punto) in lista.iter_mut().zip(puntos) {
            if punto == m.punto && m.id != id {
                continue;
            }
            let mut nuevo = (**m).clone();
            let antes = core::mem::replace(&mut nuevo.punto, punto);
            if m.id == id {
                nuevo.padre = padre;
            }
            viejos.push(core::mem::replace(m, Arc::new(nuevo)));
            movidos.push(Movido {
                id: m.id,
                punto: antes,
                punto_nuevo: m.punto.clone(),
                pares: Vec::new(),
                montaje: Arc::downgrade(m),
            });
        }
        // En su sitio nuevo manda él.
        let m = lista.remove(i);
        lista.push(m);
        self.anotar(DISCO, Vec::new(), movidos);
        Ok(())
    }

    /// `MS_REMOUNT`: lo que ya estaba abierto ve también las opciones nuevas.
    pub fn remontar(&self, punto: &[u8], opciones: String, solo_lectura: bool) -> Res<()> {
        let mut lista = self.lista.tomar();
        let m = lista.iter_mut().rev().find(|m| m.punto == punto).ok_or(Errno::EINVAL)?;
        let mut nuevo = (**m).clone();
        nuevo.solo_lectura = solo_lectura;
        nuevo.opciones = opciones;
        *m = Arc::new(nuevo);
        let movido = Movido {
            id: m.id,
            punto: m.punto.clone(),
            punto_nuevo: m.punto.clone(),
            pares: Vec::new(),
            montaje: Arc::downgrade(m),
        };
        self.anotar(DISCO, Vec::new(), alloc::vec![movido]);
        Ok(())
    }

    /// Monta `raiz` en `punto` (una ruta física de la distribución).
    pub fn montar(
        self: &Arc<Self>,
        punto: &[u8],
        raiz: Arc<dyn Nodo>,
        fuente: &str,
        tipo: &str,
        opciones: &str,
        solo_lectura: bool,
    ) -> Arc<Montaje> {
        let id = numero_nuevo();
        let (sistema, dentro) = match raiz.como_cualquiera().downcast_ref::<Real>() {
            Some(r) => (DISCO, r.ruta().to_vec()),
            None => (id, b"/".to_vec()),
        };
        self.agregar(Montaje {
            id,
            padre: id,
            punto: punto.to_vec(),
            raiz,
            sistema,
            dentro,
            conjunto: Arc::downgrade(self),
            fuente: fuente.to_string(),
            tipo: tipo.to_string(),
            opciones: opciones.to_string(),
            solo_lectura,
        })
    }

    /// Monta en `punto` lo que ya muestra `de`, desde `raiz`, que por dentro de su
    /// sistema es `dentro`.
    pub fn enlazar(&self, punto: &[u8], raiz: Arc<dyn Nodo>, de: &Montaje, dentro: Vec<u8>) {
        let id = numero_nuevo();
        self.agregar(Montaje { id, padre: id, punto: punto.to_vec(), raiz, dentro, ..de.clone() });
    }

    /// Lo pone el último, dentro del que contiene su punto (`padre` se ignora).
    pub fn agregar(&self, mut m: Montaje) -> Arc<Montaje> {
        let mut lista = self.lista.tomar();
        // La raíz de la distribución es su propio padre.
        if let Some(padre) = contiene(&lista, &m.punto) {
            m.padre = padre.id;
        }
        let m = Arc::new(m);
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
        let dentro = |m: &Montaje| m.punto != punto && debajo_de(&m.punto, punto).is_some();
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
                let resto = debajo_de(&m.punto, raiz)?;
                let punto = reales::unir(b"/", resto);
                Some((m, punto))
            })
            .collect()
    }
}

impl Montaje {
    /// Una ruta de la distribución que se ve por él, por dentro de su sistema.
    pub fn por_dentro(&self, ruta: &[u8]) -> Option<Vec<u8>> {
        debajo_de(ruta, &self.punto).map(|resto| reales::unir(&self.dentro, resto))
    }

    fn opciones_completas(&self) -> String {
        let acceso = if self.solo_lectura { "ro" } else { "rw" };
        let resto: String =
            self.opciones.split(',').filter(|o| !o.is_empty() && *o != "rw" && *o != "ro").map(|o| format!(",{}", o)).collect();
        format!("{}{}", acceso, resto)
    }
}

/// El montaje que contiene a `punto`.
fn contiene<'a>(lista: &'a [Arc<Montaje>], punto: &[u8]) -> Option<&'a Arc<Montaje>> {
    lista.iter().filter(|m| debajo_de(punto, &m.punto).is_some()).max_by_key(|m| m.punto.len())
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
    m.montar(b"/", disco(&mundo.raiz), "nuvarok", &formato(&mundo.raiz), "relatime", false);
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
