//! Qué sistema de archivos hay en cada punto de una distribución.
//!
//! Los de la distribución los ven todos sus procesos, salvo los que pidieron un
//! espacio de montajes propio (`CLONE_NEWNS`): ese empieza con una copia. Cada
//! [`Montajes`] es un espacio.
//!
//! Son un árbol: cada montaje está en un punto de su padre, y lo que se monta
//! sobre él en ese mismo punto es hijo suyo. El punto se guarda como ruta absoluta
//! dentro del espacio, pero qué se ve en una ruta depende también de en qué
//! montaje se está. De un montaje que se tenga guardado, `padre`, `grupo` y
//! `maestro` pueden ser viejos: valen los del que está en la lista.
//!
//! Montar, mover, copiar y desmontar se hace con `rutas::RENOMBRANDO` tomado.
//!
//! Lo que cambia la ruta de algo que ya se tiene (renombrar un directorio, mover
//! o remontar un montaje) se anota con un número ([`Cambio`]). Cada
//! [`Lugar`] recuerda hasta cuál está corregido y aplica los que le falten al
//! usarse: así da igual dónde estuviera guardado.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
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
use crate::procesos::espacios::{EspacioUsuario, mismo_usuario};

#[derive(Clone)]
pub struct Montaje {
    pub id: u32,
    /// Sobre cuál está; la raíz del espacio es su propio padre.
    pub padre: u32,
    /// Punto donde está, absoluto dentro del espacio.
    pub punto: Vec<u8>,
    pub raiz: Arc<dyn Nodo>,
    /// El sistema de archivos que muestra ([`DISCO`] o el número del montaje que
    /// lo estrenó), y la ruta de `raiz` por dentro de él.
    pub sistema: u32,
    pub dentro: Vec<u8>,
    /// `dentro` del que lo estrenó: desde ahí se cuenta su raíz en `mountinfo`.
    pub base: Vec<u8>,
    /// El espacio donde está.
    pub conjunto: Weak<Montajes>,
    /// Lo que muestra `/proc/self/mounts`: fuente, tipo y opciones, las del
    /// montaje y las propias del sistema de archivos.
    pub fuente: String,
    pub tipo: String,
    pub opciones: String,
    pub datos: String,
    pub solo_lectura: bool,
    /// El espacio de usuario que estrenó el sistema de archivos.
    pub estreno: Option<Arc<EspacioUsuario>>,
    /// Vino de un espacio de otro usuario: solo se quita con el que lo sostiene.
    pub atado: bool,
    /// Las `fija::*` que ya no se pueden quitar.
    pub fijas: u32,
    /// Los del mismo grupo se copian lo que se monte en ellos (0 = ninguno); de
    /// los del `maestro` solo se recibe.
    pub grupo: u32,
    pub maestro: u32,
    /// `MS_UNBINDABLE`.
    pub sin_enlazar: bool,
}

/// `Montaje::fijas`, con los números de `mount`.
pub mod fija {
    pub const LECTURA: u32 = 1;
    pub const SIN_SUID: u32 = 2;
    pub const SIN_APARATOS: u32 = 4;
    pub const SIN_EJECUTAR: u32 = 8;
}

/// Los atributos de un montaje, con los números de `mount_setattr`. Los cuatro
/// primeros son los de [`fija`].
pub mod atributo {
    pub const LECTURA: u64 = 1;
    /// El campo de las horas: vale una sola de sus opciones, y 0 es `relatime`.
    pub const HORAS: u64 = 0x70;
    pub const SIN_HORAS: u64 = 0x10;
    pub const HORAS_ESTRICTAS: u64 = 0x20;
    pub const SIN_HORAS_EN_DIRECTORIOS: u64 = 0x80;
    pub const CON_MAPA: u64 = 0x10_0000;
    pub const SIN_SEGUIR_ENLACES: u64 = 0x20_0000;
    /// Cómo se llama cada uno en las opciones; las horas van aparte.
    pub const NOMBRES: [(u64, &str); 5] =
        [(2, "nosuid"), (4, "nodev"), (8, "noexec"), (SIN_HORAS_EN_DIRECTORIOS, "nodiratime"), (SIN_SEGUIR_ENLACES, "nosymfollow")];
}

/// `Montaje::sistema` de los archivos de Nuvarok: ahí `dentro` es una ruta suya.
pub const DISCO: u32 = 0;

/// Un espacio de montajes.
pub struct Montajes {
    /// El de `/proc/<pid>/ns/mnt`; 0 = el de una distribución.
    pub espacio: u64,
    pub dueno: Option<Arc<EspacioUsuario>>,
    pub lista: Mutex<Vec<Arc<Montaje>>>,
    /// Los últimos cambios. Se toma solo o con `lista` ya tomada, nunca al revés.
    cambios: Mutex<VecDeque<Arc<Cambio>>>,
    /// El número del último. Solo cambia con los dos candados tomados.
    numero: AtomicU64,
}

/// Todos los espacios: lo que cambia en el disco y lo que se reparte entre
/// montajes de un grupo llega a cada uno.
static ESPACIOS: Mutex<Vec<Weak<Montajes>>> = Mutex::new(Vec::new());

