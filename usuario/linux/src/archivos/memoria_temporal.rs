//! `tmpfs`: archivos en memoria, y los de `memfd_create`.
//!
//! El contenido de cada archivo es un objeto de memoria redimensionable de su
//! tamaño (redondeado a página), así que `mmap` compartido ve lo mismo que
//! `read` y `write`.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use biblioteca::{Error, Memoria};
use biblioteca::interfaz::OperacionMemoria;
use biblioteca::sinc::Mutex;
use comun::archivos::TipoNodo;

use crate::archivo::{
    Archivo, CambioEstado, Entrada, Estado, EstadoVolumen, Mapeable, Marca, Nodo, modo, numero_aparato, o,
};
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::usuario::{Destino, Origen};

const PAGINA: u64 = 4096;

/// Bytes que pueden ocupar como mucho los archivos de cada `tmpfs`; los huecos no cuentan.
const CAPACIDAD: u64 = 8 << 30;

/// `F_SEAL_*`.
pub mod sello {
    pub const SELLAR: u32 = 0x01;
    pub const ENCOGER: u32 = 0x02;
    pub const CRECER: u32 = 0x04;
    pub const ESCRIBIR: u32 = 0x08;
    pub const ESCRIBIR_DESPUES: u32 = 0x10;
    pub const EJECUTAR: u32 = 0x20;
    pub const TODOS: u32 = 0x3f;
}

/// `F_ADD_SEALS` y `F_GET_SEALS`, que llegan por `Archivo::control`.
const PONER_SELLOS: u32 = 1033;
const VER_SELLOS: u32 = 1034;

/// Capacidades de Linux que saltan permisos.
const CAP_CHOWN: u32 = 0;
const CAP_DAC: u32 = 1;
const CAP_LEER_BUSCAR: u32 = 2;
const CAP_DUENO: u32 = 3;

/// Un `tmpfs`: lo que comparten sus nodos.
struct Instancia {
    /// Menor de su `st_dev`.
    numero: u32,
    siguiente: AtomicU64,
    usados: AtomicU64,
    /// Se toma para cambiar qué nombre tiene qué.
    arbol: Mutex<()>,
}

static SIGUIENTE_NUMERO: AtomicU32 = AtomicU32::new(200);

impl Instancia {
    fn nueva() -> Arc<Instancia> {
        Arc::new(Instancia {
            numero: SIGUIENTE_NUMERO.fetch_add(1, Ordering::Relaxed),
            siguiente: AtomicU64::new(1),
            usados: AtomicU64::new(0),
            arbol: Mutex::new(()),
        })
    }
}

/// Donde viven los de `memfd_create`.
static SUELTOS: Mutex<Option<Arc<Instancia>>> = Mutex::new(None);

fn paginas(bytes: u64) -> u64 {
    bytes.div_ceil(PAGINA).saturating_mul(PAGINA)
}

fn ahora() -> Marca {
    let t = super::reales::ahora();
    Marca { segundos: t.segundos, nanosegundos: i64::from(t.nanosegundos) }
}

struct Meta {
    permisos: u32,
    dueno: u32,
    grupo: u32,
    enlaces: u32,
    acceso: Marca,
    modificacion: Marca,
    cambio: Marca,
    creacion: Marca,
    extendidos: BTreeMap<Vec<u8>, Vec<u8>>,
    /// De un directorio, el que lo contiene.
    padre: Weak<NodoTemporal>,
}

/// Los bytes de un archivo.
struct Contenido {
    fs: Arc<Instancia>,
    /// Del tamaño de `paginas(tamano)`, o de una página si hace falta mapear
    /// uno vacío.
    memoria: Option<Arc<Memoria>>,
    capacidad: u64,
    /// Lo que ocupa, como está anotado en `fs.usados`.
    ocupado: u64,
    tamano: u64,
    sellos: u32,
}

impl Contenido {
    /// Deja el objeto de memoria con sitio para `tamano` bytes, justo.
    fn ajustar(&mut self, tamano: u64) -> Res<()> {
        let pedida = paginas(tamano);
        if pedida == self.capacidad {
            return Ok(());
        }
        // Un tamaño que el núcleo no da no es falta de sitio.
        let negado = |e: Error| if matches!(e, Error::FueraDeRango) { Errno::EFBIG } else { Errno::ENOSPC };
        match &self.memoria {
            // Un objeto no se queda en cero bytes si alguien lo mapeó.
            Some(m) => m.redimensionar(pedida.max(PAGINA)).map_err(negado)?,
            None => {
                let m = Memoria::crear_redimensionable(pedida.max(PAGINA)).map_err(negado)?;
                self.memoria = Some(Arc::new(m));
            }
        }
        self.capacidad = pedida;
        self.contar();
        Ok(())
    }

    /// Lo que ocupa ahora, que también cambia al escribir en un mapeo, y lo anota.
    fn contar(&mut self) -> u64 {
        let ahora = match &self.memoria {
            Some(m) => m.ocupada(0, self.capacidad.max(PAGINA)).unwrap_or(self.ocupado),
            None => 0,
        };
        if ahora >= self.ocupado {
            self.fs.usados.fetch_add(ahora - self.ocupado, Ordering::Relaxed);
        } else {
            self.fs.usados.fetch_sub(self.ocupado - ahora, Ordering::Relaxed);
        }
        self.ocupado = ahora;
        ahora
    }

