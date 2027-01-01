//! Lo que un descriptor de Linux puede nombrar y el árbol del que sale.
//!
//! - `Nodo`: algo con nombre en un sistema de archivos (del disco por el
//!   servicio `archivos`, o de `/proc`, `/sys`, `/dev`, `tmpfs`…).
//! - `Archivo`: algo abierto: un archivo, un directorio, una tubería, un
//!   socket, un `eventfd`, una terminal…
//! - `Abierto`: la «descripción de archivo abierto» de POSIX: la posición y
//!   las banderas, que comparten los descriptores duplicados y los heredados.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering};

use biblioteca::Memoria;
use biblioteca::sinc::Mutex;
use comun::archivos::TipoNodo;

use crate::archivos::montajes::Montaje;
use crate::archivos::rutas::{Lugar, al_corriente};
use crate::errno::{Errno, Res};
use crate::espera::{Cola, ev};
use crate::eventos::avisos_archivos::{avisar_de, en};
use crate::hilo::Hilo;
use crate::usuario::{Destino, Origen};

/// Banderas de `open` y de `fcntl(F_SETFL)`, en x86_64.
pub mod o {
    pub const SOLO_LEER: u32 = 0;
    pub const SOLO_ESCRIBIR: u32 = 1;
    pub const LEER_ESCRIBIR: u32 = 2;
    pub const MODO: u32 = 3;
    pub const CREAR: u32 = 0o100;
    pub const EXCLUSIVO: u32 = 0o200;
    pub const SIN_TERMINAL: u32 = 0o400;
    pub const TRUNCAR: u32 = 0o1000;
    pub const AGREGAR: u32 = 0o2000;
    pub const SIN_ESPERAR: u32 = 0o4000;
    pub const DSYNC: u32 = 0o10000;
    pub const ASINCRONO: u32 = 0o20000;
    pub const DIRECTO: u32 = 0o40000;
    pub const GRANDE: u32 = 0o100000;
    pub const DIRECTORIO: u32 = 0o200000;
    pub const SIN_SEGUIR: u32 = 0o400000;
    pub const SIN_ACCESO: u32 = 0o1000000;
    pub const CERRAR_AL_EJECUTAR: u32 = 0o2000000;
    pub const SYNC: u32 = 0o4010000;
    pub const RUTA: u32 = 0o10000000;
    pub const TEMPORAL: u32 = 0o20200000;
    /// Las que `F_SETFL` puede cambiar.
    pub const CAMBIABLES: u32 = AGREGAR | SIN_ESPERAR | ASINCRONO | DIRECTO | SIN_ACCESO;
}

/// Bits de tipo de `st_mode`.
pub mod modo {
    pub const TIPO: u32 = 0o170000;
    pub const SOCKET: u32 = 0o140000;
    pub const ENLACE: u32 = 0o120000;
    pub const REGULAR: u32 = 0o100000;
    pub const BLOQUES: u32 = 0o060000;
    pub const DIRECTORIO: u32 = 0o040000;
    pub const CARACTERES: u32 = 0o020000;
    pub const TUBERIA: u32 = 0o010000;
}

/// Segundos y nanosegundos desde 1970.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Marca {
    pub segundos: i64,
    pub nanosegundos: i64,
}

/// Lo que dan `stat` y `statx`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Estado {
    pub aparato: u64,
    pub nodo: u64,
    /// Tipo y permisos (`modo` | 0o7777).
    pub modo: u32,
    pub enlaces: u32,
    pub dueno: u32,
    pub grupo: u32,
    /// Aparato que nombra, si es uno (`numero_aparato`).
    pub aparato_propio: u64,
    pub tamano: u64,
    pub tamano_bloque: u32,
    /// En bloques de 512.
    pub bloques: u64,
    pub acceso: Marca,
    pub modificacion: Marca,
    pub cambio: Marca,
    pub creacion: Marca,
}

impl Estado {
    pub fn es(&self, tipo: u32) -> bool {
        self.modo & modo::TIPO == tipo
    }
}

/// `makedev`.
pub const fn numero_aparato(mayor: u32, menor: u32) -> u64 {
    let (a, b) = (mayor as u64, menor as u64);
    (a & 0xfff) << 8 | (a & !0xfff) << 32 | b & 0xff | (b & !0xff) << 12
}

/// Cambios de `chmod`, `chown`, `utimensat` y `truncate`, juntos.
#[derive(Clone, Copy, Debug, Default)]
pub struct CambioEstado {
    pub permisos: Option<u32>,
    pub dueno: Option<u32>,
    pub grupo: Option<u32>,
    pub tamano: Option<u64>,
    /// `None` dentro de `Some` = la hora de ahora.
    pub acceso: Option<Option<Marca>>,
    pub modificacion: Option<Option<Marca>>,
}