pub fn todos() -> Vec<Arc<Montajes>> {
    ESPACIOS.tomar().iter().filter_map(Weak::upgrade).collect()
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
/// movieron algunos (`fijos`), con ellos en su sitio nuevo.
fn punto_tras(
    lista: &[Arc<Montaje>],
    m: &Montaje,
    internos: &BTreeMap<u32, Vec<Par>>,
    fijos: &[(u32, Vec<u8>)],
    vueltas: usize,
) -> Vec<u8> {
    if let Some((_, punto)) = fijos.iter().find(|f| f.0 == m.id) {
        return punto.clone();
    }
    let igual = || m.punto.clone();
    if vueltas == 0 {
        return igual();
    }
    let Some(p) = lista.iter().find(|x| x.id == m.padre && x.id != m.id) else { return igual() };
    let Some(resto) = debajo_de(&m.punto, &p.punto) else { return igual() };
    let resto = internos.get(&p.id).and_then(|v| trasladar(resto, v)).unwrap_or_else(|| resto.to_vec());
    reales::unir(&punto_tras(lista, p, internos, fijos, vueltas - 1), &resto)
}

static SIGUIENTE: AtomicU32 = AtomicU32::new(20);
static SIGUIENTE_GRUPO: AtomicU32 = AtomicU32::new(1);

fn grupo_nuevo() -> u32 {
    SIGUIENTE_GRUPO.fetch_add(1, Ordering::Relaxed)
}

/// Un número de montaje que nadie más tiene.
pub fn numero_nuevo() -> u32 {
    SIGUIENTE.fetch_add(1, Ordering::Relaxed)
}

/// El montaje que se ve donde está `m`: el último de los puestos uno sobre otro.
pub fn encima<'a>(lista: &'a [Arc<Montaje>], mut m: &'a Arc<Montaje>) -> &'a Arc<Montaje> {
    while let Some(otro) = lista.iter().find(|x| x.padre == m.id && x.id != m.id && x.punto == m.punto) {
        m = otro;
    }
    m
}

/// Lo que se ve montado en `ruta` del montaje `padre`.
pub fn montado_en<'a>(lista: &'a [Arc<Montaje>], padre: u32, ruta: &[u8]) -> Option<&'a Arc<Montaje>> {
    let m = lista.iter().find(|m| m.padre == padre && m.id != padre && m.punto == ruta)?;
    Some(encima(lista, m))
}

/// El montaje que se ve en `ruta` bajando desde la raíz del espacio.
pub fn montaje_de<'a>(lista: &'a [Arc<Montaje>], ruta: &[u8]) -> Option<&'a Arc<Montaje>> {
    let mut m = encima(lista, lista.iter().find(|m| m.padre == m.id)?);
    // El más cercano primero: tapa lo que su padre tenga más abajo.
    while let Some(hijo) = lista
        .iter()
        .filter(|x| x.padre == m.id && x.id != m.id && x.punto != m.punto && debajo_de(ruta, &x.punto).is_some())
        .min_by_key(|x| x.punto.len())
    {
        m = encima(lista, hijo);
    }
    Some(m)
}

/// `id` y todo lo que tiene montado encima y debajo, cada padre antes que sus
/// hijos.
pub fn arbol(lista: &[Arc<Montaje>], id: u32) -> Vec<Arc<Montaje>> {
    let mut v: Vec<Arc<Montaje>> = lista.iter().filter(|m| m.id == id).cloned().collect();
    let mut i = 0;
    while let Some(m) = v.get(i).cloned() {
        v.extend(lista.iter().filter(|x| x.padre == m.id && x.id != m.id).cloned());
        i += 1;
    }
    v
}

/// Cambia el montaje `id` de la lista; el anterior queda en `viejos`, para
/// soltarlo después que ella.
fn retocar(lista: &mut [Arc<Montaje>], id: u32, viejos: &mut Vec<Arc<Montaje>>, f: impl FnOnce(&mut Montaje)) {
    if let Some(m) = lista.iter_mut().find(|m| m.id == id) {
        let mut nuevo = (**m).clone();
        f(&mut nuevo);
        viejos.push(core::mem::replace(m, Arc::new(nuevo)));
    }
}

/// Dónde se repite lo que se monta en un punto de un montaje compartido.
struct Destino {
    conjunto: Arc<Montajes>,
    padre: u32,
    punto: Vec<u8>,
    /// Grupo y maestro de cada montaje del árbol que se copia.
    grupos: Vec<(u32, u32)>,
}

/// Los pares y los esclavos de `p` que muestran `punto`. `grupos`: el grupo y el
/// maestro de cada montaje que se va a poner ahí.
fn destinos(p: &Montaje, punto: &[u8], grupos: Vec<(u32, u32)>) -> Vec<Destino> {
    let mut v = Vec::new();
    let Some(dentro) = p.por_dentro(punto).filter(|_| p.grupo != 0) else { return v };
    let espacios: Vec<(Arc<Montajes>, Vec<Arc<Montaje>>)> = todos().into_iter().map(|c| (c.clone(), c.foto().0)).collect();
    let mut vistos = alloc::vec![p.grupo];
    let mut faltan = alloc::vec![(p.grupo, grupos)];
    while let Some((grupo, grupos)) = faltan.pop() {
        for (conjunto, lista) in &espacios {
            for q in lista.iter().filter(|q| q.id != p.id) {
                let suyos = if q.grupo == grupo {
                    grupos.clone()
                } else if q.maestro != grupo {
                    continue;
                } else if q.grupo == 0 {
                    grupos.iter().map(|g| (0, g.0)).collect()
                } else {
                    // Un esclavo que a su vez comparte: se sigue con los suyos.
                    if !vistos.contains(&q.grupo) {
                        vistos.push(q.grupo);
                        faltan.push((q.grupo, grupos.iter().map(|g| (grupo_nuevo(), g.0)).collect()));
                    }
                    continue;
                };
                let Some(resto) = debajo_de(&dentro, &q.dentro) else { continue };
                v.push(Destino { conjunto: conjunto.clone(), padre: q.id, punto: reales::unir(&q.punto, resto), grupos: suyos });
            }
        }
    }
    v
}