    /// Si lo que falta por ocupar de `[desde, hasta)` cabe en el volumen.
    fn exigir_sitio(&self, desde: u64, hasta: u64) -> Res<()> {
        let inicio = desde / PAGINA * PAGINA;
        let largo = paginas(hasta).saturating_sub(inicio);
        let usados = self.fs.usados.load(Ordering::Relaxed);
        if usados.saturating_add(largo) <= CAPACIDAD {
            return Ok(());
        }
        let ya = match &self.memoria {
            // Más allá del objeto no hay nada ocupado.
            Some(m) if inicio < self.capacidad => m.ocupada(inicio, largo.min(self.capacidad - inicio))?,
            _ => 0,
        };
        if usados.saturating_add(largo.saturating_sub(ya)) > CAPACIDAD { Err(Errno::ENOSPC) } else { Ok(()) }
    }

    /// Deja en ceros `[desde, hasta)` y suelta sus páginas enteras.
    fn vaciar(&mut self, desde: u64, hasta: u64) -> Res<()> {
        let hasta = hasta.min(self.tamano);
        if let Some(m) = &self.memoria
            && desde < hasta
        {
            m.operar(OperacionMemoria::Cero, desde, hasta - desde)?;
            self.contar();
        }
        Ok(())
    }

    fn truncar(&mut self, tamano: u64) -> Res<()> {
        if tamano < self.tamano {
            if self.sellos & sello::ENCOGER != 0 {
                return Err(Errno::EPERM);
            }
            // Lo que queda de la última página vuelve a ser ceros.
            let fin = paginas(tamano).min(self.tamano);
            if let Some(m) = &self.memoria {
                if fin > tamano {
                    let ceros = [0u8; PAGINA as usize];
                    m.escribir(tamano, &ceros[..(fin - tamano) as usize])?;
                } else if paginas(tamano) == 0 {
                    m.operar(OperacionMemoria::Cero, 0, PAGINA)?;
                }
            }
        } else if tamano > self.tamano && self.sellos & sello::CRECER != 0 {
            return Err(Errno::EPERM);
        }
        self.ajustar(tamano)?;
        self.tamano = tamano;
        self.contar();
        Ok(())
    }

    fn leer(&self, posicion: u64, d: &mut Destino<'_>) -> Res<usize> {
        let hay = self.tamano.saturating_sub(posicion).min(d.restante() as u64) as usize;
        let Some(m) = &self.memoria else { return Ok(0) };
        let mut b = vec![0u8; hay.min(64 * 1024)];
        let mut hecho = 0usize;
        while hecho < hay {
            let n = (hay - hecho).min(b.len());
            m.leer(posicion + hecho as u64, &mut b[..n])?;
            let puestos = d.poner(&b[..n])?;
            hecho += puestos;
            if puestos < n {
                break;
            }
        }
        Ok(hecho)
    }

    /// `SEEK_DATA` y `SEEK_HOLE`. Es hueco la página entera en ceros: la que no
    /// existe se lee así sin ocuparla, y lo escrito por un mapeo ya está en el
    /// objeto. El final del archivo es hueco.
    fn buscar_datos(&self, posicion: u64, hueco: bool) -> Res<u64> {
        if posicion >= self.tamano {
            return Err(Errno::ENXIO);
        }
        if let Some(m) = &self.memoria {
            let mut b = vec![0u8; 64 * 1024];
            let mut p = posicion;
            while p < self.tamano {
                let n = (self.tamano - p).min(b.len() as u64 - p % PAGINA) as usize;
                m.leer(p, &mut b[..n])?;
                let mut hecho = 0;
                while hecho < n {
                    let trozo = ((PAGINA - (p + hecho as u64) % PAGINA) as usize).min(n - hecho);
                    if b[hecho..hecho + trozo].iter().all(|x| *x == 0) == hueco {
                        return Ok(p + hecho as u64);
                    }
                    hecho += trozo;
                }
                p += n as u64;
            }
        }
        if hueco { Ok(self.tamano) } else { Err(Errno::ENXIO) }
    }

    fn escribir(&mut self, posicion: u64, o: &mut Origen<'_>) -> Res<usize> {
        if self.sellos & (sello::ESCRIBIR | sello::ESCRIBIR_DESPUES) != 0 {
            return Err(Errno::EPERM);
        }
        let largo = o.restante() as u64;
        if largo == 0 {
            return Ok(0);
        }
        let fin = posicion.checked_add(largo).filter(|f| *f <= i64::MAX as u64).ok_or(Errno::EFBIG)?;
        if fin > self.tamano {
            if self.sellos & sello::CRECER != 0 {
                return Err(Errno::EPERM);
            }
            self.ajustar(fin)?;
        }
        let Some(m) = self.memoria.clone() else { return Err(Errno::ENOSPC) };
        let mut b = vec![0u8; (largo as usize).min(64 * 1024)];
        let mut hecho = 0u64;
        let resultado = loop {
            let n = match o.sacar(&mut b) {
                Ok(0) => break Ok(()),
                Ok(n) => n,
                Err(e) => break Err(e),
            };
            let aqui = posicion + hecho;
            if let Err(e) = self.exigir_sitio(aqui, aqui + n as u64) {
                break Err(e);
            }
            if m.escribir(aqui, &b[..n]).is_err() {
                break Err(Errno::ENOSPC);
            }
            hecho += n as u64;
            self.contar();
        };
        if posicion + hecho > self.tamano && hecho > 0 {
            self.tamano = posicion + hecho;
        }
        // Si no se llegó al final, se devuelve el sitio que sobra.
        if fin > self.tamano {
            let tamano = self.tamano;
            self.ajustar(tamano)?;
        }
        match resultado {
            Err(e) if hecho == 0 => Err(e),
            _ => Ok(hecho as usize),
        }
    }
}

impl Drop for Contenido {
    fn drop(&mut self) {
        self.fs.usados.fetch_sub(self.ocupado, Ordering::Relaxed);
    }
}

