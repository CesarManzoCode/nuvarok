//! Los tipos del estado del servicio: volúmenes, montajes, espacios de
//! nombres, conexiones, archivos abiertos y mapeos.
//!
//! ```text
//! Espacio ──raíz──▶ Montaje ──volumen──▶ Volumen (formato + caché de bloques)
//!    ▲                 │ padre: dónde está montado (Ubicacion)
//! Conexión ──────── archivos abiertos (montaje, nodo)
//! ```
//!
//! - Un **volumen** es un sistema de archivos montado de verdad (un formato
//!   sobre su caché de bloques, o el sistema en memoria). Lo comparten todos
//!   los montajes que lo muestran (los enlazados y las copias de espacios de
//!   nombres); se termina de desmontar cuando se suelta el último.
//! - Un **montaje** pone un volumen (o un directorio de él) en un lugar de un
//!   espacio de nombres. El lugar es una [`Ubicacion`]: el montaje y el nodo
//!   donde está montado. Los montajes se apilan: montar sobre un punto que ya
//!   tiene un montaje lo cubre.
//! - Un **espacio de nombres** es el árbol que ve una conexión: una raíz
//!   (montaje) y todo lo montado sobre ella. Varias conexiones pueden
//!   compartirlo.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::{Canal, Error, Memoria};
use comun::archivos::{Capacidades, Credencial, ErrorArchivos, Nodo, Permisos};

use crate::bloques::CacheBloques;
use crate::formatos::VolumenMontado;
use crate::paginas::{IdVolumen, Secuencia};
use crate::protocolo::Respuesta;

pub type IdMontaje = u32;
pub type IdEspacio = u32;

/// Un lugar del árbol de nombres: un nodo de un montaje.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Ubicacion {
    pub montaje: IdMontaje,
    pub nodo: Nodo,
}

/// Dueño y permisos que se muestran en un volumen cuyo formato no los
/// guarda (según `Capacidades::DUENOS` y `PERMISOS`): vienen de las opciones
/// del montaje.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Propiedad {
    pub dueno: u32,
    pub grupo: u32,
    pub permisos_archivos: Permisos,
    pub permisos_directorios: Permisos,
}

impl Propiedad {
    pub const PREDETERMINADA: Propiedad = Propiedad {
        dueno: 0,
        grupo: 0,
        permisos_archivos: Permisos::desde_bits(0o644),
        permisos_directorios: Permisos::desde_bits(0o755),
    };
}

/// Cuántas veces está abierto un nodo de un volumen.
#[derive(Clone, Copy, Debug, Default)]
pub struct Abiertos {
    pub cuenta: u32,
    /// Se quitó el último nombre mientras estaba abierto: se libera al último
    /// cierre.
    pub huerfano: bool,
}

/// Un volumen montado.
pub struct Volumen {
    pub id: IdVolumen,
    pub volumen: Box<dyn VolumenMontado>,
    pub formato: &'static str,
    pub caps: Capacidades,
    /// La caché de bloques que hay debajo (ninguna en el sistema en memoria).
    pub cache: Option<CacheBloques>,
    /// Su disco ya no existe: no se le escribe nada más (`desmontar::PERDIDO`).
    pub perdido: bool,
    /// Montajes que lo muestran.
    pub usos: u32,
    pub abiertos: BTreeMap<Nodo, Abiertos>,
    pub origen: String,
    /// El tramo de disco en el que vive, si vive en uno.
    pub tramo: Option<crate::discos::Tramo>,
    /// Con qué se reconoce que es el mismo volumen que otro (ver
    /// `ClaveVolumen`); `None` si no se pudo saber.
    pub clave: Option<ClaveVolumen>,
}

/// Lo que identifica a un volumen montado, para no montar dos veces el mismo:
/// el identificador que da `info_volumen` (UUID, número de serie), con el
/// formato y el tamaño para que dos volúmenes de formatos distintos no se
/// confundan por un número de serie parecido. Un identificador en ceros no
/// identifica nada.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClaveVolumen {
    pub formato: &'static str,
    pub identificador: [u8; 16],
    pub bloques: u64,
}

impl ClaveVolumen {
    /// La clave de un volumen según su información; `None` si no tiene
    /// identificador.
    pub fn de(info: &comun::archivos::InfoVolumen) -> Option<ClaveVolumen> {
        let identificador = info.identificador?;
        if identificador.iter().all(|&b| b == 0) {
            return None;
        }
        Some(ClaveVolumen { formato: info.formato, identificador, bloques: info.bloques_totales })
    }
}