/// Se fue el último de un grupo: sus esclavos pasan al maestro que él tenía.
fn sin_grupo(grupo: u32, maestro: u32) {
    let espacios = todos();
    if grupo == 0 || espacios.iter().any(|c| c.lista.tomar().iter().any(|m| m.grupo == grupo)) {
        return;
    }
    for c in espacios {
        let mut viejos = Vec::new();
        let mut lista = c.lista.tomar();
        let suyos: Vec<u32> = lista.iter().filter(|m| m.maestro == grupo).map(|m| m.id).collect();
        for id in suyos {
            retocar(&mut lista, id, &mut viejos, |m| m.maestro = maestro);
        }
        drop(lista);
    }
}

/// Lo que `mount` puede hacer con lo que se reparte.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Reparto {
    Compartido,
    Esclavo,
    Privado,
    SinEnlazar,
}

impl Montajes {
    pub fn nuevo(espacio: u64, dueno: Option<Arc<EspacioUsuario>>) -> Arc<Montajes> {
        let m = Arc::new(Montajes {
            espacio,
            dueno,
            lista: Mutex::default(),
            cambios: Mutex::default(),
            numero: AtomicU64::new(0),
        });
        let mut todos = ESPACIOS.tomar();
        todos.retain(|x| x.strong_count() != 0);
        todos.push(Arc::downgrade(&m));
        m
    }

    /// Un espacio nuevo con una copia de estos, y cuál quedó en lugar de cada
    /// uno. En el de otro usuario lo copiado no se puede quitar ni aflojar, y lo
    /// que se monte en él no sale.
    pub fn copiar(&self, espacio: u64, dueno: Option<Arc<EspacioUsuario>>) -> (Arc<Montajes>, BTreeMap<u32, Arc<Montaje>>) {
        let de_otro = !mismo_usuario(&self.dueno, &dueno);
        let nuevo = Montajes::nuevo(espacio, dueno);
        let lista = self.foto().0;
        let numeros: BTreeMap<u32, u32> = lista.iter().map(|m| (m.id, numero_nuevo())).collect();
        let suyo = |id: u32| numeros.get(&id).copied().unwrap_or(id);
        let mut copias = BTreeMap::new();
        for m in &lista {
            let mut n = (**m).clone();
            (n.id, n.padre, n.conjunto) = (suyo(m.id), suyo(m.padre), Arc::downgrade(&nuevo));
            if de_otro {
                n.atar(m.padre != m.id);
                if n.grupo != 0 {
                    (n.maestro, n.grupo) = (n.grupo, 0);
                }
            }
            copias.insert(m.id, Arc::new(n));
        }
        *nuevo.lista.tomar() = lista.iter().filter_map(|m| copias.get(&m.id).cloned()).collect();
        (nuevo, copias)
    }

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
        let puntos: Vec<Vec<u8>> = lista.iter().map(|m| punto_tras(&lista, m, &internos, &[], lista.len())).collect();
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

    /// Cambia de sitio los montajes `fijos` (número, punto y padre nuevos), con
    /// lo que tienen debajo, y lo anota.
    fn recolocar(&self, lista: &mut [Arc<Montaje>], fijos: &[(u32, Vec<u8>, u32)], viejos: &mut Vec<Arc<Montaje>>) {
        let sitios: Vec<(u32, Vec<u8>)> = fijos.iter().map(|f| (f.0, f.1.clone())).collect();
        let puntos: Vec<Vec<u8>> =
            lista.iter().map(|m| punto_tras(lista, m, &BTreeMap::new(), &sitios, lista.len())).collect();
        let mut movidos = Vec::new();
        for (m, punto) in lista.iter_mut().zip(puntos) {
            let padre = fijos.iter().find(|f| f.0 == m.id).map_or(m.padre, |f| f.2);
            if punto == m.punto && padre == m.padre {
                continue;
            }
            let mut nuevo = (**m).clone();
            let antes = core::mem::replace(&mut nuevo.punto, punto);
            nuevo.padre = padre;
            viejos.push(core::mem::replace(m, Arc::new(nuevo)));
            movidos.push(Movido {
                id: m.id,
                punto: antes,
                punto_nuevo: m.punto.clone(),
                pares: Vec::new(),
                montaje: Arc::downgrade(m),
            });
        }
        self.anotar(DISCO, Vec::new(), movidos);
    }