enum Cuerpo {
    Archivo(Mutex<Contenido>),
    Directorio(Mutex<BTreeMap<Vec<u8>, Arc<NodoTemporal>>>),
    Enlace(Vec<u8>),
    /// Tubería, enchufe o aparato.
    Especial { tipo: u32, aparato: u64 },
}

pub struct NodoTemporal {
    /// Él mismo, para anotarlo en otro directorio.
    propio: Weak<NodoTemporal>,
    fs: Arc<Instancia>,
    numero: u64,
    meta: Mutex<Meta>,
    cuerpo: Cuerpo,
}

/// Quién crea: los permisos con que nace.
#[derive(Clone, Copy)]
struct Nuevo {
    permisos: u32,
    dueno: u32,
    grupo: u32,
}

fn crear_nodo(fs: &Arc<Instancia>, n: Nuevo, cuerpo: Cuerpo, padre: Weak<NodoTemporal>) -> Arc<NodoTemporal> {
    let t = ahora();
    let enlaces = if matches!(cuerpo, Cuerpo::Directorio(_)) { 2 } else { 1 };
    Arc::new_cyclic(|propio| NodoTemporal {
        propio: propio.clone(),
        fs: fs.clone(),
        numero: fs.siguiente.fetch_add(1, Ordering::Relaxed),
        meta: Mutex::new(Meta {
            permisos: n.permisos,
            dueno: n.dueno,
            grupo: n.grupo,
            enlaces,
            acceso: t,
            modificacion: t,
            cambio: t,
            creacion: t,
            extendidos: BTreeMap::new(),
            padre,
        }),
        cuerpo,
    })
}

fn directorio_vacio() -> Cuerpo {
    Cuerpo::Directorio(Mutex::new(BTreeMap::new()))
}

fn contenido(fs: &Arc<Instancia>, sellos: u32) -> Cuerpo {
    Cuerpo::Archivo(Mutex::new(Contenido { fs: fs.clone(), memoria: None, capacidad: 0, ocupado: 0, tamano: 0, sellos }))
}

fn mismo(n: &Arc<dyn Nodo>) -> Option<&NodoTemporal> {
    n.como_cualquiera().downcast_ref::<NodoTemporal>()
}

/// El menor del `st_dev` de la raíz de un `tmpfs`.
pub fn numero_de(n: &Arc<dyn Nodo>) -> Option<u32> {
    mismo(n).map(|n| n.fs.numero)
}

/// Un `tmpfs` vacío: su raíz.
pub fn nueva(permisos: u32, dueno: u32, grupo: u32) -> Arc<dyn Nodo> {
    let fs = Instancia::nueva();
    crear_nodo(&fs, Nuevo { permisos, dueno, grupo }, directorio_vacio(), Weak::new())
}

/// Los directorios `cadena` (nombre, permisos, dueño, grupo), uno dentro de
/// otro, bajo la raíz de un `tmpfs`.
pub fn crear_directorios(raiz: Arc<dyn Nodo>, cadena: &[(&[u8], u32, u32, u32)]) -> Res<()> {
    let raiz = mismo(&raiz).ok_or(Errno::EINVAL)?;
    let Some(((nombre, permisos, dueno, grupo), resto)) = cadena.split_first() else { return Ok(()) };
    let Cuerpo::Directorio(entradas) = &raiz.cuerpo else { return Err(Errno::ENOTDIR) };
    let ya = entradas.tomar().get(*nombre).cloned();
    let hijo = match ya {
        Some(h) => h,
        None => {
            let n = Nuevo { permisos: *permisos, dueno: *dueno, grupo: *grupo };
            let hijo = crear_nodo(&raiz.fs, n, directorio_vacio(), raiz.yo());
            raiz.anotar(nombre, hijo.clone())?;
            hijo
        }
    };
    crear_directorios(hijo, resto)
}

/// El archivo sin nombre de `O_TMPFILE` en el directorio `dir`.
pub fn sin_nombre(h: &Hilo, dir: &Arc<dyn Nodo>, permisos: u32) -> Res<Arc<dyn Nodo>> {
    let dir = mismo(dir).ok_or(Errno::EOPNOTSUPP)?;
    if !matches!(dir.cuerpo, Cuerpo::Directorio(_)) {
        return Err(Errno::ENOTDIR);
    }
    dir.exigir(h, 3)?;
    let n = dir.para_nuevo(h, permisos);
    let nodo = crear_nodo(&dir.fs, n, contenido(&dir.fs, sello::SELLAR), Weak::new());
    nodo.meta.tomar().enlaces = 0;
    Ok(nodo)
}

/// El de `memfd_create` (y `shmget`), abierto para leer y escribir.
pub fn anonimo(nombre: &str, sellable: bool) -> Res<Arc<dyn Archivo>> {
    let fs = SUELTOS.tomar().get_or_insert_with(Instancia::nueva).clone();
    let persona = &crate::contexto::contexto().persona;
    let n = Nuevo { permisos: 0o777, dueno: persona.uid, grupo: persona.gid };
    let nodo = crear_nodo(&fs, n, contenido(&fs, if sellable { 0 } else { sello::SELLAR }), Weak::new());
    nodo.meta.tomar().enlaces = 0;
    Ok(Arc::new(TemporalAbierto {
        nodo,
        nombre: format!("/memfd:{} (deleted)", nombre),
        lista: Mutex::new(None),
    }))
}

impl NodoTemporal {
    fn es_directorio(&self) -> bool {
        matches!(self.cuerpo, Cuerpo::Directorio(_))
    }