/// Una entrada de directorio.
#[derive(Clone, Debug)]
pub struct Entrada {
    pub nodo: u64,
    pub tipo: TipoNodo,
    pub nombre: Vec<u8>,
}

/// Lo que da `statfs`.
#[derive(Clone, Copy, Debug, Default)]
pub struct EstadoVolumen {
    pub tipo: u64,
    pub tamano_bloque: u64,
    pub bloques: u64,
    pub libres: u64,
    pub disponibles: u64,
    pub nodos: u64,
    pub nodos_libres: u64,
    pub nombre_maximo: u64,
    pub banderas: u64,
}

/// Algo con nombre. Los nodos comprueban los permisos con las credenciales de
/// `h`; los del servicio `archivos` los comprueba el servicio.
pub trait Nodo: Send + Sync {
    fn estado(&self, h: &Hilo) -> Res<Estado>;
    /// Abre con banderas `o::*` ya resueltas (sin `CREAR` ni `EXCLUSIVO`).
    fn abrir(self: Arc<Self>, h: &Hilo, banderas: u32) -> Res<Arc<dyn Archivo>>;
    /// `abrir` para quien acaba de crearlo: sus permisos valen desde la vez
    /// siguiente (E-483).
    fn abrir_creado(self: Arc<Self>, h: &Hilo, banderas: u32) -> Res<Arc<dyn Archivo>> {
        self.abrir(h, banderas)
    }
    fn cambiar(&self, _h: &Hilo, _c: &CambioEstado) -> Res<()> {
        Err(Errno::EPERM)
    }
    fn buscar(&self, _h: &Hilo, _nombre: &[u8]) -> Res<Arc<dyn Nodo>> {
        Err(Errno::ENOTDIR)
    }
    /// Crea algo dentro (`modo` trae el tipo y los permisos, con `umask`).
    fn crear(&self, _h: &Hilo, _nombre: &[u8], _modo: u32, _aparato: u64) -> Res<Arc<dyn Nodo>> {
        Err(Errno::EPERM)
    }
    fn crear_enlace(&self, _h: &Hilo, _nombre: &[u8], _destino: &[u8]) -> Res<()> {
        Err(Errno::EPERM)
    }
    fn enlazar(&self, _h: &Hilo, _nombre: &[u8], _existente: &Arc<dyn Nodo>) -> Res<()> {
        Err(Errno::EPERM)
    }
    /// Quita una entrada; `directorio` = `rmdir`.
    fn quitar(&self, _h: &Hilo, _nombre: &[u8], _directorio: bool) -> Res<()> {
        Err(Errno::EPERM)
    }
    /// `banderas` de `renameat2`.
    fn renombrar(&self, _h: &Hilo, _nombre: &[u8], _a: &Arc<dyn Nodo>, _nuevo: &[u8], _banderas: u32) -> Res<()> {
        Err(Errno::EXDEV)
    }
    fn leer_enlace(&self, _h: &Hilo) -> Res<Vec<u8>> {
        Err(Errno::EINVAL)
    }
    /// Enlaces que no se resuelven por su texto (`/proc/self/fd/3`, `/proc/self/exe`).
    fn seguir(&self, _h: &Hilo) -> Option<Res<Lugar>> {
        None
    }
    fn volumen(&self, _h: &Hilo) -> Res<EstadoVolumen> {
        Err(Errno::ENOSYS)
    }
    fn atributo_extendido(&self, _h: &Hilo, _nombre: &[u8]) -> Res<Vec<u8>> {
        Err(Errno::EOPNOTSUPP)
    }
    fn fijar_atributo_extendido(&self, _h: &Hilo, _nombre: &[u8], _valor: Option<&[u8]>, _banderas: u32) -> Res<()> {
        Err(Errno::EOPNOTSUPP)
    }
    fn atributos_extendidos(&self, _h: &Hilo) -> Res<Vec<Vec<u8>>> {
        Ok(Vec::new())
    }
    /// Para llegar al tipo concreto (enlazar, renombrar, sockets con nombre).
    fn como_cualquiera(&self) -> &dyn Any;
}

/// Cómo se mapea algo con `mmap`.
pub enum Mapeable {
    /// Objeto de memoria con el contenido: `mmap` lo mapea (compartido) o
    /// mapea un clon con copia al escribir (privado). El desplazamiento del
    /// archivo es el de la memoria. `tamano` son los bytes válidos.
    ///
    /// Quien mapea guarda el `Arc` mientras exista la zona (o un clon suyo): es
    /// como el archivo sabe que sigue en uso.
    Memoria { memoria: Arc<Memoria>, tamano: u64 },
    /// Como memoria anónima (`/dev/zero`).
    Anonima,
}