    /// El montaje `id` como está ahora; `None` si no es de este espacio.
    pub fn buscar(&self, id: u32) -> Option<Arc<Montaje>> {
        self.lista.tomar().iter().find(|m| m.id == id).cloned()
    }

    /// Dónde se monta lo que se pida en `l`: encima de lo que ya haya ahí.
    pub fn encima_de(&self, l: &Lugar) -> Res<Lugar> {
        let (lista, al_dia) = self.foto();
        let id = l.montaje.as_ref().ok_or(Errno::EINVAL)?.id;
        let m = lista.iter().find(|m| m.id == id).ok_or(Errno::EINVAL)?;
        Ok(match montado_en(&lista, m.id, &l.ruta) {
            Some(m) => Lugar { nodo: m.raiz.clone(), montaje: Some(m.clone()), ruta: l.ruta.clone(), al_dia },
            None => l.clone(),
        })
    }

    /// `MS_MOVE`: el montaje `id` pasa a `a`, un lugar de este espacio.
    pub fn mover(self: &Arc<Self>, id: u32, a: &Lugar) -> Res<()> {
        let padre = a.montaje.as_ref().ok_or(Errno::EINVAL)?.id;
        let mut viejos: Vec<Arc<Montaje>> = Vec::new();
        let mut lista = self.lista.tomar();
        let buscar = |id: u32| lista.iter().find(|m| m.id == id).cloned().ok_or(Errno::EINVAL);
        let (m, p) = (buscar(id)?, buscar(padre)?);
        // La raíz del espacio no se mueve, ni lo que otros tienen repartido.
        if m.padre == m.id || m.atado || buscar(m.padre)?.grupo != 0 {
            return Err(Errno::EINVAL);
        }
        let suyos = arbol(&lista, id);
        if suyos.iter().any(|x| x.id == padre) {
            return Err(Errno::ELOOP);
        }
        if p.grupo != 0 {
            if suyos.iter().any(|x| x.sin_enlazar) {
                return Err(Errno::EINVAL);
            }
            for x in suyos.iter().filter(|x| x.grupo == 0) {
                retocar(&mut lista, x.id, &mut viejos, |m| m.grupo = grupo_nuevo());
            }
        }
        self.recolocar(&mut lista, &[(id, a.ruta.clone(), padre)], &mut viejos);
        let suyos = arbol(&lista, id);
        drop(lista);
        self.repartir(&p, &a.ruta, &suyos);
        Ok(())
    }

    /// Lo que se puso en `punto` de `p` se copia a los pares y esclavos de `p`.
    fn repartir(&self, p: &Montaje, punto: &[u8], puestos: &[Arc<Montaje>]) {
        for d in destinos(p, punto, puestos.iter().map(|m| (m.grupo, m.maestro)).collect()) {
            let mut copia = copiar_arbol(puestos, &d.punto);
            for (m, (grupo, maestro)) in copia.iter_mut().zip(d.grupos) {
                (m.grupo, m.maestro) = (grupo, maestro);
            }
            if !mismo_usuario(&self.dueno, &d.conjunto.dueno) {
                for (i, m) in copia.iter_mut().enumerate() {
                    m.atar(i != 0);
                }
            }
            d.conjunto.insertar(d.padre, copia);
        }
    }

    /// Pone un árbol de montajes en el montaje `padre`. Lo que ya hubiera en ese
    /// punto queda encima.
    fn insertar(self: &Arc<Self>, padre: u32, puestos: Vec<Montaje>) -> Vec<Arc<Montaje>> {
        let mut viejos: Vec<Arc<Montaje>> = Vec::new();
        let mut lista = self.lista.tomar();
        let Some(primero) = puestos.first().map(|m| (m.id, m.punto.clone())) else { return Vec::new() };
        let tapan: Vec<u32> =
            lista.iter().filter(|m| m.padre == padre && m.id != padre && m.punto == primero.1).map(|m| m.id).collect();
        for id in tapan {
            retocar(&mut lista, id, &mut viejos, |m| m.padre = primero.0);
        }
        let puestos: Vec<Arc<Montaje>> = puestos
            .into_iter()
            .enumerate()
            .map(|(i, m)| {
                let padre = if i == 0 { padre } else { m.padre };
                Arc::new(Montaje { padre, conjunto: Arc::downgrade(self), ..m })
            })
            .collect();
        lista.extend(puestos.iter().cloned());
        puestos
    }

    /// Monta un árbol (el de arriba primero) en `en`, y donde eso se reparta.
    fn colocar(self: &Arc<Self>, en: &Lugar, mut puestos: Vec<Montaje>) -> Res<()> {
        let padre = en.montaje.as_ref().ok_or(Errno::EINVAL)?.id;
        let p = self.buscar(padre).ok_or(Errno::EINVAL)?;
        if p.grupo != 0 {
            for m in puestos.iter_mut().filter(|m| m.grupo == 0) {
                m.grupo = grupo_nuevo();
            }
        }
        let puestos = self.insertar(padre, puestos);
        self.repartir(&p, &en.ruta, &puestos);
        Ok(())
    }

    /// Monta algo nuevo en `en`, que ya es lo de encima (`encima_de`).
    pub fn montar_en(self: &Arc<Self>, en: &Lugar, m: Montaje) -> Res<()> {
        self.colocar(en, alloc::vec![Montaje { punto: en.ruta.clone(), ..m }])
    }