    fn tipo(&self) -> u32 {
        match &self.cuerpo {
            Cuerpo::Archivo(_) => modo::REGULAR,
            Cuerpo::Directorio(_) => modo::DIRECTORIO,
            Cuerpo::Enlace(_) => modo::ENLACE,
            Cuerpo::Especial { tipo, .. } => *tipo,
        }
    }

    /// Si aquí se puede crear `nombre`: que ya esté gana a la falta de permiso.
    fn exigir_lugar(&self, h: &Hilo, nombre: &[u8]) -> Res<()> {
        let entradas = self.entradas_de()?;
        self.exigir(h, 1)?;
        if entradas.tomar().contains_key(nombre) {
            return Err(Errno::EEXIST);
        }
        self.exigir(h, 2)
    }

    fn mi_estado(&self) -> Estado {
        let (tamano, bloques) = match &self.cuerpo {
            Cuerpo::Archivo(c) => {
                let mut c = c.tomar();
                let ocupado = c.contar();
                (c.tamano, ocupado / 512)
            }
            Cuerpo::Directorio(d) => (40 + 20 * d.tomar().len() as u64, 0),
            Cuerpo::Enlace(t) => (t.len() as u64, 0),
            Cuerpo::Especial { .. } => (0, 0),
        };
        let m = self.meta.tomar();
        Estado {
            aparato: numero_aparato(0, self.fs.numero),
            nodo: self.numero,
            modo: self.tipo() | m.permisos,
            enlaces: m.enlaces,
            dueno: m.dueno,
            grupo: m.grupo,
            aparato_propio: match self.cuerpo {
                Cuerpo::Especial { aparato, .. } => aparato,
                _ => 0,
            },
            tamano,
            tamano_bloque: PAGINA as u32,
            bloques,
            acceso: m.acceso,
            modificacion: m.modificacion,
            cambio: m.cambio,
            creacion: m.creacion,
        }
    }

    /// Si `h` tiene esos permisos (4 leer, 2 escribir, 1 ejecutar o buscar).
    fn puede(&self, h: &Hilo, pide: u32) -> bool {
        let c = h.credenciales();
        let directorio = self.es_directorio();
        let m = self.meta.tomar();
        let bits = if c.fsuid == m.dueno {
            m.permisos >> 6
        } else if c.es_del_grupo(m.grupo) {
            m.permisos >> 3
        } else {
            m.permisos
        };
        if bits & pide == pide {
            return true;
        }
        if c.puede_con(CAP_DAC, m.dueno, m.grupo) && (directorio || pide & 1 == 0 || m.permisos & 0o111 != 0) {
            return true;
        }
        c.puede_con(CAP_LEER_BUSCAR, m.dueno, m.grupo) && pide & 2 == 0 && (directorio || pide == 4)
    }

    fn exigir(&self, h: &Hilo, pide: u32) -> Res<()> {
        if self.puede(h, pide) { Ok(()) } else { Err(Errno::EACCES) }
    }

    fn es_dueno(&self, h: &Hilo) -> bool {
        let c = h.credenciales();
        let (dueno, grupo) = {
            let m = self.meta.tomar();
            (m.dueno, m.grupo)
        };
        c.fsuid == dueno || c.puede_con(CAP_DUENO, dueno, grupo)
    }

    /// Dueño, grupo y permisos de algo creado aquí.
    fn para_nuevo(&self, h: &Hilo, permisos: u32) -> Nuevo {
        let c = h.credenciales();
        let m = self.meta.tomar();
        let grupo = if m.permisos & 0o2000 != 0 { m.grupo } else { c.fsgid };
        Nuevo { permisos: permisos & 0o7777, dueno: c.fsuid, grupo }
    }

    fn entradas_de(&self) -> Res<&Mutex<BTreeMap<Vec<u8>, Arc<NodoTemporal>>>> {
        match &self.cuerpo {
            Cuerpo::Directorio(d) => Ok(d),
            _ => Err(Errno::ENOTDIR),
        }
    }

    /// Con el bit pegajoso, solo el dueño de `que` o del directorio lo quita.
    fn puede_quitar(&self, h: &Hilo, que: &NodoTemporal) -> Res<()> {
        let pegajoso = self.meta.tomar().permisos & 0o1000 != 0;
        if pegajoso && !que.es_dueno(h) && !self.es_dueno(h) {
            return Err(Errno::EPERM);
        }
        Ok(())
    }

    fn cambiado(&self) {
        let t = ahora();
        let mut m = self.meta.tomar();
        m.modificacion = t;
        m.cambio = t;
    }

    /// Anota `hijo` con `nombre`. Con el árbol tomado.
    fn anotar(&self, nombre: &[u8], hijo: Arc<NodoTemporal>) -> Res<()> {
        if nombre.len() > 255 {
            return Err(Errno::ENAMETOOLONG);
        }
        // Un directorio borrado ya no admite nada.
        if self.meta.tomar().enlaces == 0 {
            return Err(Errno::ENOENT);
        }
        let es_dir = hijo.es_directorio();
        let mut entradas = self.entradas_de()?.tomar();
        if entradas.contains_key(nombre) {
            return Err(Errno::EEXIST);
        }
        entradas.insert(nombre.to_vec(), hijo);
        drop(entradas);
        if es_dir {
            self.meta.tomar().enlaces += 1;
        }
        self.cambiado();
        Ok(())
    }

    /// Quita el nombre y devuelve lo que nombraba. Con el árbol tomado.
    fn olvidar(&self, nombre: &[u8]) -> Res<Arc<NodoTemporal>> {
        let hijo = self.entradas_de()?.tomar().remove(nombre).ok_or(Errno::ENOENT)?;
        if hijo.es_directorio() {
            let mut m = self.meta.tomar();
            m.enlaces = m.enlaces.saturating_sub(1);
        }
        self.cambiado();
        Ok(hijo)
    }

