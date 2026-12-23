//! `inotify`: avisar de lo que cambia en los archivos. Las vigilancias son por
//! la ruta real en los archivos de Nuvarok, así que lo compartido entre
//! distribuciones avisa a todas; al renombrarse lo vigilado (o algo por
//! encima) se mueven con ello.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicUsize, Ordering};

use biblioteca::sinc::Mutex;

use super::base;
use crate::archivo::{Archivo, Estado, modo, o};
use crate::archivos::rutas::{self, Opciones};
use crate::errno::{Errno, Res};
use crate::espera::{Cola, esperar, ev};
use crate::hilo::Hilo;
use crate::mundo::Mundo;
use crate::usuario::{self, Destino};

/// `IN_*`.
pub mod en {
    pub const ACCESO: u32 = 0x1;
    pub const MODIFICADO: u32 = 0x2;
    pub const ATRIBUTOS: u32 = 0x4;
    pub const CERRADO_ESCRITO: u32 = 0x8;
    pub const CERRADO_SIN_ESCRIBIR: u32 = 0x10;
    pub const ABIERTO: u32 = 0x20;
    pub const MOVIDO_DESDE: u32 = 0x40;
    pub const MOVIDO_HACIA: u32 = 0x80;
    pub const CREADO: u32 = 0x100;
    pub const BORRADO: u32 = 0x200;
    pub const PROPIO_BORRADO: u32 = 0x400;
    pub const PROPIO_MOVIDO: u32 = 0x800;
    pub const ES_DIRECTORIO: u32 = 0x4000_0000;
}

const TODOS: u32 = 0xfff;
const DESBORDE: u32 = 0x4000;
const OLVIDADA: u32 = 0x8000;
const SOLO_DIRECTORIO: u32 = 0x0100_0000;
const SIN_SEGUIR: u32 = 0x0200_0000;
const SIN_DESENLAZADOS: u32 = 0x0400_0000;
const SOLO_NUEVA: u32 = 0x1000_0000;
const SUMAR: u32 = 0x2000_0000;
const UNA_VEZ: u32 = 0x8000_0000;
/// `max_queued_events`.
const COLA_MAXIMA: usize = 16384;
/// `max_user_watches`.
const VIGILANCIAS_MAXIMAS: usize = 65536;
const FIONREAD: u32 = 0x541b;

#[derive(Clone, PartialEq, Eq)]
struct Evento {
    vigilancia: i32,
    que: u32,
    galleta: u32,
    nombre: Vec<u8>,
}

impl Evento {
    fn largo_nombre(&self) -> usize {
        if self.nombre.is_empty() { 0 } else { (self.nombre.len() + 1).next_multiple_of(16) }
    }

    fn largo(&self) -> usize {
        16 + self.largo_nombre()
    }
}

struct Vigilancia {
    ruta: Vec<u8>,
    mascara: u32,
}

#[derive(Default)]
struct Interior {
    vigilancias: BTreeMap<i32, Vigilancia>,
    por_ruta: BTreeMap<Vec<u8>, i32>,
    eventos: VecDeque<Evento>,
    siguiente: i32,
}

impl Interior {
    fn encolar(&mut self, e: Evento) {
        // Dos iguales seguidos se cuentan como uno.
        if self.eventos.back() == Some(&e) {
            return;
        }
        if self.eventos.len() >= COLA_MAXIMA {
            if self.eventos.back().is_none_or(|u| u.que != DESBORDE) {
                self.eventos.push_back(Evento { vigilancia: -1, que: DESBORDE, galleta: 0, nombre: Vec::new() });
            }
            return;
        }
        self.eventos.push_back(e);
    }

    /// Quita la vigilancia y lo anuncia con `IN_IGNORED`.
    fn olvidar(&mut self, wd: i32) -> Option<Vec<u8>> {
        let v = self.vigilancias.remove(&wd)?;
        self.por_ruta.remove(&v.ruta);
        self.encolar(Evento { vigilancia: wd, que: OLVIDADA, galleta: 0, nombre: Vec::new() });
        Some(v.ruta)
    }
}

struct Instancia {
    interior: Mutex<Interior>,
    cola: Cola,
}

type Interesados = Vec<(Weak<Instancia>, i32)>;

struct Registro {
    /// Quién vigila cada ruta.
    rutas: BTreeMap<Vec<u8>, Interesados>,
    /// Lo movido desde una ruta, hasta saber a dónde (por `galleta`).
    mudanzas: BTreeMap<u32, Vec<u8>>,
}