    /// `MS_BIND`: monta en `en` lo que `de` muestra desde `origen`, con lo que
    /// tenga montado debajo si es `recursivo`.
    pub fn enlazar(self: &Arc<Self>, en: &Lugar, origen: &Lugar, recursivo: bool) -> Res<()> {
        let lista = self.foto().0;
        let id = origen.montaje.as_ref().ok_or(Errno::EINVAL)?.id;
        let de = lista.iter().find(|m| m.id == id).ok_or(Errno::EINVAL)?;
        if de.sin_enlazar {
            return Err(Errno::EINVAL);
        }
        let dentro = de.por_dentro(&origen.ruta).ok_or(Errno::EINVAL)?;
        let visible = |m: &Montaje| m.id != id && debajo_de(&m.punto, &origen.ruta).is_some();
        let mut puestos = alloc::vec![Arc::new(Montaje {
            punto: origen.ruta.clone(),
            raiz: origen.nodo.clone(),
            dentro,
            atado: false,
            ..(**de).clone()
        })];
        // Lo que no se puede enlazar se queda fuera, con lo suyo.
        let mut fuera = BTreeSet::new();
        for m in arbol(&lista, id).into_iter().skip(1).filter(|m| visible(m)) {
            if !recursivo {
                // Dejaría a la vista lo que tapa.
                if m.atado && m.padre == id {
                    return Err(Errno::EINVAL);
                }
                continue;
            }
            if m.sin_enlazar || fuera.contains(&m.padre) {
                fuera.insert(m.id);
            } else {
                puestos.push(m);
            }
        }
        self.colocar(en, copiar_arbol(&puestos, &en.ruta))
    }

    /// `MS_REMOUNT` del montaje `id`.
    pub fn remontar(&self, id: u32, opciones: String, solo_lectura: bool) -> Res<()> {
        self.cambiar_opciones(id, false, |m| (m.opciones, m.solo_lectura) = (opciones.clone(), solo_lectura))
    }

    /// `mount_setattr`: les quita y les pone atributos (`atributo::*`) al montaje
    /// `id` y, si es `recursivo`, a todos los de debajo.
    pub fn cambiar_atributos(&self, id: u32, recursivo: bool, quitar: u64, poner: u64) -> Res<()> {
        self.cambiar_opciones(id, recursivo, |m| m.con_atributos(quitar, poner))
    }

    /// Cambia las opciones de todos o, si alguno no puede perder una de las suyas,
    /// de ninguno. Lo que ya estaba abierto ve también las nuevas.
    fn cambiar_opciones(&self, id: u32, recursivo: bool, cambiar: impl Fn(&mut Montaje)) -> Res<()> {
        let mut viejos: Vec<Arc<Montaje>> = Vec::new();
        let mut lista = self.lista.tomar();
        let mut suyos = arbol(&lista, id);
        if suyos.is_empty() {
            return Err(Errno::EINVAL);
        }
        if !recursivo {
            suyos.truncate(1);
        }
        let mut nuevos = Vec::new();
        for m in &suyos {
            let mut nuevo = (**m).clone();
            cambiar(&mut nuevo);
            if m.fijas & !nuevo.banderas() != 0 {
                return Err(Errno::EPERM);
            }
            nuevos.push(nuevo);
        }
        for nuevo in nuevos {
            retocar(&mut lista, nuevo.id, &mut viejos, |m| *m = nuevo);
        }
        let movidos = lista.iter().filter(|m| suyos.iter().any(|x| x.id == m.id)).map(|m| Movido {
            id: m.id,
            punto: m.punto.clone(),
            punto_nuevo: m.punto.clone(),
            pares: Vec::new(),
            montaje: Arc::downgrade(m),
        });
        self.anotar(DISCO, Vec::new(), movidos.collect());
        // Primero la lista: soltar lo viejo puede hablarle al servicio.
        drop(lista);
        Ok(())
    }

    /// `MS_SHARED` y compañía en el montaje `id`, y en los de debajo si es
    /// `recursivo`.
    pub fn fijar_reparto(&self, id: u32, r: Reparto, recursivo: bool) -> Res<()> {
        let mut suyos = arbol(&self.foto().0, id);
        if suyos.is_empty() {
            return Err(Errno::EINVAL);
        }
        if !recursivo {
            suyos.truncate(1);
        }
        for m in suyos {
            let acompanado = m.grupo != 0
                && todos().iter().any(|c| c.lista.tomar().iter().any(|x| x.id != m.id && x.grupo == m.grupo));
            let mut viejos = Vec::new();
            let mut lista = self.lista.tomar();
            retocar(&mut lista, m.id, &mut viejos, |n| {
                n.sin_enlazar = r == Reparto::SinEnlazar;
                match r {
                    Reparto::Compartido if n.grupo == 0 => n.grupo = grupo_nuevo(),
                    Reparto::Compartido => {}
                    Reparto::Esclavo => {
                        if acompanado {
                            n.maestro = n.grupo;
                        }
                        n.grupo = 0;
                    }
                    Reparto::Privado | Reparto::SinEnlazar => (n.grupo, n.maestro) = (0, 0),
                }
            });
            drop(lista);
            drop(viejos);
            if r != Reparto::Compartido {
                sin_grupo(m.grupo, m.maestro);
            }
        }
        Ok(())
    }

