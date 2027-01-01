//! El motor de los sistemas de archivos generados: un solo tipo de nodo, con
//! carpetas fijas o vivas, texto que se arma al leer desde el principio,
//! enlaces por texto o mágicos y aparatos.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;

use biblioteca::sinc::Mutex;
use biblioteca::tiempo;
use comun::archivos::TipoNodo;

use crate::archivo::{Archivo, CambioEstado, Estado, EstadoVolumen, Marca, Mapeable, Nodo, modo, numero_aparato, o};
use crate::archivos::rutas::Lugar;
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::proceso::Proceso;
use crate::procesos::{espacios, uno};
use crate::usuario::{Destino, Origen};

/// Capacidades que se miran aquí.
pub mod cap {
    pub const SALTAR_PERMISOS: u32 = 1;
    pub const LEER_TODO: u32 = 2;
    pub const PTRACE: u32 = 19;
    pub const REGISTRO: u32 = 34;
}

/// Números mágicos de `statfs`.
pub mod magia {
    pub const PROC: u64 = 0x9fa0;
    pub const SYS: u64 = 0x6265_6572;
    pub const TMPFS: u64 = 0x0102_1994;
    pub const CGROUP2: u64 = 0x6367_7270;
}

pub type Generar = Arc<dyn Fn(&Hilo) -> Res<Vec<u8>> + Send + Sync>;
pub type Recibir = Arc<dyn Fn(&Hilo, &[u8]) -> Res<()> + Send + Sync>;
pub type Seguir = Arc<dyn Fn(&Hilo) -> Res<Lugar> + Send + Sync>;
pub type Abrir = Arc<dyn Fn(&Hilo, u32) -> Res<Arc<dyn Archivo>> + Send + Sync>;

/// Las entradas de una carpeta.
pub trait Carpeta: Send + Sync {
    fn listar(&self, h: &Hilo) -> Res<Vec<(Vec<u8>, TipoNodo)>>;
    fn buscar(&self, h: &Hilo, nombre: &[u8]) -> Res<NodoV>;
    /// Cuántas carpetas tiene dentro: con ellas se cuentan sus enlaces.
    fn carpetas(&self) -> usize {
        0
    }
    /// El proceso del que es la carpeta (`/proc/<pid>`).
    fn proceso(&self) -> Option<Arc<Proceso>> {
        None
    }
}

/// El proceso de una carpeta `/proc/<pid>` abierta: vale como su `pidfd` (E-484).
pub fn proceso_de_carpeta(a: &dyn Archivo) -> Option<Arc<Proceso>> {
    match &a.como_cualquiera().downcast_ref::<Abierta>()?.nodo.clase {
        Clase::Carpeta(c) => c.proceso(),
        _ => None,
    }
}

#[derive(Clone)]
pub enum Clase {
    Carpeta(Arc<dyn Carpeta>),
    Texto { leer: Generar, escribir: Option<Recibir> },
    /// Enlace que se resuelve por su texto.
    Enlace(Generar),
    /// Enlace que lleva a un lugar sin pasar por su texto.
    Magico { texto: Generar, seguir: Seguir },
    /// Algo que al abrirse da su propio `Archivo`.
    Especial { abrir: Abrir, mayor: u32, menor: u32 },
}

#[derive(Clone)]
pub struct NodoV {
    pub clase: Clase,
    /// Tipo y permisos.
    pub modo: u32,
    pub dueno: u32,
    pub grupo: u32,
    pub ino: u64,
    /// El de `statfs`; los hijos lo heredan si no traen el suyo.
    pub volumen: u64,
    /// Solo para quien podría depurar a este proceso.
    pub privado: Option<i32>,
}

/// Número de nodo de `nombre` dentro de la carpeta `padre` (FNV-1a).
fn numero(padre: u64, nombre: &[u8]) -> u64 {
    let mut n = 0xcbf2_9ce4_8422_2325u64 ^ padre;
    for b in nombre {
        n = (n ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3);
    }
    n | 1
}

impl NodoV {
    fn nuevo(clase: Clase, modo: u32) -> NodoV {
        NodoV { clase, modo, dueno: 0, grupo: 0, ino: 1, volumen: 0, privado: None }
    }