/// Algo abierto.
pub trait Archivo: Send + Sync {
    /// Lee en `posicion` (los que no se posicionan la ignoran). Sin nada que
    /// dar y `espera` falso, `EAGAIN`; con `espera`, duerme con
    /// `espera::esperar`. 0 = fin.
    fn leer(&self, _h: &Hilo, _posicion: u64, _d: &mut Destino<'_>, _espera: bool) -> Res<usize> {
        Err(Errno::EINVAL)
    }
    fn escribir(&self, _h: &Hilo, _posicion: u64, _o: &mut Origen<'_>, _espera: bool) -> Res<usize> {
        Err(Errno::EINVAL)
    }
    /// Escribe al final y devuelve también dónde quedó la posición.
    fn agregar(&self, h: &Hilo, o: &mut Origen<'_>, espera: bool) -> Res<(usize, u64)> {
        let fin = self.estado(h)?.tamano;
        self.escribir(h, fin, o, espera).map(|n| (n, fin + n as u64))
    }
    /// Tiene posición (`lseek`, `pread`).
    fn posicionable(&self) -> bool {
        false
    }
    /// `lseek` que no es aritmética de la posición (`SEEK_DATA`, directorios…).
    fn buscar_posicion(&self, _h: &Hilo, _actual: u64, _desplazamiento: i64, _desde: u32) -> Option<Res<u64>> {
        None
    }
    fn estado(&self, h: &Hilo) -> Res<Estado>;
    /// Lo que está listo ahora (`ev::*`), sin dormir.
    fn listo(&self, _h: &Hilo) -> u32 {
        ev::LECTURA | ev::ESCRITURA
    }
    /// Colas que despiertan cuando cambia `listo`. Vacío = siempre listo.
    fn colas(&self) -> Vec<&Cola> {
        Vec::new()
    }
    fn control(&self, _h: &Hilo, _orden: u32, _argumento: u64) -> Res {
        Err(Errno::ENOTTY)
    }
    /// Entradas desde `posicion`: se llama a `f(entrada, siguiente posición)`
    /// hasta que diga `false` o se acaben.
    fn entradas(&self, _h: &Hilo, _posicion: u64, _f: &mut dyn FnMut(Entrada, u64) -> bool) -> Res<()> {
        Err(Errno::ENOTDIR)
    }
    fn mapear(&self, _h: &Hilo, _escribible: bool) -> Res<Mapeable> {
        Err(Errno::ENODEV)
    }
    fn cambiar(&self, _h: &Hilo, _c: &CambioEstado) -> Res<()> {
        Err(Errno::EINVAL)
    }
    /// `fsync` (`solo_datos` = `fdatasync`).
    fn asegurar(&self, _h: &Hilo, _solo_datos: bool) -> Res<()> {
        Err(Errno::EINVAL)
    }
    /// `fallocate`.
    fn reservar(&self, _h: &Hilo, _modo: u32, _desde: u64, _largo: u64) -> Res<()> {
        Err(Errno::EOPNOTSUPP)
    }
    /// Cambiaron las banderas (`F_SETFL`).
    fn banderas(&self, _nuevas: u32) {}
    /// Un descriptor que lo nombra se cerró (no necesariamente el último).
    fn descriptor_cerrado(&self, _h: &Hilo) {}
    /// Texto de `/proc/self/fd/N` si no tiene ruta (`pipe:[7]`, `socket:[9]`).
    fn nombre(&self) -> String;
    fn como_cualquiera(&self) -> &dyn Any;
}

/// Descripción de archivo abierto.
pub struct Abierto {
    pub archivo: Arc<dyn Archivo>,
    /// Modo de acceso y estado (`o::*`, sin las de creación).
    banderas: AtomicU32,
    /// Con el candado tomado durante cada lectura y escritura que la mueve.
    pub posicion: Mutex<u64>,
    /// De dónde salió, si tiene nombre. Se lee con `lugar`, que lo pone al día.
    lugar: Option<Mutex<Lugar>>,
    /// `F_SETOWN` y `F_SETSIG`.
    pub dueno: AtomicI32,
    pub senal: AtomicI32,
    /// Lo que quien lo abrió no podía hacer (`procesos::landlock`).
    negados: AtomicU64,
}

/// El último cierre: se van sus candados y se avisa (`inotify`).
impl Drop for Abierto {
    fn drop(&mut self) {
        crate::archivos::candados::al_soltar_abierto(core::ptr::from_ref(self) as usize);
        let banderas = self.banderas();
        if banderas & o::RUTA != 0 || !crate::eventos::avisos_archivos::vigilan() {
            return;
        }
        let Some(lugar) = self.lugar() else { return };
        let mut que = if banderas & o::MODO == o::SOLO_LEER { en::CERRADO_SIN_ESCRIBIR } else { en::CERRADO_ESCRITO };
        if banderas & o::DIRECTORIO != 0 {
            que |= en::ES_DIRECTORIO;
        }
        avisar_de(&lugar, que);
    }
}