    /// Estrena un montaje de la distribución en `punto`, una ruta física de ella.
    pub fn montar(
        self: &Arc<Self>,
        punto: &[u8],
        raiz: Arc<dyn Nodo>,
        fuente: &str,
        tipo: &str,
        opciones: &str,
        solo_lectura: bool,
    ) -> Arc<Montaje> {
        self.agregar(Montaje { punto: punto.to_vec(), ..Montaje::nuevo(raiz, fuente, tipo, opciones, solo_lectura) })
    }

    /// Lo pone sobre lo que se ve en su punto; el primero es la raíz.
    pub fn agregar(self: &Arc<Self>, mut m: Montaje) -> Arc<Montaje> {
        let mut lista = self.lista.tomar();
        m.padre = montaje_de(&lista, &m.punto).map_or(m.id, |p| p.id);
        m.conjunto = Arc::downgrade(self);
        let m = Arc::new(m);
        lista.push(m.clone());
        m
    }

    /// Lo que se quitaría con el montaje `id`: él y lo que tiene debajo.
    pub fn por_quitar(&self, id: u32) -> Res<Vec<Arc<Montaje>>> {
        let suyos = arbol(&self.foto().0, id);
        let m = suyos.first().ok_or(Errno::EINVAL)?;
        if m.atado {
            return Err(Errno::EINVAL);
        }
        // La raíz del espacio no se quita.
        if m.padre == m.id { Err(Errno::EBUSY) } else { Ok(suyos) }
    }

    /// Quita esos montajes, que dio `por_quitar`, y sus copias en los pares y
    /// esclavos de donde estaban.
    pub fn quitar(self: &Arc<Self>, suyos: &[Arc<Montaje>]) {
        let lista = self.foto().0;
        let mut fuera: Vec<Arc<Montaje>> = suyos.to_vec();
        // Los de más adentro primero: sus copias dejan solas a las de afuera.
        for m in suyos.iter().rev() {
            let Some(p) = lista.iter().find(|p| p.id == m.padre) else { continue };
            for d in destinos(p, &m.punto, Vec::new()) {
                let suya = {
                    let lista = d.conjunto.lista.tomar();
                    let hay = lista.iter().find(|x| x.padre == d.padre && x.id != d.padre && x.punto == d.punto).cloned();
                    hay.filter(|x| !lista.iter().any(|y| y.padre == x.id))
                };
                if let Some(x) = suya {
                    d.conjunto.lista.tomar().retain(|y| y.id != x.id);
                    fuera.push(x);
                }
            }
        }
        let quitados: Vec<Arc<Montaje>> = {
            let mut lista = self.lista.tomar();
            let (quedan, van) = core::mem::take(&mut *lista).into_iter().partition(|m| !suyos.iter().any(|x| x.id == m.id));
            *lista = quedan;
            van
        };
        for m in &fuera {
            sin_grupo(m.grupo, m.maestro);
        }
        // La raíz de un enlazado puede tener la última referencia a un
        // directorio abierto, y cerrarlo le habla al servicio: sin la lista.
        drop(quitados);
    }

    /// `pivot_root`: el montaje `nuevo` queda donde estaba `vieja` (la raíz de
    /// quien llama), y esta pasa a `en`, que está dentro de `nuevo`. Devuelve
    /// cómo quedó `nuevo` y el punto de la vieja.
    pub fn pivotar(&self, vieja: u32, nuevo: u32, en: &Lugar) -> Res<(Arc<Montaje>, Vec<u8>)> {
        let mut viejos: Vec<Arc<Montaje>> = Vec::new();
        let mut lista = self.lista.tomar();
        let buscar = |id: u32| lista.iter().find(|m| m.id == id).cloned().ok_or(Errno::EINVAL);
        let (r, n) = (buscar(vieja)?, buscar(nuevo)?);
        let x = buscar(en.montaje.as_ref().ok_or(Errno::EINVAL)?.id)?;
        let padre_de_r = buscar(r.padre)?;
        if n.id == r.id || x.id == r.id {
            return Err(Errno::EBUSY);
        }
        let compartido = |m: &Montaje, p: &Montaje| m.id != p.id && p.grupo != 0;
        if compartido(&r, &padre_de_r) || compartido(&n, &*buscar(n.padre)?) || x.grupo != 0 || n.atado || n.padre == n.id {
            return Err(Errno::EINVAL);
        }
        // `nuevo` cuelga de la raíz, y donde irá la vieja, de `nuevo`.
        if !arbol(&lista, r.id).iter().any(|m| m.id == n.id) || !arbol(&lista, n.id).iter().any(|m| m.id == x.id) {
            return Err(Errno::EINVAL);
        }
        let resto = debajo_de(&en.ruta, &x.punto).ok_or(Errno::EINVAL)?;
        let de_x = punto_tras(&lista, &x, &BTreeMap::new(), &[(n.id, r.punto.clone())], lista.len());
        let sitio = reales::unir(&de_x, resto);
        let padre_de_n = if r.padre == r.id { n.id } else { r.padre };
        self.recolocar(&mut lista, &[(n.id, r.punto.clone(), padre_de_n), (r.id, sitio.clone(), x.id)], &mut viejos);
        if r.atado {
            retocar(&mut lista, r.id, &mut viejos, |m| m.atado = false);
            retocar(&mut lista, n.id, &mut viejos, |m| m.atado = true);
        }
        let n = lista.iter().find(|m| m.id == n.id).cloned().ok_or(Errno::EINVAL)?;
        drop(lista);
        Ok((n, sitio))
    }