    pub fn carpeta(c: impl Carpeta + 'static, permisos: u32) -> NodoV {
        NodoV::nuevo(Clase::Carpeta(Arc::new(c)), modo::DIRECTORIO | permisos)
    }

    pub fn texto(permisos: u32, leer: impl Fn(&Hilo) -> Res<Vec<u8>> + Send + Sync + 'static) -> NodoV {
        NodoV::nuevo(Clase::Texto { leer: Arc::new(leer), escribir: None }, modo::REGULAR | permisos)
    }

    /// Texto que no cambia.
    pub fn fijo(permisos: u32, texto: impl Into<Vec<u8>>) -> NodoV {
        let t: Vec<u8> = texto.into();
        NodoV::texto(permisos, move |_| Ok(t.clone()))
    }

    pub fn escribible(
        permisos: u32,
        leer: impl Fn(&Hilo) -> Res<Vec<u8>> + Send + Sync + 'static,
        escribir: impl Fn(&Hilo, &[u8]) -> Res<()> + Send + Sync + 'static,
    ) -> NodoV {
        let clase = Clase::Texto { leer: Arc::new(leer), escribir: Some(Arc::new(escribir)) };
        NodoV::nuevo(clase, modo::REGULAR | permisos)
    }

    pub fn enlace(destino: impl Into<Vec<u8>>) -> NodoV {
        let d: Vec<u8> = destino.into();
        NodoV::enlace_vivo(move |_| Ok(d.clone()))
    }

    pub fn enlace_vivo(destino: impl Fn(&Hilo) -> Res<Vec<u8>> + Send + Sync + 'static) -> NodoV {
        NodoV::nuevo(Clase::Enlace(Arc::new(destino)), modo::ENLACE | 0o777)
    }

    pub fn magico(
        permisos: u32,
        texto: impl Fn(&Hilo) -> Res<Vec<u8>> + Send + Sync + 'static,
        seguir: impl Fn(&Hilo) -> Res<Lugar> + Send + Sync + 'static,
    ) -> NodoV {
        NodoV::nuevo(Clase::Magico { texto: Arc::new(texto), seguir: Arc::new(seguir) }, modo::ENLACE | permisos)
    }

    pub fn especial(
        modo: u32,
        mayor: u32,
        menor: u32,
        abrir: impl Fn(&Hilo, u32) -> Res<Arc<dyn Archivo>> + Send + Sync + 'static,
    ) -> NodoV {
        NodoV::nuevo(Clase::Especial { abrir: Arc::new(abrir), mayor, menor }, modo)
    }

    pub fn de(mut self, dueno: u32, grupo: u32) -> NodoV {
        self.dueno = dueno;
        self.grupo = grupo;
        self
    }

    pub fn privado(mut self, pid: i32) -> NodoV {
        self.privado = Some(pid);
        self
    }

    pub fn en_volumen(mut self, volumen: u64) -> NodoV {
        self.volumen = volumen;
        self
    }

    fn tipo(&self) -> TipoNodo {
        tipo_de(self.modo)
    }

    fn hijo(&self, h: &Hilo, nombre: &[u8]) -> Res<NodoV> {
        let Clase::Carpeta(c) = &self.clase else {
            return Err(Errno::ENOTDIR);
        };
        if nombre == b"." {
            return Ok(self.clone());
        }
        let mut n = c.buscar(h, nombre)?;
        n.ino = numero(self.ino, nombre);
        if n.volumen == 0 {
            n.volumen = self.volumen;
        }
        Ok(n)
    }

    fn datos(&self) -> Estado {
        let ahora = tiempo::pared();
        let marca = Marca { segundos: ahora / 1_000_000_000, nanosegundos: ahora % 1_000_000_000 };
        let (mayor, menor) = match self.clase {
            Clase::Especial { mayor, menor, .. } => (mayor, menor),
            _ => (0, 0),
        };
        let aparato = match self.volumen {
            magia::PROC => 0x17,
            magia::SYS => 0x18,
            magia::CGROUP2 => 0x19,
            _ => 0x5,
        };
        Estado {
            aparato,
            nodo: self.ino,
            modo: self.modo,
            enlaces: if let Clase::Carpeta(c) = &self.clase { 2 + c.carpetas() as u32 } else { 1 },
            dueno: self.dueno,
            grupo: self.grupo,
            aparato_propio: numero_aparato(mayor, menor),
            tamano: if self.volumen == magia::SYS && self.modo & modo::TIPO == modo::REGULAR { 4096 } else { 0 },
            tamano_bloque: if mayor == 0 { 1024 } else { 4096 },
            bloques: 0,
            acceso: marca,
            modificacion: marca,
            cambio: marca,
            creacion: marca,
        }
    }