    /// El nodo perdió un nombre (sin nombres se va al soltarse).
    fn sin_un_nombre(&self) {
        let dir = self.es_directorio();
        let mut m = self.meta.tomar();
        m.enlaces = if dir { 0 } else { m.enlaces.saturating_sub(1) };
        m.cambio = ahora();
    }

    fn hijo(&self, nombre: &[u8]) -> Res<Arc<NodoTemporal>> {
        self.entradas_de()?.tomar().get(nombre).cloned().ok_or(Errno::ENOENT)
    }

    /// Si `otro` es él o está por encima de él.
    fn dentro_de(&self, otro: u64) -> bool {
        let mut numero = self.numero;
        let mut padre = self.meta.tomar().padre.upgrade();
        loop {
            if numero == otro {
                return true;
            }
            let Some(p) = padre else { return false };
            numero = p.numero;
            padre = p.meta.tomar().padre.upgrade();
        }
    }

    fn cambiar_con(&self, h: &Hilo, c: &CambioEstado, abierto_para_escribir: bool) -> Res<()> {
        let credencial = h.credenciales();
        let dueno = self.es_dueno(h);
        let puede_escribir = self.puede(h, 2);
        if let Some(tamano) = c.tamano {
            let Cuerpo::Archivo(contenido) = &self.cuerpo else {
                return Err(if self.es_directorio() { Errno::EISDIR } else { Errno::EINVAL });
            };
            if !abierto_para_escribir && !puede_escribir {
                return Err(Errno::EACCES);
            }
            contenido.tomar().truncar(tamano)?;
            self.cambiado();
        }
        if c.permisos.is_none() && c.dueno.is_none() && c.grupo.is_none() && c.acceso.is_none() && c.modificacion.is_none() {
            return Ok(());
        }
        let exactos = matches!(c.acceso, Some(Some(_))) || matches!(c.modificacion, Some(Some(_)));
        if (c.permisos.is_some() || exactos) && !dueno {
            return Err(Errno::EPERM);
        }
        if (c.acceso.is_some() || c.modificacion.is_some()) && !dueno && !puede_escribir {
            return Err(Errno::EACCES);
        }
        let regular = matches!(self.cuerpo, Cuerpo::Archivo(_));
        let mut m = self.meta.tomar();
        let cambia_uid = c.dueno.is_some_and(|d| d != m.dueno);
        let cambia_gid = c.grupo.is_some_and(|g| g != m.grupo);
        if (c.dueno.is_some() || c.grupo.is_some()) && !credencial.puede_con(CAP_CHOWN, m.dueno, m.grupo) {
            let mio = credencial.fsuid == m.dueno;
            if cambia_uid || !mio || c.grupo.is_some_and(|g| cambia_gid && !credencial.es_del_grupo(g)) {
                return Err(Errno::EPERM);
            }
        }
        if let Some(d) = c.dueno {
            m.dueno = d;
        }
        if let Some(g) = c.grupo {
            m.grupo = g;
        }
        if regular && (c.dueno.is_some() || c.grupo.is_some()) {
            m.permisos &= !0o4000;
            if m.permisos & 0o010 != 0 {
                m.permisos &= !0o2000;
            }
        }
        if let Some(p) = c.permisos {
            let mut p = p & 0o7777;
            if !credencial.es_del_grupo(m.grupo) && !credencial.puede_con(CAP_DUENO, m.dueno, m.grupo) {
                p &= !0o2000;
            }
            m.permisos = p;
        }
        let t = ahora();
        if let Some(a) = c.acceso {
            m.acceso = a.unwrap_or(t);
        }
        if let Some(v) = c.modificacion {
            m.modificacion = v.unwrap_or(t);
        }
        m.cambio = t;
        Ok(())
    }

    fn info_volumen(&self) -> EstadoVolumen {
        let usados = self.fs.usados.load(Ordering::Relaxed);
        let libres = CAPACIDAD.saturating_sub(usados) / PAGINA;
        EstadoVolumen {
            tipo: 0x0102_1994,
            tamano_bloque: PAGINA,
            bloques: CAPACIDAD / PAGINA,
            libres,
            disponibles: libres,
            nodos: 1 << 20,
            nodos_libres: (1u64 << 20).saturating_sub(self.fs.siguiente.load(Ordering::Relaxed)),
            nombre_maximo: 255,
            banderas: 0,
        }
    }
}

