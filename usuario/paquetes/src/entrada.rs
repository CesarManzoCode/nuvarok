//! Lo que dice un archivador de cada cosa que guarda.

use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tipo {
    #[default]
    Archivo,
    Directorio,
    /// Otro nombre de `destino`, una entrada anterior.
    EnlaceDuro,
    Simbolico,
    Caracter,
    Bloque,
    Tuberia,
    Enchufe,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tiempo {
    pub segundos: i64,
    pub nanosegundos: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Entrada {
    /// Relativa y saneada (sin `..` ni `/` al principio); vacía es la raíz.
    /// Puede pasar por enlaces simbólicos: antes de crearla hay que resolverla
    /// con `rutas::resolver`.
    pub ruta: Vec<u8>,
    pub tipo: Tipo,
    /// Permisos, con setuid, setgid y el pegajoso.
    pub modo: u32,
    pub uid: u64,
    pub gid: u64,
    pub usuario: Vec<u8>,
    pub grupo: Vec<u8>,
    /// Bytes del contenido (con sus huecos).
    pub tamano: u64,
    pub modificado: Tiempo,
    /// El destino de un enlace: el del simbólico tal cual, el del duro saneado.
    pub destino: Vec<u8>,
    /// Número de un aparato.
    pub mayor: u32,
    pub menor: u32,
    /// Atributos extendidos (entre ellos `security.capability`).
    pub atributos: Vec<(Vec<u8>, Vec<u8>)>,
    /// En cpio, las entradas con el mismo (aparato, nodo) y más de un enlace
    /// son un mismo archivo; el contenido va con la última.
    pub aparato: u64,
    pub nodo: u64,
    pub enlaces: u32,
}