static REGISTRO: Mutex<Registro> = Mutex::new(Registro { rutas: BTreeMap::new(), mudanzas: BTreeMap::new() });
/// Vigilancias vivas: sin ninguna, avisar no cuesta nada.
static CUANTAS: AtomicUsize = AtomicUsize::new(0);

fn anotar_ruta(ruta: &[u8], quien: &Arc<Instancia>, wd: i32) {
    REGISTRO.tomar().rutas.entry(ruta.to_vec()).or_default().push((Arc::downgrade(quien), wd));
    CUANTAS.fetch_add(1, Ordering::SeqCst);
}

fn borrar_ruta(ruta: &[u8], quien: *const Instancia, wd: i32) {
    let mut r = REGISTRO.tomar();
    let Some(v) = r.rutas.get_mut(ruta) else { return };
    let antes = v.len();
    v.retain(|(i, w)| !(i.as_ptr() == quien && *w == wd));
    CUANTAS.fetch_sub(antes - v.len(), Ordering::SeqCst);
    if v.is_empty() {
        r.rutas.remove(ruta);
    }
}

fn interesados(ruta: &[u8]) -> Interesados {
    REGISTRO.tomar().rutas.get(ruta).cloned().unwrap_or_default()
}

/// Da el evento a quienes vigilan `ruta` y lo piden.
fn repartir(ruta: &[u8], nombre: &[u8], que: u32, galleta: u32) {
    for (quien, wd) in interesados(ruta) {
        let Some(i) = quien.upgrade() else { continue };
        let olvidada = {
            let mut g = i.interior.tomar();
            let Some(mascara) = g.vigilancias.get(&wd).map(|v| v.mascara) else { continue };
            let pedido = que & mascara & TODOS;
            if pedido == 0 {
                continue;
            }
            let e = Evento { vigilancia: wd, que: pedido | que & en::ES_DIRECTORIO, galleta, nombre: nombre.to_vec() };
            g.encolar(e);
            (mascara & UNA_VEZ != 0).then(|| g.olvidar(wd)).flatten()
        };
        if let Some(r) = olvidada {
            borrar_ruta(&r, Arc::as_ptr(&i), wd);
        }
        i.cola.despertar(ev::LECTURA);
    }
}

/// Lo vigilado en `ruta` dejó de existir.
fn desaparecio(ruta: &[u8], es_directorio: u32) {
    repartir(ruta, b"", en::PROPIO_BORRADO | es_directorio, 0);
    for (quien, wd) in interesados(ruta) {
        let Some(i) = quien.upgrade() else { continue };
        let olvidada = i.interior.tomar().olvidar(wd);
        if olvidada.is_some() {
            borrar_ruta(ruta, Arc::as_ptr(&i), wd);
            i.cola.despertar(ev::LECTURA);
        }
    }
}

/// `desde` pasó a llamarse `hacia`: se mueven sus vigilancias y las de dentro.
fn mudar(desde: &[u8], hacia: &[u8]) {
    let movidas: Vec<(Vec<u8>, Vec<u8>, Interesados)> = {
        let mut r = REGISTRO.tomar();
        let mut viejas: Vec<Vec<u8>> = Vec::new();
        if r.rutas.contains_key(desde) {
            viejas.push(desde.to_vec());
        }
        let mut dentro = desde.to_vec();
        dentro.push(b'/');
        viejas.extend(r.rutas.range(dentro.clone()..).take_while(|(k, _)| k.starts_with(&dentro)).map(|(k, _)| k.clone()));
        viejas
            .into_iter()
            .filter_map(|vieja| {
                let quienes = r.rutas.remove(&vieja)?;
                let mut nueva = hacia.to_vec();
                nueva.extend_from_slice(&vieja[desde.len()..]);
                r.rutas.entry(nueva.clone()).or_default().extend(quienes.iter().cloned());
                Some((vieja, nueva, quienes))
            })
            .collect()
    };
    for (vieja, nueva, quienes) in movidas {
        for (quien, wd) in quienes {
            let Some(i) = quien.upgrade() else { continue };
            let mut g = i.interior.tomar();
            g.por_ruta.remove(&vieja);
            g.por_ruta.insert(nueva.clone(), wd);
            if let Some(v) = g.vigilancias.get_mut(&wd) {
                v.ruta = nueva.clone();
            }
        }
    }
}