    /// El texto de `/proc/self/mounts`; `raiz` es la del proceso, si no es la del
    /// espacio.
    pub fn texto_mounts(&self, raiz: Option<&Lugar>) -> Vec<u8> {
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
    pub fn texto_mountinfo(&self, raiz: &Lugar) -> Vec<u8> {
        let mut v = Vec::new();
        for (m, punto) in self.visibles(Some(raiz)) {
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
                format!("0:{}", m.sistema)
            };
            v.extend_from_slice(format!("{} {} {} ", m.id, m.padre, dispositivo).as_bytes());
            v.extend_from_slice(&escapar(&reales::unir(b"/", debajo_de(&m.dentro, &m.base).unwrap_or(&m.dentro))));
            v.push(b' ');
            v.extend_from_slice(&escapar(&punto));
            let mut reparto = String::new();
            if m.grupo != 0 {
                reparto.push_str(&format!(" shared:{}", m.grupo));
            }
            if m.maestro != 0 {
                reparto.push_str(&format!(" master:{}", m.maestro));
            }
            if m.sin_enlazar {
                reparto.push_str(" unbindable");
            }
            v.extend_from_slice(format!(" {}{}{} - {} ", acceso, extras, reparto, m.tipo).as_bytes());
            v.extend_from_slice(&escapar(m.fuente.as_bytes()));
            v.extend_from_slice(format!(" {}{}\n", super_opciones, m.con_datos()).as_bytes());
        }
        v
    }

    /// Los montajes que se ven desde `raiz`, con su punto visto desde ella.
    fn visibles(&self, raiz: Option<&Lugar>) -> Vec<(Arc<Montaje>, Vec<u8>)> {
        let lista = self.foto().0;
        let Some(raiz) = raiz else { return lista.into_iter().map(|m| (m.clone(), m.punto.clone())).collect() };
        let Some(suyo) = &raiz.montaje else { return Vec::new() };
        let dentro: BTreeSet<u32> = arbol(&lista, suyo.id).iter().map(|m| m.id).collect();
        lista
            .into_iter()
            .filter(|m| dentro.contains(&m.id) && (m.id != suyo.id || m.punto == raiz.ruta))
            .filter_map(|m| {
                let punto = reales::unir(b"/", debajo_de(&m.punto, &raiz.ruta)?);
                Some((m, punto))
            })
            .collect()
    }
}

/// Los mismos montajes, con números nuevos y el primero en `punto`.
fn copiar_arbol(de: &[Arc<Montaje>], punto: &[u8]) -> Vec<Montaje> {
    let Some(antes) = de.first().map(|m| m.punto.clone()) else { return Vec::new() };
    let numeros: BTreeMap<u32, u32> = de.iter().map(|m| (m.id, numero_nuevo())).collect();
    let suyo = |id: u32| numeros.get(&id).copied().unwrap_or(id);
    de.iter()
        .map(|m| Montaje {
            id: suyo(m.id),
            padre: suyo(m.padre),
            punto: reales::unir(punto, debajo_de(&m.punto, &antes).unwrap_or_default()),
            ..(**m).clone()
        })
        .collect()
}

impl Montaje {
    /// Uno que estrena `raiz`, sin sitio todavía.
    pub fn nuevo(raiz: Arc<dyn Nodo>, fuente: &str, tipo: &str, opciones: &str, solo_lectura: bool) -> Montaje {
        let id = numero_nuevo();
        let (sistema, dentro) = match raiz.como_cualquiera().downcast_ref::<Real>() {
            Some(r) => (DISCO, r.ruta().to_vec()),
            None => (id, b"/".to_vec()),
        };
        Montaje {
            id,
            padre: id,
            punto: b"/".to_vec(),
            raiz,
            sistema,
            base: dentro.clone(),
            dentro,
            conjunto: Weak::new(),
            fuente: fuente.to_string(),
            tipo: tipo.to_string(),
            opciones: opciones.to_string(),
            datos: String::new(),
            solo_lectura,
            estreno: None,
            atado: false,
            fijas: 0,
            grupo: 0,
            maestro: 0,
            sin_enlazar: false,
        }
    }

    /// Tiene puesta la opción `nombre`.
    pub fn con_opcion(&self, nombre: &str) -> bool {
        self.opciones.split(',').any(|o| o == nombre)
    }