impl Abierto {
    pub fn nuevo(archivo: Arc<dyn Archivo>, banderas: u32, lugar: Option<Lugar>) -> Arc<Abierto> {
        let quitar = o::CREAR | o::EXCLUSIVO | o::TRUNCAR | o::SIN_TERMINAL | o::CERRAR_AL_EJECUTAR;
        Arc::new(Abierto {
            archivo,
            banderas: AtomicU32::new(banderas & !quitar),
            posicion: Mutex::new(0),
            lugar: lugar.map(Mutex::new),
            dueno: AtomicI32::new(0),
            senal: AtomicI32::new(0),
            negados: AtomicU64::new(0),
        })
    }

    /// De dónde salió, tal como está ahora.
    pub fn lugar(&self) -> Option<Lugar> {
        self.lugar.as_ref().map(al_corriente)
    }

    /// Lo que da `fstat`. Un aparato es el mismo se pregunte por su ruta o ya abierto:
    /// quien lo atiende no sabe con qué nombre se abrió, así que cuál es lo dice su nodo.
    pub fn estado(&self, h: &Hilo) -> Res<Estado> {
        let mut e = self.archivo.estado(h)?;
        if (e.es(modo::CARACTERES) || e.es(modo::BLOQUES))
            && let Some(n) = self.lugar().and_then(|l| l.nodo.estado(h).ok())
            && n.aparato_propio == e.aparato_propio
        {
            (e.aparato, e.nodo) = (n.aparato, n.nodo);
        }
        Ok(e)
    }

    pub fn tiene_lugar(&self) -> bool {
        self.lugar.is_some()
    }

    pub fn montaje(&self) -> Option<Arc<Montaje>> {
        self.lugar().and_then(|l| l.montaje)
    }

    pub fn negados(&self) -> u64 {
        self.negados.load(Ordering::Relaxed)
    }

    pub fn negar(&self, que: u64) {
        self.negados.fetch_or(que, Ordering::Relaxed);
    }

    pub fn banderas(&self) -> u32 {
        self.banderas.load(Ordering::Relaxed)
    }

    pub fn fijar_banderas(&self, nuevas: u32) {
        let fijas = self.banderas() & !o::CAMBIABLES;
        let todas = fijas | nuevas & o::CAMBIABLES;
        self.banderas.store(todas, Ordering::Relaxed);
        self.archivo.banderas(todas);
    }

    /// Una llamada sobre él puede dormir.
    pub fn espera(&self) -> bool {
        self.banderas() & o::SIN_ESPERAR == 0
    }

    pub fn puede_leer(&self) -> bool {
        self.banderas() & o::RUTA == 0 && matches!(self.banderas() & o::MODO, o::SOLO_LEER | o::LEER_ESCRIBIR)
    }

    pub fn puede_escribir(&self) -> bool {
        self.banderas() & o::RUTA == 0 && matches!(self.banderas() & o::MODO, o::SOLO_ESCRIBIR | o::LEER_ESCRIBIR)
    }

    pub fn leer(&self, h: &Hilo, d: &mut Destino<'_>) -> Res<usize> {
        if !self.puede_leer() {
            return Err(Errno::EBADF);
        }
        let n = if !self.archivo.posicionable() {
            self.archivo.leer(h, 0, d, self.espera())?
        } else {
            let mut p = self.posicion.tomar();
            let n = self.archivo.leer(h, *p, d, self.espera())?;
            *p += n as u64;
            n
        };
        h.proceso.es.leidos.fetch_add(n as u64, Ordering::Relaxed);
        h.proceso.es.lecturas.fetch_add(1, Ordering::Relaxed);
        Ok(n)
    }

    pub fn escribir(&self, h: &Hilo, origen: &mut Origen<'_>) -> Res<usize> {
        if !self.puede_escribir() {
            return Err(Errno::EBADF);
        }
        let n = self.escribir_en_su_sitio(h, origen)?;
        h.proceso.es.escritos.fetch_add(n as u64, Ordering::Relaxed);
        h.proceso.es.escrituras.fetch_add(1, Ordering::Relaxed);
        Ok(n)
    }

    fn escribir_en_su_sitio(&self, h: &Hilo, origen: &mut Origen<'_>) -> Res<usize> {
        if !self.archivo.posicionable() {
            return self.archivo.escribir(h, 0, origen, self.espera());
        }
        let mut p = self.posicion.tomar();
        if self.banderas() & o::AGREGAR != 0 {
            let (n, fin) = self.archivo.agregar(h, origen, self.espera())?;
            *p = fin;
            return Ok(n);
        }
        let n = self.archivo.escribir(h, *p, origen, self.espera())?;
        *p += n as u64;
        Ok(n)
    }
}