/// Un montaje.
pub struct Montaje {
    pub id: IdMontaje,
    /// El primero del que es copia (él mismo si no lo es): el mismo montaje en
    /// cada espacio de nombres.
    pub familia: IdMontaje,
    pub espacio: IdEspacio,
    pub volumen: IdVolumen,
    /// El nodo que es la raíz de este montaje (la del volumen, o el
    /// directorio de un montaje enlazado).
    pub raiz: Nodo,
    /// Dónde está montado; `None` en la raíz del espacio.
    pub padre: Option<Ubicacion>,
    pub solo_lectura: bool,
    pub enlazado: bool,
    pub propiedad: Propiedad,
    /// Archivos abiertos (y mapeos) que pasan por este montaje.
    pub abiertos: u32,
    /// Soltado del árbol de nombres a la espera del último cierre.
    pub desmontando: bool,
    /// El punto de montaje tal como se pidió.
    pub punto: String,
    pub origen: String,
}

/// Un espacio de nombres.
pub struct Espacio {
    pub id: IdEspacio,
    pub raiz: IdMontaje,
    pub conexiones: u32,
    /// El espacio principal (el de la primera conexión) nunca se destruye.
    pub permanente: bool,
}

/// Un archivo abierto por una conexión.
pub struct ArchivoAbierto {
    pub ubicacion: Ubicacion,
    /// El directorio del mismo montaje en el que se encontró, si se sabe.
    pub dir: Option<Nodo>,
    pub volumen: IdVolumen,
    pub leer: bool,
    pub escribir: bool,
    pub agregar: bool,
    pub directorio: bool,
    pub posicion: u64,
    /// Posición de lectura del directorio.
    pub posicion_dir: u64,
    pub secuencia: Secuencia,
    /// Lo que no es archivo regular ni directorio se abre solo para pedir
    /// atributos.
    pub regular: bool,
}

/// Una conexión: un canal con una credencial, un espacio de nombres y sus
/// archivos abiertos.
pub struct Conexion {
    pub canal: Canal,
    pub credencial: Credencial,
    /// Si está, `credencial` solo vale dentro de ella.
    pub zona: Option<Zona>,
    pub espacio: IdEspacio,
    /// Puede crear conexiones con credenciales de otros usuarios (nunca con
    /// todos los permisos).
    pub delegar: bool,
    pub archivos: BTreeMap<u32, ArchivoAbierto>,
    pub siguiente: u32,
    /// La clave de la conexión que la creó (`None` en la primera).
    pub creador: Option<u64>,
    /// Revocada por quien la creó o un ascendiente: se queda en el servicio
    /// (para contestar `Revocada` a cada petición) hasta que su cliente cierre
    /// el canal; ya no tiene archivos, mapeos ni espacio de nombres.
    pub revocada: bool,
}

impl Conexion {
    pub fn nueva(
        canal: Canal,
        credencial: Credencial,
        espacio: IdEspacio,
        delegar: bool,
        creador: Option<u64>,
    ) -> Conexion {
        Conexion {
            canal,
            credencial,
            zona: None,
            espacio,
            delegar,
            archivos: BTreeMap::new(),
            siguiente: 1,
            creador,
            revocada: false,
        }
    }
}

/// Un tramo bloqueado por un archivo abierto de una conexión.
#[derive(Clone, Copy)]
pub struct Candado {
    pub conexion: u64,
    pub manija: u32,
    pub clase: u32,
    pub desde: u64,
    /// Incluido.
    pub hasta: u64,
    pub exclusivo: bool,
}

/// Un archivo mapeado en memoria con las páginas de la caché. Hay uno por nodo:
/// todos los que lo mapean comparten el mismo objeto de memoria.
pub struct Mapeo {
    pub id: u64,
    /// Cuántas veces lo mapeó cada conexión.
    pub usos: Vec<(u64, u32)>,
    /// La conexión que lo mapeó para escribir por última vez: con su
    /// credencial se lleva al formato lo escrito por el mapeo.
    pub escritor: u64,
    pub volumen: IdVolumen,
    pub ubicacion: Ubicacion,
    /// La memoria paginada (la manija que se queda el servicio).
    pub memoria: Memoria,
    pub tamano: u64,
    pub escribible: bool,
    /// Alguien escribió una página limpia: puede haber páginas sucias.
    pub posible_sucio: bool,
    /// Se copiaron páginas sucias a la caché y falta marcarlas escritas.
    pub por_marcar: bool,
    /// Si quien lo recorre va en secuencia.
    pub secuencia: Secuencia,
}

/// Lo que comparten el servicio y su hilo de escritura diferida.
pub struct Compartido {
    /// Instante (reloj monotónico, ns) en que vence lo sucio más viejo;
    /// `i64::MAX` si no hay nada sucio.
    pub vence_ns: core::sync::atomic::AtomicI64,
    /// Ya hay un aviso del hilo sin atender.
    pub pedido: core::sync::atomic::AtomicBool,
    pub parar: core::sync::atomic::AtomicBool,
}