    /// Le quita y después le pone los `atributo::*` dados.
    fn con_atributos(&mut self, quitar: u64, poner: u64) {
        let horas = quitar & atributo::HORAS != 0;
        let se_va = |o: &str| {
            matches!(o, "" | "ro" | "rw")
                || horas && matches!(o, "relatime" | "noatime")
                || atributo::NOMBRES.iter().any(|(bit, nombre)| (quitar | poner) & bit != 0 && *nombre == o)
        };
        self.solo_lectura = poner & atributo::LECTURA != 0 || self.solo_lectura && quitar & atributo::LECTURA == 0;
        let mut v: Vec<&str> = alloc::vec![if self.solo_lectura { "ro" } else { "rw" }];
        v.extend(self.opciones.split(',').filter(|o| !se_va(o)));
        v.extend(atributo::NOMBRES.iter().filter(|(bit, _)| poner & bit != 0).map(|x| x.1));
        if horas {
            match poner & atributo::HORAS {
                0 => v.push("relatime"),
                atributo::SIN_HORAS => v.push("noatime"),
                // Las estrictas son no llevar ninguna.
                _ => {}
            }
        }
        self.opciones = v.join(",");
    }

    /// Las `fija::*` que tiene puestas.
    pub fn banderas(&self) -> u32 {
        [("nosuid", fija::SIN_SUID), ("nodev", fija::SIN_APARATOS), ("noexec", fija::SIN_EJECUTAR)]
            .iter()
            .filter(|x| self.con_opcion(x.0))
            .fold(if self.solo_lectura { fija::LECTURA } else { 0 }, |b, x| b | x.1)
    }

    /// Las que da `statfs` (`ST_*`).
    pub fn banderas_de_volumen(&self) -> u64 {
        [("noatime", 1024), ("nodiratime", 2048), ("relatime", 4096), ("nosymfollow", 8192)]
            .iter()
            .filter(|x| self.con_opcion(x.0))
            .fold(u64::from(self.banderas()), |b, x| b | x.1)
    }

    /// Pasa a un espacio de otro usuario.
    fn atar(&mut self, con_su_padre: bool) {
        self.atado = con_su_padre;
        self.fijas |= self.banderas();
    }

    /// Lo mismo se llama igual en todos los espacios: el sistema de archivos y la
    /// ruta por dentro de él.
    pub fn clave(&self, ruta: &[u8]) -> Option<Vec<u8>> {
        let dentro = self.por_dentro(ruta)?;
        Some(if self.sistema == DISCO { dentro } else { [format!("\0{}", self.sistema).as_bytes(), &dentro].concat() })
    }

    fn con_datos(&self) -> String {
        if self.datos.is_empty() { String::new() } else { format!(",{}", self.datos) }
    }

    /// Una ruta de la distribución que se ve por él, por dentro de su sistema.
    pub fn por_dentro(&self, ruta: &[u8]) -> Option<Vec<u8>> {
        debajo_de(ruta, &self.punto).map(|resto| reales::unir(&self.dentro, resto))
    }

    fn opciones_completas(&self) -> String {
        let acceso = if self.solo_lectura { "ro" } else { "rw" };
        let resto: String =
            self.opciones.split(',').filter(|o| !o.is_empty() && *o != "rw" && *o != "ro").map(|o| format!(",{}", o)).collect();
        format!("{}{}{}", acceso, resto, self.con_datos())
    }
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
/// `/dev/pts`, `/dev/shm`, `/run`, `/run/user/<uid>`, `/tmp`,
/// `/sistema/configuracion` y `/nuvarok` (toda la raíz de Nuvarok).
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
    m.montar(b"/proc", virtuales::raiz_proc(0), "proc", "proc", "nosuid,nodev,noexec", false);
    m.montar(b"/sys", virtuales::raiz_sys(), "sysfs", "sysfs", "nosuid,nodev,noexec", false);
    m.montar(b"/dev", virtuales::raiz_dev(), "devtmpfs", "devtmpfs", "nosuid", false);
    m.montar(b"/dev/pts", crate::terminal::pty::raiz(), "devpts", "devpts", "nosuid,noexec", false);
    m.montar(b"/dev/shm", temporal(0o1777, 0, 0), "tmpfs", "tmpfs", "nosuid,nodev", false);
    m.montar(b"/run", temporal(0o755, 0, 0), "tmpfs", "tmpfs", "nosuid,nodev", false);
    m.montar(b"/tmp", temporal(0o1777, 0, 0), "tmpfs", "tmpfs", "nosuid,nodev", false);
    // La configuración de la máquina, adonde apunta `~/.config/nuvarok/sistema`.
    let sistema = temporal(0o755, 0, 0);
    memoria_temporal::crear_directorios(sistema.clone(), &[(b"configuracion", 0o755, 0, 0)])?;
    m.montar(b"/sistema", sistema, "tmpfs", "tmpfs", "nosuid,nodev", false);
    let ajustes = "/sistema/configuracion";
    m.montar(ajustes.as_bytes(), disco(ajustes), "nuvarok", &formato(ajustes), "relatime", false);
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
    // El socket del bus de la máquina lo pone la personalidad como la persona.
    memoria_temporal::crear_directorios(
        m.lista.tomar().iter().find(|x| x.punto == b"/run").map(|x| x.raiz.clone()).ok_or(Errno::EINVAL)?,
        &[(b"dbus", 0o755, persona.uid, persona.gid)],
    )?;
    m.montar(b"/run/udev", virtuales::raiz_udev(), "tmpfs", "tmpfs", "ro,nosuid,nodev", true);
    m.montar(format!("/run/user/{}", persona.uid).as_bytes(), propio, "tmpfs", "tmpfs", "nosuid,nodev", false);
    Ok(())
}