    /// Comprueba `quiere` (4 leer, 2 escribir, 1 pasar) con las credenciales de `h`.
    fn permiso(&self, h: &Hilo, quiere: u32) -> Res<()> {
        let c = h.credenciales();
        if let Some(pid) = self.privado {
            puede_mirar(h, pid)?;
        }
        let bits = if c.fsuid == self.dueno {
            self.modo >> 6
        } else if c.es_del_grupo(self.grupo) {
            self.modo >> 3
        } else {
            self.modo
        } & 7;
        let carpeta = self.modo & modo::TIPO == modo::DIRECTORIO;
        let saltar = c.puede(cap::SALTAR_PERMISOS) || c.puede(cap::LEER_TODO) && (quiere == 4 || carpeta && quiere & 2 == 0);
        if bits & quiere == quiere || saltar { Ok(()) } else { Err(Errno::EACCES) }
    }
}

pub fn tipo_de(m: u32) -> TipoNodo {
    match m & modo::TIPO {
        modo::DIRECTORIO => TipoNodo::Directorio,
        modo::ENLACE => TipoNodo::EnlaceSimbolico,
        modo::CARACTERES => TipoNodo::AparatoCaracteres,
        modo::BLOQUES => TipoNodo::AparatoBloques,
        modo::TUBERIA => TipoNodo::Tuberia,
        modo::SOCKET => TipoNodo::Enchufe,
        _ => TipoNodo::Archivo,
    }
}

/// Lo que de un proceso solo ve su dueño (o quien puede depurar a cualquiera).
pub fn puede_mirar(h: &Hilo, pid: i32) -> Res<()> {
    if h.proceso.pid == pid {
        return Ok(());
    }
    if pid == uno::UNO {
        return uno::puede_mirar(h);
    }
    let p = crate::proceso::TABLA.proceso(pid).ok_or(Errno::ESRCH)?;
    let (uid, gid) = duenos(&p);
    let c = h.credenciales();
    let principal = p.hilo_principal();
    if principal.as_ref().is_some_and(|o| !crate::procesos::landlock::alcanza(h, o)) {
        return Err(Errno::EACCES);
    }
    let otro = principal.map(|o| o.credenciales());
    let alcanza = otro.as_ref().is_none_or(|o| espacios::alcanza(&c, o));
    let puede = espacios::puede_sobre(&c, otro.as_ref().and_then(|o| o.espacio.as_ref()), cap::PTRACE);
    if puede || alcanza && c.fsuid == uid && c.fsgid == gid {
        Ok(())
    } else {
        Err(Errno::EACCES)
    }
}

/// Usuario y grupo efectivos de un proceso (los de la persona si ya no tiene hilos).
pub fn duenos(p: &Proceso) -> (u32, u32) {
    match p.hilo_principal() {
        Some(h) => {
            let c = h.credenciales();
            (c.euid, c.egid)
        }
        None => {
            let c = crate::contexto::contexto();
            (c.persona.uid, c.persona.gid)
        }
    }
}