/// La ruta de una distribución como está en los archivos de Nuvarok: las
/// personas y `/nuvarok` son los mismos para todas; lo demás cuelga de su raíz
/// (también lo que vive en memoria, que así queda separado).
fn real(mundo: &Mundo, ruta: &[u8]) -> Vec<u8> {
    let dentro = |prefijo: &[u8]| ruta.strip_prefix(prefijo).filter(|r| r.first().is_none_or(|c| *c == b'/'));
    let mut v = if let Some(resto) = dentro(b"/home") {
        [b"/personas".as_slice(), resto].concat()
    } else if let Some(resto) = dentro(b"/nuvarok") {
        resto.to_vec()
    } else {
        [mundo.raiz.as_bytes(), ruta].concat()
    };
    while v.len() > 1 && v.last() == Some(&b'/') {
        v.pop();
    }
    if v.is_empty() {
        v.push(b'/');
    }
    v
}

/// Alguien vigila algo: si no, no hay nada que averiguar para `avisar`.
pub fn vigilan() -> bool {
    CUANTAS.load(Ordering::SeqCst) != 0
}

/// Pasó `que` en `nombre` dentro de la carpeta `carpeta` (ruta absoluta de la
/// distribución `mundo`; `nombre` vacío = la propia carpeta). `galleta` une las
/// dos mitades de un cambio de nombre. Lo llama `archivos` tras cada cambio.
pub fn avisar(mundo: &Mundo, carpeta: &[u8], nombre: &[u8], que: u32, galleta: u32) {
    if CUANTAS.load(Ordering::SeqCst) == 0 {
        return;
    }
    let carpeta = real(mundo, carpeta);
    let carpeta = carpeta.as_slice();
    let dir = que & en::ES_DIRECTORIO;
    if nombre.is_empty() {
        repartir(carpeta, b"", que, galleta);
        if que & en::PROPIO_BORRADO != 0 {
            desaparecio(carpeta, dir);
        }
        return;
    }
    repartir(carpeta, nombre, que & !(en::PROPIO_BORRADO | en::PROPIO_MOVIDO), galleta);
    let mut ruta = carpeta.to_vec();
    if ruta.last() != Some(&b'/') {
        ruta.push(b'/');
    }
    ruta.extend_from_slice(nombre);
    // Lo que le pasa a lo vigilado mismo llega sin nombre.
    let propios = que
        & (en::ACCESO | en::MODIFICADO | en::ATRIBUTOS | en::CERRADO_ESCRITO | en::CERRADO_SIN_ESCRIBIR | en::ABIERTO);
    if propios != 0 {
        repartir(&ruta, b"", propios | dir, 0);
    }
    if que & en::BORRADO != 0 {
        desaparecio(&ruta, dir);
    }
    if que & en::MOVIDO_DESDE != 0 {
        repartir(&ruta, b"", en::PROPIO_MOVIDO | dir, 0);
        let mut r = REGISTRO.tomar();
        // Las que nunca llegaron a destino no se acumulan.
        if r.mudanzas.len() >= 64 {
            r.mudanzas.pop_first();
        }
        r.mudanzas.insert(galleta, ruta);
    } else if que & en::MOVIDO_HACIA != 0 {
        // Lo que estaba en el destino quedó reemplazado.
        let desde = REGISTRO.tomar().mudanzas.remove(&galleta);
        if let Some(desde) = desde {
            desaparecio(&ruta, dir);
            mudar(&desde, &ruta);
        }
    }
}

struct Inotify {
    instancia: Arc<Instancia>,
}

impl Drop for Inotify {
    fn drop(&mut self) {
        let vigilancias = core::mem::take(&mut self.instancia.interior.tomar().vigilancias);
        for (wd, v) in vigilancias {
            borrar_ruta(&v.ruta, Arc::as_ptr(&self.instancia), wd);
        }
    }
}

impl Archivo for Inotify {
    fn leer(&self, h: &Hilo, _p: u64, d: &mut Destino<'_>, espera: bool) -> Res<usize> {
        let cabe = d.restante();
        let i = &*self.instancia;
        let eventos = esperar(h, &[(&i.cola, ev::LECTURA)], None, || {
            let mut g = i.interior.tomar();
            let primero = match g.eventos.front() {
                Some(e) => e.largo(),
                None => return (!espera).then_some(Err(Errno::EAGAIN)),
            };
            if primero > cabe {
                return Some(Err(Errno::EINVAL));
            }
            let mut usado = 0;
            let mut salen = Vec::new();
            while g.eventos.front().is_some_and(|e| usado + e.largo() <= cabe) {
                let Some(e) = g.eventos.pop_front() else { break };
                usado += e.largo();
                salen.push(e);
            }
            Some(Ok(salen))
        })?;
        let mut b = Vec::new();
        for e in eventos {
            let largo = e.largo_nombre();
            b.extend_from_slice(&e.vigilancia.to_le_bytes());
            b.extend_from_slice(&e.que.to_le_bytes());
            b.extend_from_slice(&e.galleta.to_le_bytes());
            b.extend_from_slice(&(largo as u32).to_le_bytes());
            let fin = b.len() + largo;
            b.extend_from_slice(&e.nombre);
            b.resize(fin, 0);
        }
        d.poner(&b)
    }