/// El árbol al que está limitada una conexión: lo que se ve por ese montaje.
/// Fuera de él la conexión tiene otra credencial, sin todos los permisos.
#[derive(Clone, Copy)]
pub struct Zona {
    pub montaje: IdMontaje,
    pub fuera: Credencial,
}

/// La credencial que vale para lo que se ve por `montaje`.
pub fn credencial_en(identidad: &Credencial, zona: Option<&Zona>, montaje: IdMontaje) -> Credencial {
    match zona {
        Some(z) if z.montaje != montaje => z.fuera,
        _ => *identidad,
    }
}

/// Un `VACIAR` sin contestar. Lo que pidió ya está en la cola de cada escritor.
pub struct Asegurando {
    pub conexion: u64,
    pub peticion: u32,
    /// El archivo, que se queda abierto mientras tanto, si falta que el formato lo
    /// asegure: se le pide cuando llega lo que ya había en la cola, y así una
    /// confirmación sirve a todos los que esperan.
    pub archivo: Option<(IdVolumen, Ubicacion)>,
    /// Hasta dónde tiene que llegar la cola de cada volumen (`CacheBloques::marca`).
    pub marcas: Vec<(IdVolumen, u64)>,
}

/// Algo que no se pudo hacer sin esperar y se repite entero después.
pub struct Aplazado {
    pub que: QueAplazado,
    pub espera: Espera,
    /// Las veces que ya se intentó.
    pub intentos: u32,
}

pub enum QueAplazado {
    Peticion { clave: u64, peticion: biblioteca::canal::Peticion },
    /// Un paquete `PAGINADOR_LEER`.
    Pagina(biblioteca::interfaz::Paquete),
    Anticipo(crate::paginas::Anticipo),
}

/// Un disco óptico que se está montando: la petición se repite con lo ya leído cada
/// vez que llega lo que faltaba. Al soltarlo se corta lo que esté leyendo.
pub struct Montando {
    pub conexion: u64,
    pub peticion: u32,
    /// Con qué se espera a su lector; el volumen llevará otro.
    pub id: IdVolumen,
    pub cache: CacheBloques,
    pub texto: String,
    pub tramo: crate::discos::Tramo,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Espera {
    /// Un pedido al lector del volumen, o de lo que se está montando.
    Lectura(IdVolumen, u64),
    /// Que lo sucio baje de su máximo.
    Sitio,
    Nada,
}

/// Quién pide y desde qué conexión.
pub struct Ctx {
    pub clave: u64,
    /// El número de la petición, para contestarla más tarde.
    pub peticion: u32,
    /// Para comprobar permisos se usa `para`, que cuenta con la zona.
    pub identidad: Credencial,
    pub zona: Option<Zona>,
    pub espacio: IdEspacio,
    pub delegar: bool,
}

impl Ctx {
    pub fn para(&self, montaje: IdMontaje) -> Credencial {
        credencial_en(&self.identidad, self.zona.as_ref(), montaje)
    }

    /// Todos los permisos, y en todas partes: lo que no es de ningún archivo
    /// (montar, configurar el servicio).
    pub fn manda(&self) -> bool {
        self.identidad.todos_los_permisos && self.zona.is_none()
    }

    /// Uno está dentro de la zona y el otro fuera. Nada pasa de un lado al otro
    /// sin copiarse: con otro nombre dentro, lo ajeno quedaría al alcance.
    pub fn cruza(&self, uno: IdMontaje, otro: IdMontaje) -> bool {
        self.zona.is_some_and(|z| (uno == z.montaje) != (otro == z.montaje))
    }
}

/// Por qué falla una petición.
#[derive(Debug)]
pub enum Fallo {
    Archivos(ErrorArchivos),
    Sistema(Error),
}

impl From<ErrorArchivos> for Fallo {
    fn from(e: ErrorArchivos) -> Fallo {
        Fallo::Archivos(e)
    }
}

impl From<Error> for Fallo {
    fn from(e: Error) -> Fallo {
        Fallo::Sistema(e)
    }
}

/// Lo que devuelve una operación: cabecera, cuerpo y manijas.
pub struct Salida {
    pub respuesta: Respuesta,
    pub cuerpo: Vec<u8>,
    pub manijas: Vec<biblioteca::Manija>,
    /// Todavía no se contesta: lo hará `Servicio::avanzar_asegurados`.
    pub aplazada: bool,
}

impl Salida {
    pub fn vacia() -> Salida {
        Salida { respuesta: Respuesta::default(), cuerpo: Vec::new(), manijas: Vec::new(), aplazada: false }
    }

    pub fn con_a(a: u64) -> Salida {
        let mut s = Salida::vacia();
        s.respuesta.a = a;
        s
    }

    pub fn con_cuerpo(cuerpo: Vec<u8>) -> Salida {
        let mut s = Salida::vacia();
        s.cuerpo = cuerpo;
        s
    }
}