impl Nodo for NodoV {
    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(self.datos())
    }

    fn abrir(self: Arc<Self>, h: &Hilo, banderas: u32) -> Res<Arc<dyn Archivo>> {
        if banderas & o::RUTA != 0 {
            return Ok(Arc::new(Abierta::nueva(&self)));
        }
        let acceso = banderas & o::MODO;
        let lee = acceso != o::SOLO_ESCRIBIR;
        let escribe = acceso != o::SOLO_LEER;
        if escribe && self.modo & modo::TIPO == modo::DIRECTORIO {
            return Err(Errno::EISDIR);
        }
        self.permiso(h, u32::from(lee) * 4 + u32::from(escribe) * 2)?;
        match &self.clase {
            Clase::Especial { abrir, .. } => abrir(h, banderas),
            Clase::Enlace(_) | Clase::Magico { .. } => Err(Errno::ELOOP),
            // Sin quien lo reciba, ni root escribe: es de solo lectura.
            Clase::Texto { escribir: None, .. } if escribe => Err(Errno::EACCES),
            _ => Ok(Arc::new(Abierta::nueva(&self))),
        }
    }

    fn cambiar(&self, h: &Hilo, c: &CambioEstado) -> Res<()> {
        // Truncar al abrir para escribir no cambia nada en un texto generado.
        let solo_tamano = c.permisos.is_none() && c.dueno.is_none() && c.grupo.is_none();
        match &self.clase {
            Clase::Texto { escribir: Some(_), .. } if solo_tamano => self.permiso(h, 2),
            _ => Err(Errno::EPERM),
        }
    }

    fn buscar(&self, h: &Hilo, nombre: &[u8]) -> Res<Arc<dyn Nodo>> {
        if self.modo & modo::TIPO != modo::DIRECTORIO {
            return Err(Errno::ENOTDIR);
        }
        self.permiso(h, 1)?;
        Ok(Arc::new(self.hijo(h, nombre)?))
    }

    fn leer_enlace(&self, h: &Hilo) -> Res<Vec<u8>> {
        if let Some(pid) = self.privado {
            puede_mirar(h, pid)?;
        }
        match &self.clase {
            Clase::Enlace(t) | Clase::Magico { texto: t, .. } => t(h),
            _ => Err(Errno::EINVAL),
        }
    }

    fn seguir(&self, h: &Hilo) -> Option<Res<Lugar>> {
        let Clase::Magico { seguir, .. } = &self.clase else {
            return None;
        };
        if let Some(pid) = self.privado
            && let Err(e) = puede_mirar(h, pid)
        {
            return Some(Err(e));
        }
        Some(seguir(h))
    }

    fn volumen(&self, _h: &Hilo) -> Res<EstadoVolumen> {
        Ok(EstadoVolumen {
            tipo: if self.volumen == 0 { magia::TMPFS } else { self.volumen },
            tamano_bloque: 4096,
            nombre_maximo: 255,
            ..EstadoVolumen::default()
        })
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

/// Una carpeta o un texto abiertos (o cualquier nodo abierto con `O_PATH`).
struct Abierta {
    nodo: NodoV,
    /// El texto de la última lectura desde el principio.
    texto: Mutex<Vec<u8>>,
    lista: Mutex<Vec<(u64, TipoNodo, Vec<u8>)>>,
}

impl Abierta {
    fn nueva(nodo: &NodoV) -> Abierta {
        Abierta { nodo: nodo.clone(), texto: Mutex::new(Vec::new()), lista: Mutex::new(Vec::new()) }
    }
}

impl Archivo for Abierta {
    fn leer(&self, h: &Hilo, posicion: u64, d: &mut Destino<'_>, _espera: bool) -> Res<usize> {
        let Clase::Texto { leer, .. } = &self.nodo.clase else {
            return Err(if self.nodo.modo & modo::TIPO == modo::DIRECTORIO { Errno::EISDIR } else { Errno::EINVAL });
        };
        // Se genera sin el candado: el generador toma los suyos.
        if posicion == 0 {
            let nuevo = leer(h)?;
            *self.texto.tomar() = nuevo;
        }
        let trozo: Vec<u8> = {
            let t = self.texto.tomar();
            let desde = usize::try_from(posicion).unwrap_or(usize::MAX).min(t.len());
            let hasta = desde.saturating_add(d.restante()).min(t.len());
            t[desde..hasta].to_vec()
        };
        d.poner(&trozo)
    }

    fn escribir(&self, h: &Hilo, _posicion: u64, origen: &mut Origen<'_>, _espera: bool) -> Res<usize> {
        let Clase::Texto { escribir: Some(recibir), .. } = &self.nodo.clase else {
            return Err(Errno::EBADF);
        };
        let total = origen.restante();
        if total > 4096 {
            return Err(Errno::EINVAL);
        }
        let mut v = alloc::vec![0u8; total];
        let n = origen.sacar(&mut v)?;
        v.truncate(n);
        recibir(h, &v)?;
        Ok(n)
    }

    fn posicionable(&self) -> bool {
        true
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(self.nodo.datos())
    }

    fn entradas(&self, h: &Hilo, posicion: u64, f: &mut dyn FnMut(crate::archivo::Entrada, u64) -> bool) -> Res<()> {
        let Clase::Carpeta(c) = &self.nodo.clase else {
            return Err(Errno::ENOTDIR);
        };
        if posicion == 0 || self.lista.tomar().is_empty() {
            let propia = self.nodo.ino;
            let mut nueva = alloc::vec![
                (propia, TipoNodo::Directorio, b".".to_vec()),
                (propia, TipoNodo::Directorio, b"..".to_vec()),
            ];
            nueva.extend(c.listar(h)?.into_iter().map(|(n, t)| (numero(propia, &n), t, n)));
            *self.lista.tomar() = nueva;
        }
        let mut i = usize::try_from(posicion).unwrap_or(usize::MAX);
        loop {
            // `f` escribe en la memoria del programa: sin el candado.
            let Some((nodo, tipo, nombre)) = self.lista.tomar().get(i).cloned() else {
                return Ok(());
            };
            i += 1;
            if !f(crate::archivo::Entrada { nodo, tipo, nombre }, i as u64) {
                return Ok(());
            }
        }
    }

    fn mapear(&self, _h: &Hilo, _escribible: bool) -> Res<Mapeable> {
        Err(Errno::ENODEV)
    }

    fn cambiar(&self, h: &Hilo, c: &CambioEstado) -> Res<()> {
        Nodo::cambiar(&self.nodo, h, c)
    }

    fn nombre(&self) -> String {
        format!("anon_inode:[{}]", self.nodo.ino)
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

/// Entradas que no cambian.
impl Carpeta for BTreeMap<Vec<u8>, NodoV> {
    fn listar(&self, _h: &Hilo) -> Res<Vec<(Vec<u8>, TipoNodo)>> {
        Ok(self.iter().map(|(n, v)| (n.clone(), v.tipo())).collect())
    }

    fn buscar(&self, _h: &Hilo, nombre: &[u8]) -> Res<NodoV> {
        self.get(nombre).cloned().ok_or(Errno::ENOENT)
    }

    fn carpetas(&self) -> usize {
        self.values().filter(|n| n.tipo() == TipoNodo::Directorio).count()
    }
}

/// Entradas fijas armadas a partir de rutas completas.
#[derive(Default)]
pub struct Arbol {
    hojas: BTreeMap<Vec<u8>, NodoV>,
    ramas: BTreeMap<Vec<u8>, Arbol>,
    /// Números mágicos propios de algunas ramas.
    volumen: u64,
}

impl Arbol {
    /// La rama `ruta` (la crea, con las de en medio).
    pub fn rama(&mut self, ruta: &str) -> &mut Arbol {
        ruta.split('/').filter(|c| !c.is_empty()).fold(self, |a, c| a.ramas.entry(c.as_bytes().to_vec()).or_default())
    }

    /// Quita la rama `ruta` y la devuelve; `None` si no está.
    pub fn sacar(&mut self, ruta: &str) -> Option<Arbol> {
        let (padre, nombre) = ruta.rsplit_once('/').unwrap_or(("", ruta));
        self.rama(padre).ramas.remove(nombre.as_bytes())
    }

    pub fn poner(&mut self, ruta: &str, nodo: NodoV) {
        let (padre, nombre) = ruta.rsplit_once('/').unwrap_or(("", ruta));
        self.rama(padre).hojas.insert(nombre.as_bytes().to_vec(), nodo);
    }

    pub fn fijar_volumen(&mut self, volumen: u64) {
        self.volumen = volumen;
    }

    /// Las entradas ya como nodos.
    pub fn entradas(self) -> BTreeMap<Vec<u8>, NodoV> {
        let mut todas = self.hojas;
        for (nombre, rama) in self.ramas {
            let volumen = rama.volumen;
            todas.insert(nombre, NodoV::carpeta(rama.entradas(), 0o555).en_volumen(volumen));
        }
        todas
    }
}