    fn estado(&self, h: &Hilo) -> Res<Estado> {
        Ok(base::estado_sin_tipo(h))
    }

    fn listo(&self, _h: &Hilo) -> u32 {
        if self.instancia.interior.tomar().eventos.is_empty() { 0 } else { ev::LECTURA }
    }

    fn colas(&self) -> Vec<&Cola> {
        alloc::vec![&self.instancia.cola]
    }

    fn control(&self, _h: &Hilo, orden: u32, argumento: u64) -> Res {
        if orden != FIONREAD {
            return Err(Errno::ENOTTY);
        }
        let n: usize = self.instancia.interior.tomar().eventos.iter().map(Evento::largo).sum();
        usuario::escribir(argumento, &(n.min(i32::MAX as usize) as i32))?;
        Ok(0)
    }

    fn nombre(&self) -> String {
        base::nombre_anonimo("inotify")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

pub fn iniciar(h: &Hilo, banderas: u32) -> Res {
    if banderas & !(o::CERRAR_AL_EJECUTAR | o::SIN_ESPERAR) != 0 {
        return Err(Errno::EINVAL);
    }
    let instancia = Arc::new(Instancia { interior: Mutex::new(Interior::default()), cola: Cola::nueva() });
    base::poner(h, Arc::new(Inotify { instancia }), o::SOLO_LEER, banderas)
}

pub fn vigilar(h: &Hilo, fd: i32, ruta: u64, mascara: u32) -> Res {
    if mascara & TODOS == 0 || mascara & SUMAR != 0 && mascara & SOLO_NUEVA != 0 {
        return Err(Errno::EINVAL);
    }
    let a = base::abierto(h, fd)?;
    let i = &base::como::<Inotify>(&a)?.instancia;
    let texto = usuario::leer_ruta(ruta)?;
    let opciones = Opciones { sin_seguir_ultimo: mascara & SIN_SEGUIR != 0, ..Opciones::default() };
    let lugar = rutas::resolver(h, rutas::ACTUAL, &texto, opciones)?;
    let estado = lugar.nodo.estado(h)?;
    if mascara & SOLO_DIRECTORIO != 0 && !estado.es(modo::DIRECTORIO) {
        return Err(Errno::ENOTDIR);
    }
    let c = h.credenciales();
    let bits = if c.fsuid == estado.dueno {
        estado.modo >> 6
    } else if c.es_del_grupo(estado.grupo) {
        estado.modo >> 3
    } else {
        estado.modo
    };
    // CAP_DAC_READ_SEARCH
    if bits & 4 == 0 && !c.puede(2) {
        return Err(Errno::EACCES);
    }
    let mascara = mascara & (TODOS | UNA_VEZ | SIN_DESENLAZADOS | SUMAR | SOLO_NUEVA);
    let ruta = real(&h.proceso.mundo, &lugar.ruta);
    let (wd, nueva) = {
        let mut g = i.interior.tomar();
        match g.por_ruta.get(&ruta).copied() {
            Some(wd) => {
                if mascara & SOLO_NUEVA != 0 {
                    return Err(Errno::EEXIST);
                }
                if let Some(v) = g.vigilancias.get_mut(&wd) {
                    v.mascara = if mascara & SUMAR != 0 { v.mascara | mascara } else { mascara };
                }
                (wd, false)
            }
            None => {
                if g.vigilancias.len() >= VIGILANCIAS_MAXIMAS {
                    return Err(Errno::ENOSPC);
                }
                g.siguiente = g.siguiente.checked_add(1).ok_or(Errno::ENOSPC)?;
                let wd = g.siguiente;
                g.vigilancias.insert(wd, Vigilancia { ruta: ruta.clone(), mascara });
                g.por_ruta.insert(ruta.clone(), wd);
                (wd, true)
            }
        }
    };
    if nueva {
        anotar_ruta(&ruta, i, wd);
    }
    Ok(i64::from(wd))
}

pub fn quitar(h: &Hilo, fd: i32, wd: i32) -> Res {
    let a = base::abierto(h, fd)?;
    let i = &base::como::<Inotify>(&a)?.instancia;
    let ruta = i.interior.tomar().olvidar(wd).ok_or(Errno::EINVAL)?;
    borrar_ruta(&ruta, Arc::as_ptr(i), wd);
    i.cola.despertar(ev::LECTURA);
    Ok(0)
}