impl Nodo for NodoTemporal {
    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(self.mi_estado())
    }

    fn abrir_creado(self: Arc<Self>, _h: &Hilo, _banderas: u32) -> Res<Arc<dyn Archivo>> {
        Ok(Arc::new(TemporalAbierto { nodo: self, nombre: String::new(), lista: Mutex::new(None) }))
    }

    fn abrir(self: Arc<Self>, h: &Hilo, banderas: u32) -> Res<Arc<dyn Archivo>> {
        match self.cuerpo {
            Cuerpo::Especial { .. } | Cuerpo::Enlace(_) => {
                let estado = self.mi_estado();
                return super::reales::abrir_especial(h, &estado, banderas, self);
            }
            _ => {}
        }
        if banderas & o::RUTA == 0 {
            let modo_pedido = banderas & o::MODO;
            let mut pide = 0;
            if modo_pedido != o::SOLO_ESCRIBIR {
                pide |= 4;
            }
            if modo_pedido != o::SOLO_LEER || banderas & o::TRUNCAR != 0 {
                pide |= 2;
            }
            if self.es_directorio() && pide & 2 != 0 {
                return Err(Errno::EISDIR);
            }
            self.exigir(h, pide)?;
            if banderas & o::TRUNCAR != 0 {
                if let Cuerpo::Archivo(c) = &self.cuerpo {
                    c.tomar().truncar(0)?;
                    self.cambiado();
                }
            }
        }
        Ok(Arc::new(TemporalAbierto { nodo: self, nombre: String::new(), lista: Mutex::new(None) }))
    }

    fn cambiar(&self, h: &Hilo, c: &CambioEstado) -> Res<()> {
        self.cambiar_con(h, c, false)
    }

    fn buscar(&self, h: &Hilo, nombre: &[u8]) -> Res<Arc<dyn Nodo>> {
        if !self.es_directorio() {
            return Err(Errno::ENOTDIR);
        }
        self.exigir(h, 1)?;
        if nombre == b".." {
            if let Some(p) = self.meta.tomar().padre.upgrade() {
                return Ok(p);
            }
        }
        Ok(self.hijo(nombre)? as Arc<dyn Nodo>)
    }

    fn crear(&self, h: &Hilo, nombre: &[u8], modo_pedido: u32, aparato: u64) -> Res<Arc<dyn Nodo>> {
        let _arbol = self.fs.arbol.tomar();
        self.exigir_lugar(h, nombre)?;
        let tipo = modo_pedido & modo::TIPO;
        if matches!(tipo, modo::CARACTERES | modo::BLOQUES) && !h.credenciales().puede(27) {
            // `CAP_MKNOD`.
            return Err(Errno::EPERM);
        }
        let mut n = self.para_nuevo(h, modo_pedido);
        let cuerpo = match tipo {
            0 | modo::REGULAR => contenido(&self.fs, sello::SELLAR),
            modo::DIRECTORIO => {
                if self.meta.tomar().permisos & 0o2000 != 0 {
                    n.permisos |= 0o2000;
                }
                directorio_vacio()
            }
            tipo => Cuerpo::Especial { tipo, aparato },
        };
        // Solo un directorio necesita saber dónde está.
        let padre = match tipo {
            modo::DIRECTORIO => self.yo(),
            _ => Weak::new(),
        };
        let hijo = crear_nodo(&self.fs, n, cuerpo, padre);
        self.anotar(nombre, hijo.clone())?;
        Ok(hijo)
    }

    fn crear_enlace(&self, h: &Hilo, nombre: &[u8], destino: &[u8]) -> Res<()> {
        let _arbol = self.fs.arbol.tomar();
        self.exigir_lugar(h, nombre)?;
        let n = self.para_nuevo(h, 0o777);
        let hijo = crear_nodo(&self.fs, n, Cuerpo::Enlace(destino.to_vec()), Weak::new());
        self.anotar(nombre, hijo)
    }

    fn enlazar(&self, h: &Hilo, nombre: &[u8], existente: &Arc<dyn Nodo>) -> Res<()> {
        let otro = mismo(existente).filter(|n| Arc::ptr_eq(&n.fs, &self.fs)).ok_or(Errno::EXDEV)?;
        let _arbol = self.fs.arbol.tomar();
        self.exigir_lugar(h, nombre)?;
        if otro.es_directorio() {
            return Err(Errno::EPERM);
        }
        let compartido = otro.compartido().ok_or(Errno::ENOENT)?;
        self.anotar(nombre, compartido)?;
        let mut m = otro.meta.tomar();
        m.enlaces += 1;
        m.cambio = ahora();
        Ok(())
    }

    fn quitar(&self, h: &Hilo, nombre: &[u8], directorio: bool) -> Res<()> {
        self.entradas_de()?;
        self.exigir(h, 1)?;
        let _arbol = self.fs.arbol.tomar();
        let hijo = self.hijo(nombre)?;
        self.exigir(h, 2)?;
        self.puede_quitar(h, &hijo)?;
        match (&hijo.cuerpo, directorio) {
            (Cuerpo::Directorio(d), true) => {
                if !d.tomar().is_empty() {
                    return Err(Errno::ENOTEMPTY);
                }
            }
            (_, true) => return Err(Errno::ENOTDIR),
            (Cuerpo::Directorio(_), false) => return Err(Errno::EISDIR),
            _ => {}
        }
        self.olvidar(nombre)?.sin_un_nombre();
        Ok(())
    }

    fn renombrar(&self, h: &Hilo, nombre: &[u8], a: &Arc<dyn Nodo>, nuevo: &[u8], banderas: u32) -> Res<()> {
        const SIN_REEMPLAZAR: u32 = 1;
        const INTERCAMBIAR: u32 = 2;
        let a = mismo(a).filter(|n| Arc::ptr_eq(&n.fs, &self.fs)).ok_or(Errno::EXDEV)?;
        if !matches!(banderas, 0 | SIN_REEMPLAZAR | INTERCAMBIAR) {
            return Err(Errno::EINVAL);
        }
        self.entradas_de()?;
        a.entradas_de()?;
        self.exigir(h, 3)?;
        a.exigir(h, 3)?;
        let _arbol = self.fs.arbol.tomar();
        let origen = self.hijo(nombre)?;
        let destino = a.hijo(nuevo).ok();
        if banderas == SIN_REEMPLAZAR && destino.is_some() {
            return Err(Errno::EEXIST);
        }
        if banderas == INTERCAMBIAR && destino.is_none() {
            return Err(Errno::ENOENT);
        }
        if destino.as_ref().is_some_and(|d| Arc::ptr_eq(d, &origen)) {
            return Ok(());
        }
        self.puede_quitar(h, &origen)?;
        if origen.es_directorio() && a.dentro_de(origen.numero) {
            return Err(Errno::EINVAL);
        }
        if let Some(d) = &destino {
            a.puede_quitar(h, d)?;
            if banderas == INTERCAMBIAR {
                if d.es_directorio() && self.dentro_de(d.numero) {
                    return Err(Errno::EINVAL);
                }
            } else {
                match (origen.es_directorio(), d.entradas_de()) {
                    (true, Ok(e)) if !e.tomar().is_empty() => return Err(Errno::ENOTEMPTY),
                    (true, Err(_)) => return Err(Errno::ENOTDIR),
                    (false, Ok(_)) => return Err(Errno::EISDIR),
                    _ => {}
                }
            }
        }
        if a.meta.tomar().enlaces == 0 {
            return Err(Errno::ENOENT);
        }
        let origen = self.olvidar(nombre)?;
        let destino = match destino {
            Some(_) => Some(a.olvidar(nuevo)?),
            None => None,
        };
        if origen.es_directorio() {
            origen.meta.tomar().padre = a.yo();
        }
        origen.meta.tomar().cambio = ahora();
        a.anotar(nuevo, origen)?;
        if let Some(d) = destino {
            if banderas == INTERCAMBIAR {
                if d.es_directorio() {
                    d.meta.tomar().padre = self.yo();
                }
                self.anotar(nombre, d)?;
            } else {
                d.sin_un_nombre();
            }
        }
        Ok(())
    }

    fn leer_enlace(&self, _h: &Hilo) -> Res<Vec<u8>> {
        match &self.cuerpo {
            Cuerpo::Enlace(t) => Ok(t.clone()),
            _ => Err(Errno::EINVAL),
        }
    }

    fn volumen(&self, _h: &Hilo) -> Res<EstadoVolumen> {
        Ok(self.info_volumen())
    }

    fn atributo_extendido(&self, h: &Hilo, nombre: &[u8]) -> Res<Vec<u8>> {
        if nombre.starts_with(b"user.") {
            self.exigir(h, 4)?;
        }
        self.meta.tomar().extendidos.get(nombre).cloned().ok_or(Errno::ENODATA)
    }

    fn fijar_atributo_extendido(&self, h: &Hilo, nombre: &[u8], valor: Option<&[u8]>, banderas: u32) -> Res<()> {
        if nombre.starts_with(b"user.") {
            if !matches!(self.cuerpo, Cuerpo::Archivo(_) | Cuerpo::Directorio(_)) {
                return Err(Errno::EPERM);
            }
            self.exigir(h, 2)?;
        } else if !h.credenciales().puede(21) && !(nombre.starts_with(b"system.") && self.es_dueno(h)) {
            // `CAP_SYS_ADMIN`.
            return Err(Errno::EPERM);
        }
        let mut m = self.meta.tomar();
        let estaba = m.extendidos.contains_key(nombre);
        if estaba && banderas & 1 != 0 {
            return Err(Errno::EEXIST);
        }
        if !estaba && (valor.is_none() || banderas & 2 != 0) {
            return Err(Errno::ENODATA);
        }
        match valor {
            Some(v) => {
                let otros: usize = m.extendidos.iter().map(|(n, v)| n.len() + v.len()).sum();
                if otros + nombre.len() + v.len() > 128 * 1024 {
                    return Err(Errno::ENOSPC);
                }
                m.extendidos.insert(nombre.to_vec(), v.to_vec());
            }
            None => {
                m.extendidos.remove(nombre);
            }
        }
        m.cambio = ahora();
        Ok(())
    }

    fn atributos_extendidos(&self, h: &Hilo) -> Res<Vec<Vec<u8>>> {
        let todos = h.credenciales().puede(21);
        Ok(self.meta.tomar().extendidos.keys().filter(|n| todos || !n.starts_with(b"trusted.")).cloned().collect())
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

impl NodoTemporal {
    /// Su propio `Arc`: el que guarda quien lo contiene.
    fn compartido(&self) -> Option<Arc<NodoTemporal>> {
        self.propio.upgrade()
    }

    fn yo(&self) -> Weak<NodoTemporal> {
        self.propio.clone()
    }
}

/// Un archivo o directorio de un `tmpfs` abierto.
pub struct TemporalAbierto {
    nodo: Arc<NodoTemporal>,
    /// Solo de los de `memfd`.
    nombre: String,
    lista: Mutex<Option<Arc<Vec<Entrada>>>>,
}

impl TemporalAbierto {
    fn contenido(&self) -> Res<&Mutex<Contenido>> {
        match &self.nodo.cuerpo {
            Cuerpo::Archivo(c) => Ok(c),
            Cuerpo::Directorio(_) => Err(Errno::EISDIR),
            _ => Err(Errno::EINVAL),
        }
    }

    fn listar(&self) -> Res<Vec<Entrada>> {
        let entradas = self.nodo.entradas_de()?;
        let tipo_de = |t: u32| match t {
            modo::DIRECTORIO => TipoNodo::Directorio,
            modo::ENLACE => TipoNodo::EnlaceSimbolico,
            modo::CARACTERES => TipoNodo::AparatoCaracteres,
            modo::BLOQUES => TipoNodo::AparatoBloques,
            modo::TUBERIA => TipoNodo::Tuberia,
            modo::SOCKET => TipoNodo::Enchufe,
            _ => TipoNodo::Archivo,
        };
        let padre = self.nodo.meta.tomar().padre.upgrade().map(|p| p.numero).unwrap_or(self.nodo.numero);
        let mut v = vec![
            Entrada { nodo: self.nodo.numero, tipo: TipoNodo::Directorio, nombre: b".".to_vec() },
            Entrada { nodo: padre, tipo: TipoNodo::Directorio, nombre: b"..".to_vec() },
        ];
        v.extend(entradas.tomar().iter().map(|(n, x)| Entrada { nodo: x.numero, tipo: tipo_de(x.tipo()), nombre: n.clone() }));
        Ok(v)
    }
}

impl Archivo for TemporalAbierto {
    fn leer(&self, _h: &Hilo, posicion: u64, d: &mut Destino<'_>, _espera: bool) -> Res<usize> {
        self.contenido()?.tomar().leer(posicion, d)
    }

    fn escribir(&self, _h: &Hilo, posicion: u64, o: &mut Origen<'_>, _espera: bool) -> Res<usize> {
        let n = self.contenido()?.tomar().escribir(posicion, o)?;
        self.nodo.cambiado();
        Ok(n)
    }

    fn agregar(&self, _h: &Hilo, o: &mut Origen<'_>, _espera: bool) -> Res<(usize, u64)> {
        let mut c = self.contenido()?.tomar();
        let fin = c.tamano;
        let n = c.escribir(fin, o)?;
        drop(c);
        self.nodo.cambiado();
        Ok((n, fin + n as u64))
    }

    fn posicionable(&self) -> bool {
        true
    }

    fn buscar_posicion(&self, _h: &Hilo, _actual: u64, desplazamiento: i64, desde: u32) -> Option<Res<u64>> {
        if desde != 3 && desde != 4 {
            return None;
        }
        let Ok(p) = u64::try_from(desplazamiento) else { return Some(Err(Errno::ENXIO)) };
        Some(self.contenido().and_then(|c| c.tomar().buscar_datos(p, desde == 4)))
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(self.nodo.mi_estado())
    }

    fn control(&self, _h: &Hilo, orden: u32, argumento: u64) -> Res {
        match orden {
            PONER_SELLOS => {
                let nuevos = u32::try_from(argumento).ok().filter(|s| s & !sello::TODOS == 0).ok_or(Errno::EINVAL)?;
                let mut c = self.contenido().map_err(|_| Errno::EINVAL)?.tomar();
                if c.sellos & sello::SELLAR != 0 {
                    return Err(Errno::EPERM);
                }
                c.sellos |= nuevos;
                Ok(0)
            }
            VER_SELLOS => Ok(i64::from(self.contenido().map_err(|_| Errno::EINVAL)?.tomar().sellos)),
            _ => Err(Errno::ENOTTY),
        }
    }

    fn entradas(&self, _h: &Hilo, posicion: u64, f: &mut dyn FnMut(Entrada, u64) -> bool) -> Res<()> {
        let guardada = self.lista.tomar().clone();
        let lista = match guardada {
            Some(l) if posicion != 0 => l,
            _ => {
                let l = Arc::new(self.listar()?);
                *self.lista.tomar() = Some(l.clone());
                l
            }
        };
        let desde = usize::try_from(posicion).unwrap_or(usize::MAX);
        for (i, e) in lista.iter().enumerate().skip(desde) {
            if !f(e.clone(), i as u64 + 1) {
                break;
            }
        }
        Ok(())
    }

    fn mapear(&self, _h: &Hilo, escribible: bool) -> Res<Mapeable> {
        let mut c = self.contenido().map_err(|_| Errno::ENODEV)?.tomar();
        if escribible && c.sellos & (sello::ESCRIBIR | sello::ESCRIBIR_DESPUES) != 0 {
            return Err(Errno::EPERM);
        }
        if c.memoria.is_none() {
            let m = Memoria::crear_redimensionable(PAGINA).map_err(|_| Errno::ENOMEM)?;
            c.memoria = Some(Arc::new(m));
        }
        let Some(memoria) = c.memoria.clone() else { return Err(Errno::ENOMEM) };
        Ok(Mapeable::Memoria { memoria, tamano: c.tamano })
    }

    fn cambiar(&self, h: &Hilo, c: &CambioEstado) -> Res<()> {
        self.nodo.cambiar_con(h, c, true)
    }

    fn asegurar(&self, _h: &Hilo, _solo_datos: bool) -> Res<()> {
        Ok(())
    }

    fn reservar(&self, _h: &Hilo, modo_pedido: u32, desde: u64, largo: u64) -> Res<()> {
        const CONSERVAR: u32 = 0x01;
        const PERFORAR: u32 = 0x02;
        const CEROS: u32 = 0x10;
        let hasta = desde.checked_add(largo).filter(|h| *h <= i64::MAX as u64).ok_or(Errno::EFBIG)?;
        let mut c = self.contenido().map_err(|_| Errno::ENODEV)?.tomar();
        let perforar = modo_pedido == PERFORAR | CONSERVAR;
        let ceros = modo_pedido & !CONSERVAR == CEROS;
        if !matches!(modo_pedido, 0 | CONSERVAR) && !perforar && !ceros {
            return Err(Errno::EOPNOTSUPP);
        }
        if perforar || ceros {
            if c.sellos & (sello::ESCRIBIR | sello::ESCRIBIR_DESPUES) != 0 {
                return Err(Errno::EPERM);
            }
            c.vaciar(desde, hasta)?;
        }
        if modo_pedido & !CONSERVAR == 0 {
            c.exigir_sitio(desde, hasta)?;
        }
        if modo_pedido & CONSERVAR == 0 && hasta > c.tamano {
            c.truncar(hasta)?;
        }
        // Reservar es ocupar: lo que pase del final no tiene dónde quedarse.
        if modo_pedido & !CONSERVAR == 0 {
            let fin = hasta.min(c.tamano);
            if let Some(m) = &c.memoria
                && desde < fin
            {
                m.operar(OperacionMemoria::Confirmar, desde, fin - desde).map_err(|_| Errno::ENOSPC)?;
                c.contar();
            }
        }
        Ok(())
    }

    fn nombre(&self) -> String {
        self.nombre.clone()
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}
