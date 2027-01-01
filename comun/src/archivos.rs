//! Interfaz general de los sistemas de archivos del disco: lo que cada formato
//! (ext4, Btrfs, NTFS, FAT…) implementa sobre un volumen montado y lo que el
//! servicio `archivos` (árbol de nombres, montajes, permisos, caché de páginas
//! y escritura diferida) usa sin saber cuál formato tiene debajo.
//!
//! No reserva memoria ni depende de nada del núcleo: sirve igual dentro de un
//! programa de usuario o de una prueba. Los formatos sí pueden reservar
//! memoria por dentro; la interfaz no la exige.
//!
//! # Reparto de trabajo
//!
//! - **El formato** (quien implementa [`SistemaArchivos`]) sabe de bloques,
//!   nodos, directorios y atributos de su disco. Trabaja por *número de nodo*
//!   y por *nombre de una sola componente*. No resuelve rutas, no entiende
//!   `.` ni `..` como parte de una ruta, no sigue enlaces simbólicos, no sabe
//!   de montajes y **no comprueba permisos de usuario**: confía en que quien
//!   lo llama ya los comprobó con [`permite`] y las demás reglas de este
//!   módulo. Lo único que comprueba por su cuenta es `SoloLectura`.
//! - **El árbol de nombres** (encima) resuelve rutas, enlaces simbólicos y
//!   montajes, aplica los permisos, lleva la cuenta de nodos abiertos, la caché
//!   de páginas y la escritura diferida. Pone el dueño, el grupo y los permisos
//!   que diga el montaje cuando [`Capacidades`] dice que el formato no los
//!   tiene (NTFS y FAT).
//!
//! # Contrato de montaje (lo exponen los crates de cada formato)
//!
//! Esto no es una función de `comun`: es lo que cada crate de formato debe
//! exponer, con estos nombres y firmas, para que el árbol de nombres los use
//! de la misma manera:
//!
//! ```text
//! pub struct Volumen<B: AparatoBloques> { … }          // implementa SistemaArchivos
//!
//! pub fn reconocer<B: AparatoBloques>(aparato: &mut B) -> bool;
//! pub fn montar<B: AparatoBloques>(aparato: B, opciones: OpcionesMontaje)
//!         -> Result<Volumen<B>, ErrorArchivos>;
//! impl<B: AparatoBloques> Volumen<B> {
//!     pub fn en_aparato(self) -> B;                    // devuelve el aparato
//! }
//! ```
//!
//! - `reconocer` solo lee (superbloque, firma): no escribe, no repara, no
//!   deja nada cambiado en el aparato y tarda poco. Dice `true` solo si el
//!   aparato tiene *ese* formato; ante cualquier duda o error de lectura dice
//!   `false`. El árbol de nombres la prueba con cada formato que conoce.
//! - `montar` toma el aparato. Valida el formato y devuelve
//!   `ErrorArchivos::Corrupto` (con texto y número que expliquen qué falló)
//!   si lo que ve no es coherente, y `NoSoportado` si es un formato válido
//!   pero con características que el crate no implementa. Con
//!   `opciones.solo_lectura` no
//!   escribe nada en el aparato, ni siquiera para repetir un registro o
//!   marcar el volumen como montado. Si el aparato es de solo lectura
//!   (`AparatoBloques::solo_lectura`), el montaje es de solo lectura aunque
//!   no se haya pedido.
//! - `en_aparato` hace antes un `vaciar` y devuelve el aparato; es la forma de
//!   desmontar.
//!
//! # Convenciones de la interfaz
//!
//! - **Nombres**: bytes sueltos, sin `/` ni NUL, de 1 a [`MAX_NOMBRE`] bytes
//!   (ver [`comprobar_nombre`]). Los formatos con nombres Unicode (NTFS, FAT)
//!   los convierten a UTF-8 al entregarlos y desde UTF-8 al recibirlos.
//!   `buscar` también atiende `.` (el mismo directorio) y `..` (su padre; el
//!   de la raíz es la raíz), porque solo el formato sabe el padre de un
//!   directorio sin llevar una pila; `crear`, `enlazar`, `desenlazar`,
//!   `quitar_directorio` y `renombrar` los rechazan con `NombreInvalido`.
//! - **Mayúsculas**: si [`Capacidades::MAYUSCULAS`] no está, el formato
//!   compara los nombres sin distinguir mayúsculas de minúsculas y guarda la
//!   forma con que se creó; `YaExiste` y `buscar` se comportan en consecuencia.
//! - **Hora**: el formato no tiene reloj. El árbol de nombres le da la hora
//!   con [`SistemaArchivos::poner_hora`] antes de cada operación que
//!   modifica, y el formato la usa para los tiempos de modificación, cambio,
//!   acceso y creación que le toquen. Al leer, el acceso se actualiza solo si
//!   el formato lo soporta y el montaje no pidió `no_actualizar_acceso`.
//! - **Nodos**: un número de nodo identifica un nodo mientras exista en el
//!   volumen. Un número que no corresponde a ningún nodo vivo da
//!   `NodoInvalido`. El número de la raíz no cambia mientras el volumen está
//!   montado. Los formatos que no tienen números de nodo propios (FAT) los
//!   inventan, estables mientras el volumen esté montado.
//! - **Nodos huérfanos**: cuando `desenlazar`, `quitar_directorio` o
//!   `renombrar` dejan un nodo sin ningún enlace, el formato **no lo libera**:
//!   lo conserva aparte (datos y espacio incluidos) y lo informa en
//!   [`Desenlace`]. El árbol de nombres decide: si nadie lo tiene abierto
//!   llama enseguida a [`SistemaArchivos::liberar`]; si alguien lo tiene
//!   abierto espera al último cierre. Los formatos que no pueden conservar
//!   huérfanos no ponen [`Capacidades::BORRAR_ABIERTOS`] y el árbol de nombres
//!   no les desenlaza nodos abiertos (`Ocupado`). Los huérfanos que queden al
//!   desmontar o al caerse el sistema los recoge el formato la próxima vez que
//!   monte en lectura y escritura.
//! - **Posiciones de directorio**: números opacos que el formato define; `0`
//!   es el comienzo. Una posición devuelta por [`SistemaArchivos::leer_directorio`]
//!   sigue valiendo aunque se creen o borren entradas del directorio entre una
//!   lectura y la siguiente (no se repiten entradas que no cambiaron ni se
//!   salta ninguna que ya existía al empezar).
//! - **Errores**: toda operación devuelve [`ErrorArchivos`]; un fallo del
//!   aparato de bloques viaja como `Bloques(…)` sin perder el original. Si una
//!   operación falla, el volumen queda como antes de ella o en un estado que
//!   el formato sabe reparar al montar de nuevo; nunca a medias y a la vista.
//! - **Concurrencia**: los métodos toman `&mut self`; el árbol de nombres los
//!   serializa por volumen.

use crate::bloques::ErrorBloques;
use core::fmt;

// ---------------------------------------------------------------------------
// Constantes
// ---------------------------------------------------------------------------

/// Largo máximo de un nombre de una componente, en bytes, para cualquier
/// formato (los nombres de NTFS y FAT, de hasta 255 unidades UTF-16, caben
/// convertidos a UTF-8). Cada formato puede tener un máximo menor
/// (`InfoVolumen::nombre_maximo`).
pub const MAX_NOMBRE: usize = 1024;

/// Largo máximo del destino de un enlace simbólico, en bytes.
pub const MAX_ENLACE_SIMBOLICO: usize = 4096;

/// Cantidad máxima de grupos adicionales de una [`Credencial`].
pub const MAX_GRUPOS: usize = 32;

/// Largo máximo de la etiqueta de un volumen, en bytes (UTF-8).
pub const MAX_ETIQUETA: usize = 64;

// ---------------------------------------------------------------------------
// Tipos básicos
// ---------------------------------------------------------------------------

/// Número de un nodo (archivo, directorio…) dentro de un volumen. Solo tiene
/// sentido en el volumen que lo dio.
pub type Nodo = u64;

/// Qué es un nodo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoNodo {
    Archivo,
    Directorio,
    EnlaceSimbolico,
    /// Aparato de bloques (`Atributos::aparato` dice cuál).
    AparatoBloques,
    /// Aparato de caracteres (`Atributos::aparato` dice cuál).
    AparatoCaracteres,
    /// Tubería con nombre.
    Tuberia,
    /// Enchufe (socket) con nombre.
    Enchufe,
}

impl TipoNodo {
    /// Nombre legible, en minúsculas.
    pub fn nombre(self) -> &'static str {
        match self {
            TipoNodo::Archivo => "archivo",
            TipoNodo::Directorio => "directorio",
            TipoNodo::EnlaceSimbolico => "enlace simbólico",
            TipoNodo::AparatoBloques => "aparato de bloques",
            TipoNodo::AparatoCaracteres => "aparato de caracteres",
            TipoNodo::Tuberia => "tubería con nombre",
            TipoNodo::Enchufe => "enchufe",
        }
    }

    /// Si es un aparato (de bloques o de caracteres).
    pub fn es_aparato(self) -> bool {
        matches!(self, TipoNodo::AparatoBloques | TipoNodo::AparatoCaracteres)
    }
}

/// Número de aparato (mayor y menor) de un nodo de aparato.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Aparato {
    pub mayor: u32,
    pub menor: u32,
}

/// Permisos de un nodo: los nueve bits de lectura, escritura y ejecución de
/// dueño, grupo y otros, más fijar usuario, fijar grupo y pegajoso. Tienen los
/// mismos valores que el modo clásico (`0o7777`), de modo que los formatos
/// que lo guardan así lo copian tal cual.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Permisos(pub u16);

impl Permisos {
    pub const LEER_DUENO: Permisos = Permisos(0o400);
    pub const ESCRIBIR_DUENO: Permisos = Permisos(0o200);
    pub const EJECUTAR_DUENO: Permisos = Permisos(0o100);
    pub const LEER_GRUPO: Permisos = Permisos(0o040);
    pub const ESCRIBIR_GRUPO: Permisos = Permisos(0o020);
    pub const EJECUTAR_GRUPO: Permisos = Permisos(0o010);
    pub const LEER_OTROS: Permisos = Permisos(0o004);
    pub const ESCRIBIR_OTROS: Permisos = Permisos(0o002);
    pub const EJECUTAR_OTROS: Permisos = Permisos(0o001);
    /// Al ejecutar el archivo, el programa corre con el usuario del dueño.
    pub const FIJAR_USUARIO: Permisos = Permisos(0o4000);
    /// Al ejecutar el archivo, el programa corre con el grupo del archivo; en
    /// un directorio, lo que se cree dentro hereda el grupo del directorio.
    pub const FIJAR_GRUPO: Permisos = Permisos(0o2000);
    /// En un directorio, solo el dueño del nodo o del directorio puede
    /// borrar o renombrar lo que hay dentro (ver [`puede_quitar_entrada`]).
    pub const PEGAJOSO: Permisos = Permisos(0o1000);
    /// Los doce bits.
    pub const TODOS: Permisos = Permisos(0o7777);
    /// Los nueve bits de lectura, escritura y ejecución.
    pub const RWX: Permisos = Permisos(0o777);
    /// Ningún bit.
    pub const NINGUNO: Permisos = Permisos(0);

    /// Permisos con solo los bits válidos de `bits`.
    pub const fn desde_bits(bits: u16) -> Permisos {
        Permisos(bits & 0o7777)
    }

    pub const fn bits(self) -> u16 {
        self.0
    }

    /// Si están puestos todos los bits de `otros`.
    pub const fn contiene(self, otros: Permisos) -> bool {
        self.0 & otros.0 == otros.0
    }

    /// Si está puesto alguno de los bits de `otros`.
    pub const fn alguno(self, otros: Permisos) -> bool {
        self.0 & otros.0 != 0
    }

    pub const fn con(self, otros: Permisos) -> Permisos {
        Permisos(self.0 | otros.0)
    }

    pub const fn sin(self, otros: Permisos) -> Permisos {
        Permisos(self.0 & !otros.0)
    }

    /// Si algún bit de ejecución (dueño, grupo u otros) está puesto.
    pub const fn alguno_ejecutable(self) -> bool {
        self.0 & 0o111 != 0
    }

    /// Los tres bits `rwx` que aplican a la clase dada.
    pub const fn de_clase(self, clase: Clase) -> Acceso {
        let desplazamiento = match clase {
            Clase::Dueno => 6,
            Clase::Grupo => 3,
            Clase::Otros => 0,
        };
        Acceso(((self.0 >> desplazamiento) & 0o7) as u8)
    }
}

/// A quién se aplican los bits de permisos de un nodo: al dueño, a los del
/// grupo (que no son el dueño) o a todos los demás.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    Dueno,
    Grupo,
    Otros,
}

/// Instante: segundos y nanosegundos desde 1970-01-01 00:00:00 UTC. Los
/// segundos pueden ser negativos (antes de 1970); los nanosegundos son
/// siempre de 0 a 999 999 999 y se suman hacia adelante (`-1 s + 500 ms` es
/// `segundos = -1, nanosegundos = 500_000_000`). Los formatos con menos
/// resolución (FAT, dos segundos; NTFS, cien nanosegundos) redondean al
/// guardar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Tiempo {
    pub segundos: i64,
    pub nanosegundos: u32,
}

impl Tiempo {
    pub const ORIGEN: Tiempo = Tiempo { segundos: 0, nanosegundos: 0 };

    pub const fn nuevo(segundos: i64, nanosegundos: u32) -> Tiempo {
        Tiempo { segundos, nanosegundos }
    }

    /// Si los nanosegundos están en rango.
    pub const fn es_valido(self) -> bool {
        self.nanosegundos < 1_000_000_000
    }

    /// Instante a `segundos` en punto.
    pub const fn de_segundos(segundos: i64) -> Tiempo {
        Tiempo { segundos, nanosegundos: 0 }
    }
}

/// Los atributos de un nodo, tal como los entrega el formato.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Atributos {
    pub nodo: Nodo,
    pub tipo: TipoNodo,
    pub permisos: Permisos,
    /// Usuario dueño. En formatos sin dueños, `0`.
    pub dueno: u32,
    /// Grupo del nodo. En formatos sin grupos, `0`.
    pub grupo: u32,
    /// Tamaño en bytes. De un enlace simbólico, el largo de su destino; de un
    /// directorio, lo que diga el formato (no se debe interpretar).
    pub tamano: u64,
    /// Cantidad de enlaces duros (nombres) del nodo; al menos 1 mientras tenga
    /// nombre.
    pub enlaces: u32,
    /// Espacio ocupado en el volumen, en bloques de 512 bytes (como `st_blocks`).
    pub bloques: u64,
    /// Aparato, si el nodo es un aparato.
    pub aparato: Option<Aparato>,
    pub acceso: Tiempo,
    pub modificacion: Tiempo,
    /// Último cambio del nodo (atributos o contenido).
    pub cambio: Tiempo,
    /// Creación. Si el formato no la guarda (`Capacidades::TIEMPO_CREACION`
    /// ausente), igual a `cambio`.
    pub creacion: Tiempo,
}

/// Cambios pedidos a los atributos de un nodo; lo que es `None` no se toca.
/// El formato aplica todos o ninguno. Los campos que el formato no puede
/// guardar (por ejemplo `dueno` en FAT) se ignoran sin error si el valor
/// coincide con lo que el formato presenta, y dan `NoSoportado` si no.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Cambios {
    pub permisos: Option<Permisos>,
    pub dueno: Option<u32>,
    pub grupo: Option<u32>,
    /// Nuevo tamaño (equivale a `truncar`); solo en archivos.
    pub tamano: Option<u64>,
    pub acceso: Option<Tiempo>,
    pub modificacion: Option<Tiempo>,
    pub cambio: Option<Tiempo>,
    pub creacion: Option<Tiempo>,
}

impl Cambios {
    /// Ningún cambio.
    pub const NINGUNO: Cambios = Cambios {
        permisos: None,
        dueno: None,
        grupo: None,
        tamano: None,
        acceso: None,
        modificacion: None,
        cambio: None,
        creacion: None,
    };

    /// Si no pide nada.
    pub fn es_vacio(&self) -> bool {
        *self == Cambios::NINGUNO
    }
}

/// Una entrada de un directorio, tal como la entrega `leer_directorio`. El
/// nombre solo vale durante la llamada a la función que la recibe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntradaDirectorio<'a> {
    pub nodo: Nodo,
    pub tipo: TipoNodo,
    pub nombre: &'a [u8],
}

/// Etiqueta de un volumen: hasta [`MAX_ETIQUETA`] bytes UTF-8, sin memoria
/// dinámica.
#[derive(Clone, Copy)]
pub struct Etiqueta {
    bytes: [u8; MAX_ETIQUETA],
    largo: u8,
}

impl Etiqueta {
    pub const VACIA: Etiqueta = Etiqueta { bytes: [0; MAX_ETIQUETA], largo: 0 };

    /// Una etiqueta con `bytes`; lo que pase de [`MAX_ETIQUETA`] se corta en
    /// un límite de carácter UTF-8 si es posible.
    pub fn nueva(bytes: &[u8]) -> Etiqueta {
        let mut largo = bytes.len().min(MAX_ETIQUETA);
        // No cortar a la mitad de un carácter UTF-8 multibyte.
        if largo < bytes.len() {
            while largo > 0 && (bytes[largo] & 0xC0) == 0x80 {
                largo -= 1;
            }
        }
        let mut e = Etiqueta::VACIA;
        e.bytes[..largo].copy_from_slice(&bytes[..largo]);
        e.largo = largo as u8;
        e
    }

    pub fn como_bytes(&self) -> &[u8] {
        &self.bytes[..self.largo as usize]
    }

    /// Como texto, si es UTF-8 válido.
    pub fn como_texto(&self) -> Option<&str> {
        core::str::from_utf8(self.como_bytes()).ok()
    }

    pub fn es_vacia(&self) -> bool {
        self.largo == 0
    }
}

impl PartialEq for Etiqueta {
    fn eq(&self, otra: &Etiqueta) -> bool {
        self.como_bytes() == otra.como_bytes()
    }
}

impl Eq for Etiqueta {}

impl fmt::Debug for Etiqueta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.como_texto() {
            Some(t) => write!(f, "{:?}", t),
            None => write!(f, "{:?}", self.como_bytes()),
        }
    }
}

/// Información de un volumen montado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoVolumen {
    /// Nombre del formato: «ext4», «btrfs», «ntfs», «fat32»…
    pub formato: &'static str,
    /// Tamaño de bloque (unidad de asignación) en bytes.
    pub tamano_bloque: u32,
    pub bloques_totales: u64,
    /// Bloques libres.
    pub bloques_libres: u64,
    /// Bloques libres para quien no tiene todos los permisos (los formatos
    /// que reservan espacio, como ext4, lo dicen; si no, igual a
    /// `bloques_libres`).
    pub bloques_disponibles: u64,
    /// Nodos totales; `0` si el formato no tiene una cantidad fija ni
    /// estimable.
    pub nodos_totales: u64,
    pub nodos_libres: u64,
    /// Largo máximo de un nombre de una componente en este formato, en bytes
    /// (a lo sumo [`MAX_NOMBRE`]).
    pub nombre_maximo: u32,
    /// Tamaño máximo de un archivo en este formato.
    pub tamano_maximo_archivo: u64,
    /// Si el montaje es de solo lectura.
    pub solo_lectura: bool,
    /// Identificador único del volumen (UUID, número de serie), si tiene.
    pub identificador: Option<[u8; 16]>,
    /// Etiqueta del volumen, si tiene.
    pub etiqueta: Option<Etiqueta>,
}

/// Opciones de montaje, iguales para todos los formatos.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct OpcionesMontaje {
    /// Montar sin escribir nada en el aparato; las operaciones que modifican
    /// devuelven `SoloLectura`.
    pub solo_lectura: bool,
    /// No actualizar el tiempo de acceso al leer.
    pub no_actualizar_acceso: bool,
    /// En un disco grabado en varias sesiones, el primer bloque de la última, que
    /// es la que dice qué hay en todo el disco. 0 en lo demás.
    pub sesion: u32,
}

impl OpcionesMontaje {
    /// Lectura y escritura, con acceso actualizado.
    pub const LECTURA_ESCRITURA: OpcionesMontaje = OpcionesMontaje { solo_lectura: false, no_actualizar_acceso: false, sesion: 0 };
    /// Solo lectura.
    pub const SOLO_LECTURA: OpcionesMontaje = OpcionesMontaje { solo_lectura: true, no_actualizar_acceso: false, sesion: 0 };
}

/// Lo que un formato soporta, para que el árbol de nombres se adapte. Es un
/// conjunto de banderas.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Capacidades(pub u32);

impl Capacidades {
    /// Enlaces duros (`enlazar`); si falta, `enlazar` da `NoSoportado`.
    pub const ENLACES_DUROS: Capacidades = Capacidades(1 << 0);
    /// Enlaces simbólicos (`crear_simbolico`).
    pub const ENLACES_SIMBOLICOS: Capacidades = Capacidades(1 << 1);
    /// Los bits de permisos de Unix se guardan y se devuelven. Si falta, el
    /// árbol de nombres pone los permisos que diga el montaje, y `cambiar_atributos`
    /// de permisos da `NoSoportado`.
    pub const PERMISOS: Capacidades = Capacidades(1 << 2);
    /// Dueño y grupo se guardan y se devuelven. Si falta, el árbol de nombres
    /// pone los que diga el montaje.
    pub const DUENOS: Capacidades = Capacidades(1 << 3);
    /// Los nombres distinguen mayúsculas de minúsculas.
    pub const MAYUSCULAS: Capacidades = Capacidades(1 << 4);
    /// Se guarda el tiempo de creación.
    pub const TIEMPO_CREACION: Capacidades = Capacidades(1 << 5);
    /// Se guarda el tiempo de acceso.
    pub const TIEMPO_ACCESO: Capacidades = Capacidades(1 << 6);
    /// Los tiempos tienen resolución de nanosegundos (o de cien nanosegundos
    /// o de milisegundos, según el formato: el redondeo es del formato).
    pub const TIEMPOS_FINOS: Capacidades = Capacidades(1 << 7);
    /// Nodos de aparato (`crear` con aparatos).
    pub const APARATOS: Capacidades = Capacidades(1 << 8);
    /// Tuberías con nombre.
    pub const TUBERIAS: Capacidades = Capacidades(1 << 9);
    /// Enchufes con nombre.
    pub const ENCHUFES: Capacidades = Capacidades(1 << 10);
    /// Se pueden desenlazar nodos que siguen abiertos (el formato conserva los
    /// huérfanos hasta `liberar`). Si falta, el árbol de nombres no desenlaza
    /// ni reemplaza nodos abiertos.
    pub const BORRAR_ABIERTOS: Capacidades = Capacidades(1 << 11);
    /// Los archivos pueden tener huecos (partes sin asignar que leen ceros).
    pub const HUECOS: Capacidades = Capacidades(1 << 12);
    /// `renombrar` reemplaza el destino de forma atómica.
    pub const RENOMBRAR_ATOMICO: Capacidades = Capacidades(1 << 13);
    /// El formato guarda los nombres tal cual los recibió (preserva
    /// mayúsculas) además de comparar con la regla de `MAYUSCULAS`.
    pub const PRESERVA_MAYUSCULAS: Capacidades = Capacidades(1 << 14);
    /// Bit de fijar usuario, fijar grupo y pegajoso se guardan (además de los
    /// nueve de `rwx`).
    pub const BITS_ESPECIALES: Capacidades = Capacidades(1 << 15);
    /// El formato lleva un registro (journal / copia en escritura) y una caída
    /// deja el volumen consistente sin reparación larga.
    pub const REGISTRO: Capacidades = Capacidades(1 << 16);
    /// Un huérfano conservado puede volver a tener nombre con `enlazar` (lo
    /// que hace falta para crear un archivo sin nombre y dárselo después).
    pub const REVIVIR_HUERFANOS: Capacidades = Capacidades(1 << 17);

    pub const NINGUNA: Capacidades = Capacidades(0);

    /// Si están todas las de `otras`.
    pub const fn contiene(self, otras: Capacidades) -> bool {
        self.0 & otras.0 == otras.0
    }

    pub const fn con(self, otras: Capacidades) -> Capacidades {
        Capacidades(self.0 | otras.0)
    }

    pub const fn sin(self, otras: Capacidades) -> Capacidades {
        Capacidades(self.0 & !otras.0)
    }
}

impl core::ops::BitOr for Capacidades {
    type Output = Capacidades;
    fn bitor(self, otras: Capacidades) -> Capacidades {
        self.con(otras)
    }
}

impl fmt::Debug for Capacidades {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const NOMBRES: [(Capacidades, &str); 18] = [
            (Capacidades::ENLACES_DUROS, "enlaces-duros"),
            (Capacidades::ENLACES_SIMBOLICOS, "enlaces-simbólicos"),
            (Capacidades::PERMISOS, "permisos"),
            (Capacidades::DUENOS, "dueños"),
            (Capacidades::MAYUSCULAS, "mayúsculas"),
            (Capacidades::TIEMPO_CREACION, "creación"),
            (Capacidades::TIEMPO_ACCESO, "acceso"),
            (Capacidades::TIEMPOS_FINOS, "tiempos-finos"),
            (Capacidades::APARATOS, "aparatos"),
            (Capacidades::TUBERIAS, "tuberías"),
            (Capacidades::ENCHUFES, "enchufes"),
            (Capacidades::BORRAR_ABIERTOS, "borrar-abiertos"),
            (Capacidades::HUECOS, "huecos"),
            (Capacidades::RENOMBRAR_ATOMICO, "renombrar-atómico"),
            (Capacidades::PRESERVA_MAYUSCULAS, "preserva-mayúsculas"),
            (Capacidades::BITS_ESPECIALES, "bits-especiales"),
            (Capacidades::REGISTRO, "registro"),
            (Capacidades::REVIVIR_HUERFANOS, "revivir-huérfanos"),
        ];
        let mut primera = true;
        write!(f, "{{")?;
        for (c, n) in NOMBRES {
            if self.contiene(c) {
                if !primera {
                    write!(f, ", ")?;
                }
                write!(f, "{}", n)?;
                primera = false;
            }
        }
        write!(f, "}}")
    }
}

// ---------------------------------------------------------------------------
// Errores
// ---------------------------------------------------------------------------

/// Por qué falló una operación de un sistema de archivos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorArchivos {
    /// El nombre no existe en el directorio.
    NoExiste,
    /// El nombre ya existe.
    YaExiste,
    /// Se esperaba un directorio y el nodo es de otro tipo.
    NoEsDirectorio,
    /// Se esperaba algo que no sea directorio y el nodo lo es.
    EsDirectorio,
    /// Se quiso quitar o reemplazar un directorio que tiene entradas.
    DirectorioNoVacio,
    /// El usuario no tiene permiso (lo devuelve el árbol de nombres al aplicar
    /// las reglas de permisos; un formato lo usa solo si su medio lo exige).
    SinPermiso,
    /// Lo pedido está reservado al dueño del nodo o a quien tiene todos los
    /// permisos: los bits del nodo no lo pueden dar (cambiar dueño, permisos o
    /// una hora cualquiera, quitar lo ajeno de un directorio pegajoso…).
    NoPermitido,
    /// El montaje es de solo lectura.
    SoloLectura,
    /// No quedan bloques libres.
    SinEspacio,
    /// Lo pedido haría pasar el límite de una cuota del volumen: `grupo` dice
    /// cuál (como lo numere el formato; en Btrfs, el id del grupo de cuota con
    /// su nivel en los 16 bits altos).
    CuotaExcedida { grupo: u64 },
    /// No quedan nodos libres.
    SinNodos,
    /// El nombre pasa del máximo del formato.
    NombreLargo,
    /// El nombre es inválido (vacío, con `/` o NUL, `.` o `..` donde no se
    /// permite, o con caracteres que el formato no puede guardar).
    NombreInvalido,
    /// Se llegó al máximo de enlaces duros de un nodo, o de subdirectorios de
    /// un directorio.
    DemasiadosEnlaces,
    /// El archivo pasaría del tamaño máximo del formato.
    ArchivoGrande,
    /// El nodo está en uso y la operación no se puede hacer ahora (por ejemplo,
    /// desenlazar un nodo abierto en un formato sin `BORRAR_ABIERTOS`).
    Ocupado,
    /// La operación cruzaría de un volumen a otro (renombrar o enlazar).
    CruceDeVolumenes,
    /// El formato no soporta la operación o lo pedido.
    NoSoportado,
    /// El número de nodo no corresponde a ningún nodo vivo.
    NodoInvalido,
    /// Argumento fuera de lo que la operación acepta (por ejemplo, leer como
    /// enlace simbólico algo que no lo es, o renombrar un directorio dentro de
    /// sí mismo).
    ArgumentoInvalido,
    /// El destino de un enlace simbólico pasa de [`MAX_ENLACE_SIMBOLICO`] o del
    /// máximo del formato.
    EnlaceLargo,
    /// Demasiados enlaces simbólicos seguidos al resolver una ruta (lo usa el
    /// árbol de nombres).
    DemasiadosSimbolicos,
    /// No hay memoria para la operación.
    SinMemoria,
    /// El volumen está dañado: `texto` dice qué se encontró mal y `numero` lo
    /// explica (un nodo, un bloque, un valor leído…).
    Corrupto { texto: &'static str, numero: u64 },
    /// Falló el aparato de bloques.
    Bloques(ErrorBloques),
    /// La conexión con el servicio fue revocada por quien la creó (o por un
    /// ascendiente suyo): sus archivos abiertos y mapeos están cerrados y
    /// ninguna operación por ella vuelve a valer.
    Revocada,
}

impl ErrorArchivos {
    /// Nombre legible del error, sin detalles.
    pub fn nombre(&self) -> &'static str {
        match self {
            ErrorArchivos::NoExiste => "no existe",
            ErrorArchivos::YaExiste => "ya existe",
            ErrorArchivos::NoEsDirectorio => "no es un directorio",
            ErrorArchivos::EsDirectorio => "es un directorio",
            ErrorArchivos::DirectorioNoVacio => "el directorio no está vacío",
            ErrorArchivos::SinPermiso => "sin permiso",
            ErrorArchivos::NoPermitido => "reservado al dueño o a quien tiene todos los permisos",
            ErrorArchivos::SoloLectura => "volumen de solo lectura",
            ErrorArchivos::SinEspacio => "sin espacio en el volumen",
            ErrorArchivos::CuotaExcedida { .. } => "se pasaría el límite de una cuota del volumen",
            ErrorArchivos::SinNodos => "sin nodos libres en el volumen",
            ErrorArchivos::NombreLargo => "nombre demasiado largo",
            ErrorArchivos::NombreInvalido => "nombre inválido",
            ErrorArchivos::DemasiadosEnlaces => "demasiados enlaces",
            ErrorArchivos::ArchivoGrande => "archivo demasiado grande",
            ErrorArchivos::Ocupado => "ocupado",
            ErrorArchivos::CruceDeVolumenes => "cruza de un volumen a otro",
            ErrorArchivos::NoSoportado => "no soportado por este formato",
            ErrorArchivos::NodoInvalido => "número de nodo inválido",
            ErrorArchivos::ArgumentoInvalido => "argumento inválido",
            ErrorArchivos::EnlaceLargo => "destino del enlace simbólico demasiado largo",
            ErrorArchivos::DemasiadosSimbolicos => "demasiados enlaces simbólicos seguidos",
            ErrorArchivos::SinMemoria => "sin memoria",
            ErrorArchivos::Corrupto { .. } => "volumen dañado",
            ErrorArchivos::Bloques(_) => "falló el aparato de bloques",
            ErrorArchivos::Revocada => "conexión revocada por quien la creó (o por un ascendiente suyo): ya no sirve para ninguna operación",
        }
    }
}

impl From<ErrorBloques> for ErrorArchivos {
    fn from(e: ErrorBloques) -> ErrorArchivos {
        ErrorArchivos::Bloques(e)
    }
}

impl fmt::Display for ErrorArchivos {
    /// El nombre y, si los hay, todos los detalles (D-035).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErrorArchivos::Corrupto { texto, numero } => {
                write!(f, "{}: {} ({} = {:#x})", self.nombre(), texto, numero, numero)
            }
            ErrorArchivos::Bloques(e) => write!(f, "{}: {:?}", self.nombre(), e),
            ErrorArchivos::CuotaExcedida { grupo } => write!(f, "{} (grupo {} = {:#x})", self.nombre(), grupo, grupo),
            _ => f.write_str(self.nombre()),
        }
    }
}

// ---------------------------------------------------------------------------
// Credenciales y permisos de archivos
// ---------------------------------------------------------------------------

/// Quién pide una operación sobre archivos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Credencial {
    /// Usuario.
    pub usuario: u32,
    /// Grupo principal.
    pub grupo: u32,
    /// Grupos adicionales; valen los primeros `cantidad_grupos`.
    pub grupos: [u32; MAX_GRUPOS],
    pub cantidad_grupos: usize,
    /// Marca de la credencial con todos los permisos sobre archivos: la del
    /// dueño de la máquina. No depende del número de usuario.
    pub todos_los_permisos: bool,
}

impl Credencial {
    /// Una credencial común, sin grupos adicionales ni permisos especiales.
    pub const fn nueva(usuario: u32, grupo: u32) -> Credencial {
        Credencial { usuario, grupo, grupos: [0; MAX_GRUPOS], cantidad_grupos: 0, todos_los_permisos: false }
    }

    /// La credencial del dueño de la máquina: todos los permisos sobre archivos.
    pub const fn dueno_de_la_maquina(usuario: u32, grupo: u32) -> Credencial {
        Credencial { usuario, grupo, grupos: [0; MAX_GRUPOS], cantidad_grupos: 0, todos_los_permisos: true }
    }

    /// Agrega un grupo adicional; devuelve `false` si ya no caben.
    pub fn agregar_grupo(&mut self, grupo: u32) -> bool {
        if self.cantidad_grupos >= MAX_GRUPOS {
            return false;
        }
        self.grupos[self.cantidad_grupos] = grupo;
        self.cantidad_grupos += 1;
        true
    }

    /// Los grupos adicionales.
    pub fn grupos_adicionales(&self) -> &[u32] {
        &self.grupos[..self.cantidad_grupos.min(MAX_GRUPOS)]
    }

    /// Si pertenece al grupo (principal o adicional).
    pub fn es_miembro(&self, grupo: u32) -> bool {
        self.grupo == grupo || self.grupos_adicionales().contains(&grupo)
    }
}

/// Qué se quiere hacer con un nodo: bits `rwx` (en un directorio, el de
/// ejecutar es «buscar»: poder resolver nombres dentro de él).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Acceso(pub u8);

impl Acceso {
    pub const NADA: Acceso = Acceso(0);
    pub const LEER: Acceso = Acceso(0o4);
    pub const ESCRIBIR: Acceso = Acceso(0o2);
    /// Ejecutar un archivo o buscar en un directorio.
    pub const EJECUTAR: Acceso = Acceso(0o1);

    pub const fn contiene(self, otro: Acceso) -> bool {
        self.0 & otro.0 == otro.0
    }

    pub const fn con(self, otro: Acceso) -> Acceso {
        Acceso(self.0 | otro.0)
    }
}

impl core::ops::BitOr for Acceso {
    type Output = Acceso;
    fn bitor(self, otro: Acceso) -> Acceso {
        self.con(otro)
    }
}

/// A qué clase de permisos de un nodo corresponde la credencial: la del dueño
/// si el usuario es el dueño; si no, la del grupo si pertenece al grupo del
/// nodo; si no, la de otros. Solo se mira una clase (la primera que aplica),
/// como en Unix: un dueño sin permiso de lectura no lee aunque el grupo pueda.
pub fn clase_de(atributos: &Atributos, credencial: &Credencial) -> Clase {
    if credencial.usuario == atributos.dueno {
        Clase::Dueno
    } else if credencial.es_miembro(atributos.grupo) {
        Clase::Grupo
    } else {
        Clase::Otros
    }
}

/// La regla general de acceso a un nodo: dueño, grupo y otros.
///
/// - La credencial con `todos_los_permisos` pasa todo, **salvo ejecutar un
///   nodo que no es directorio y no tiene ningún bit de ejecución** (dueño,
///   grupo u otros): eso no se puede ejecutar ni siquiera con todos los
///   permisos. Buscar en un directorio sí pasa siempre.
/// - Cualquier otra credencial se compara con la clase que le toca
///   ([`clase_de`]): deben estar puestos todos los bits pedidos.
/// - Pedir [`Acceso::NADA`] siempre se permite.
///
/// El formato no llama esto; lo llama el árbol de nombres antes de cada
/// operación (leer, escribir, buscar en cada directorio de una ruta, crear o
/// borrar en un directorio…). Para borrar y renombrar, ver además
/// [`puede_quitar_entrada`].
pub fn permite(atributos: &Atributos, credencial: &Credencial, acceso: Acceso) -> bool {
    if acceso == Acceso::NADA {
        return true;
    }
    if credencial.todos_los_permisos {
        if acceso.contiene(Acceso::EJECUTAR)
            && atributos.tipo != TipoNodo::Directorio
            && !atributos.permisos.alguno_ejecutable()
        {
            return false;
        }
        return true;
    }
    let clase = clase_de(atributos, credencial);
    atributos.permisos.de_clase(clase).contiene(acceso)
}

/// Quién puede cambiar los permisos de un nodo: su dueño, o la credencial con
/// todos los permisos.
pub fn puede_cambiar_permisos(atributos: &Atributos, credencial: &Credencial) -> bool {
    credencial.todos_los_permisos || credencial.usuario == atributos.dueno
}

/// Los permisos que de verdad quedan al pedir `pedidos` sobre un nodo: si
/// quien cambia no tiene todos los permisos y no pertenece al grupo del nodo,
/// se quita el bit de fijar grupo (no se puede dejar un archivo que corra con
/// un grupo que no es suyo). Úsela después de [`puede_cambiar_permisos`].
pub fn permisos_al_cambiar(atributos: &Atributos, credencial: &Credencial, pedidos: Permisos) -> Permisos {
    let pedidos = Permisos::desde_bits(pedidos.0);
    if !credencial.todos_los_permisos && !credencial.es_miembro(atributos.grupo) {
        pedidos.sin(Permisos::FIJAR_GRUPO)
    } else {
        pedidos
    }
}

/// Quién puede cambiar el dueño y el grupo de un nodo, y a qué:
/// - Cambiar el **dueño** (`nuevo_dueno` distinto del actual): solo la
///   credencial con todos los permisos.
/// - Cambiar el **grupo** (`nuevo_grupo` distinto del actual): la credencial
///   con todos los permisos, o el dueño si es miembro del grupo nuevo.
/// - Dejar el mismo valor, o `None`, siempre se permite a quien es dueño o
///   tiene todos los permisos; a otro no (es un cambio de atributos de todos
///   modos: use [`puede_cambiar_permisos`] como base).
pub fn puede_cambiar_dueno(
    atributos: &Atributos,
    credencial: &Credencial,
    nuevo_dueno: Option<u32>,
    nuevo_grupo: Option<u32>,
) -> bool {
    if credencial.todos_los_permisos {
        return true;
    }
    if credencial.usuario != atributos.dueno {
        return false;
    }
    if let Some(d) = nuevo_dueno {
        if d != atributos.dueno {
            return false;
        }
    }
    if let Some(g) = nuevo_grupo {
        if g != atributos.grupo && !credencial.es_miembro(g) {
            return false;
        }
    }
    true
}

/// Los permisos que quedan tras cambiar el dueño o el grupo de un nodo que
/// no es directorio: quien no tiene todos los permisos hace perder los bits
/// de fijar usuario y fijar grupo (un archivo no debe conservar privilegios
/// al cambiar de manos). En un directorio el bit de fijar grupo significa otra
/// cosa y se conserva.
pub fn permisos_al_cambiar_dueno(atributos: &Atributos, credencial: &Credencial) -> Permisos {
    if credencial.todos_los_permisos || atributos.tipo == TipoNodo::Directorio {
        return atributos.permisos;
    }
    atributos.permisos.sin(Permisos::FIJAR_USUARIO).sin(Permisos::FIJAR_GRUPO)
}

/// Quién puede cambiar los tiempos de un nodo.
/// - A un valor cualquiera (`a_ahora = false`): el dueño o la credencial con
///   todos los permisos.
/// - A la hora actual (`a_ahora = true`, como «tocar»): además, quien puede
///   escribir el nodo según [`permite`].
pub fn puede_cambiar_tiempos(atributos: &Atributos, credencial: &Credencial, a_ahora: bool) -> bool {
    if credencial.todos_los_permisos || credencial.usuario == atributos.dueno {
        return true;
    }
    a_ahora && permite(atributos, credencial, Acceso::ESCRIBIR)
}

/// Comprueba de una vez todos los cambios de atributos de `cambios` para
/// `credencial` con las reglas de arriba. Si alguno no se puede devuelve
/// `NoPermitido`, o `SinPermiso` si lo que falta es poder escribir (el tamaño y
/// los tiempos a la hora actual). `tiempos_a_ahora` dice si los tiempos pedidos son «ahora». Un
/// cambio de tamaño exige poder escribir ([`Acceso::ESCRIBIR`]); cada
/// campo de dueño, grupo, permisos y tiempos, su regla. No aplica los cambios
/// ni toca los permisos que deben limpiarse (para eso, [`permisos_al_cambiar`]
/// y [`permisos_al_cambiar_dueno`]).
pub fn comprobar_cambios(
    atributos: &Atributos,
    credencial: &Credencial,
    cambios: &Cambios,
    tiempos_a_ahora: bool,
) -> Result<(), ErrorArchivos> {
    if cambios.permisos.is_some() && !puede_cambiar_permisos(atributos, credencial) {
        return Err(ErrorArchivos::NoPermitido);
    }
    if (cambios.dueno.is_some() || cambios.grupo.is_some())
        && !puede_cambiar_dueno(atributos, credencial, cambios.dueno, cambios.grupo)
    {
        return Err(ErrorArchivos::NoPermitido);
    }
    if cambios.tamano.is_some() && !permite(atributos, credencial, Acceso::ESCRIBIR) {
        return Err(ErrorArchivos::SinPermiso);
    }
    let pide_tiempos =
        cambios.acceso.is_some() || cambios.modificacion.is_some() || cambios.cambio.is_some() || cambios.creacion.is_some();
    if pide_tiempos && !puede_cambiar_tiempos(atributos, credencial, tiempos_a_ahora) {
        return Err(if tiempos_a_ahora { ErrorArchivos::SinPermiso } else { ErrorArchivos::NoPermitido });
    }
    Ok(())
}

/// Quién puede quitar una entrada de un directorio (`desenlazar`,
/// `quitar_directorio`) o sacarla de él al renombrar, y quién puede reemplazar
/// una entrada existente como destino de `renombrar`.
///
/// - Hace falta poder escribir y buscar en el directorio
///   ([`Acceso::ESCRIBIR`] y [`Acceso::EJECUTAR`] según [`permite`]).
/// - Si el directorio tiene el bit [`Permisos::PEGAJOSO`], además hace falta
///   ser dueño del nodo que se quita, dueño del directorio, o tener todos los
///   permisos. Sin el bit pegajoso, el dueño del nodo no importa.
///
/// `directorio` son los atributos del directorio que contiene la entrada y
/// `objetivo` los del nodo al que apunta. Para `renombrar` se llama una vez
/// por cada directorio del que sale o en el que se reemplaza una entrada
/// (origen, y destino si existe); para un directorio que se mueve a otro
/// padre, además hace falta poder escribir el directorio movido (para
/// cambiar su `..`).
pub fn puede_quitar_entrada(directorio: &Atributos, objetivo: &Atributos, credencial: &Credencial) -> bool {
    comprobar_quitar_entrada(directorio, objetivo, credencial).is_ok()
}

/// La regla de [`puede_quitar_entrada`], con su motivo: `SinPermiso` si no se
/// puede escribir el directorio, `NoPermitido` si lo impide el bit pegajoso.
pub fn comprobar_quitar_entrada(
    directorio: &Atributos,
    objetivo: &Atributos,
    credencial: &Credencial,
) -> Result<(), ErrorArchivos> {
    if !permite(directorio, credencial, Acceso::ESCRIBIR | Acceso::EJECUTAR) {
        return Err(ErrorArchivos::SinPermiso);
    }
    if !directorio.permisos.contiene(Permisos::PEGAJOSO)
        || credencial.todos_los_permisos
        || credencial.usuario == objetivo.dueno
        || credencial.usuario == directorio.dueno
    {
        return Ok(());
    }
    Err(ErrorArchivos::NoPermitido)
}

/// Quién puede crear una entrada nueva en un directorio (`crear`,
/// `crear_simbolico`, `enlazar`, y el destino de `renombrar` si no existe):
/// escribir y buscar en el directorio.
pub fn puede_crear_entrada(directorio: &Atributos, credencial: &Credencial) -> bool {
    permite(directorio, credencial, Acceso::ESCRIBIR | Acceso::EJECUTAR)
}

/// Quién puede darle otro nombre a un nodo que ya existe (`enlazar`): su dueño,
/// o quien puede leerlo y escribirlo si es un archivo que no corre con la
/// identidad de otro. Así nadie deja al alcance de otro lo que no es suyo.
pub fn puede_enlazar(atributos: &Atributos, credencial: &Credencial) -> bool {
    credencial.todos_los_permisos
        || credencial.usuario == atributos.dueno
        || atributos.tipo == TipoNodo::Archivo
            && !atributos.permisos.contiene(Permisos::FIJAR_USUARIO)
            && !atributos.permisos.contiene(Permisos::FIJAR_GRUPO)
            && permite(atributos, credencial, Acceso::LEER | Acceso::ESCRIBIR)
}

/// Dueño, grupo y permisos con que debe crearse un nodo nuevo dentro de
/// `directorio` para `credencial` con los permisos pedidos `pedidos` (ya
/// recortados por la máscara de creación de quien llama): el dueño es el
/// usuario; el grupo es el del directorio si este tiene [`Permisos::FIJAR_GRUPO`]
/// y si no, el grupo principal del usuario; un directorio nuevo hereda además
/// el bit de fijar grupo del directorio padre. Devuelve `(dueno, grupo,
/// permisos)`.
pub fn propiedad_de_nodo_nuevo(
    directorio: &Atributos,
    credencial: &Credencial,
    tipo: TipoNodo,
    pedidos: Permisos,
) -> (u32, u32, Permisos) {
    let hereda_grupo = directorio.permisos.contiene(Permisos::FIJAR_GRUPO);
    let grupo = if hereda_grupo { directorio.grupo } else { credencial.grupo };
    let mut permisos = Permisos::desde_bits(pedidos.0);
    if hereda_grupo && tipo == TipoNodo::Directorio {
        permisos = permisos.con(Permisos::FIJAR_GRUPO);
    }
    (credencial.usuario, grupo, permisos)
}

/// Comprueba un nombre de una componente: de 1 a [`MAX_NOMBRE`] bytes, sin `/`
/// ni NUL, y que no sea `.` ni `..`. Da `NombreInvalido` o `NombreLargo`. Lo
/// usan todos los formatos y el árbol de nombres antes de crear, enlazar o
/// renombrar; cada formato agrega después sus propias reglas y su máximo
/// (`InfoVolumen::nombre_maximo`).
pub fn comprobar_nombre(nombre: &[u8]) -> Result<(), ErrorArchivos> {
    if nombre.is_empty() || nombre == b"." || nombre == b".." || nombre.iter().any(|&b| b == b'/' || b == 0) {
        return Err(ErrorArchivos::NombreInvalido);
    }
    if nombre.len() > MAX_NOMBRE {
        return Err(ErrorArchivos::NombreLargo);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Operaciones
// ---------------------------------------------------------------------------

/// Lo que se pide al crear un nodo nuevo con [`SistemaArchivos::crear`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodoNuevo {
    /// Tipo: cualquiera menos `EnlaceSimbolico` (para eso, `crear_simbolico`).
    pub tipo: TipoNodo,
    pub permisos: Permisos,
    pub dueno: u32,
    pub grupo: u32,
    /// Obligatorio en los nodos de aparato; `None` en los demás.
    pub aparato: Option<Aparato>,
}

impl NodoNuevo {
    pub const fn archivo(permisos: Permisos, dueno: u32, grupo: u32) -> NodoNuevo {
        NodoNuevo { tipo: TipoNodo::Archivo, permisos, dueno, grupo, aparato: None }
    }

    pub const fn directorio(permisos: Permisos, dueno: u32, grupo: u32) -> NodoNuevo {
        NodoNuevo { tipo: TipoNodo::Directorio, permisos, dueno, grupo, aparato: None }
    }
}

/// Lo que hace `cambiar_tramo`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CambioTramo {
    /// Deja un hueco (`PUNCH_HOLE`).
    Perforar,
    /// Lo quita y el archivo se acorta (`COLLAPSE_RANGE`).
    Quitar,
    /// Abre ahí un hueco y el archivo se alarga (`INSERT_RANGE`).
    Insertar,
}

/// Resultado de quitar una entrada de un directorio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Desenlace {
    /// El nodo al que apuntaba la entrada.
    pub nodo: Nodo,
    /// Enlaces que le quedan. Si es `0`, el nodo quedó huérfano: el formato lo
    /// conserva hasta que se llame a [`SistemaArchivos::liberar`].
    pub enlaces_restantes: u32,
}

impl Desenlace {
    /// Si el nodo quedó sin ningún nombre.
    pub fn quedo_huerfano(&self) -> bool {
        self.enlaces_restantes == 0
    }
}

/// Resultado de leer un directorio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LecturaDirectorio {
    /// Posición desde la cual seguir leyendo. Si `termino`, la del final.
    pub siguiente: u64,
    /// Si se leyeron todas las entradas hasta el final del directorio.
    pub termino: bool,
    /// Cuántas entradas se entregaron en esta llamada.
    pub entregadas: u32,
}

/// Un sistema de archivos montado: lo que implementa cada formato sobre un
/// volumen. Se puede usar como `&mut dyn SistemaArchivos`.
///
/// Todo es por número de nodo y por nombres de una sola componente (ver el
/// comentario del módulo). Las operaciones que modifican devuelven
/// `SoloLectura` si el montaje es de solo lectura, antes de cualquier otra
/// comprobación de argumentos que no sea `NodoInvalido`.
pub trait SistemaArchivos {
    // ---- Del volumen -----------------------------------------------------

    /// Número del nodo raíz. No cambia mientras el volumen está montado.
    fn raiz(&self) -> Nodo;

    /// Lo que el formato soporta.
    fn capacidades(&self) -> Capacidades;

    /// Información del volumen (espacio y nodos libres incluidos; puede
    /// leer del aparato para contarlos).
    fn info_volumen(&mut self) -> Result<InfoVolumen, ErrorArchivos>;

    /// Si el montaje es de solo lectura.
    fn solo_lectura(&self) -> bool;

    /// Da al formato la hora actual, para los tiempos de las operaciones que
    /// siguen. Ver «Hora» en el comentario del módulo.
    fn poner_hora(&mut self, ahora: Tiempo);

    /// Da al formato quién pide las operaciones que siguen (la credencial de
    /// la conexión que las pidió; `None` si no las pide nadie en particular).
    /// El formato **no comprueba permisos** con ella (eso lo hace el árbol de
    /// nombres antes de llamar); la usa solo para lo que depende de quién
    /// opera, como el espacio que ext4 reserva al dueño de la máquina y a un
    /// usuario o grupo señalados. El árbol de nombres la llama, igual que
    /// `poner_hora`, antes de cada operación que modifica y antes de llevar al
    /// formato lo que una escritura diferida dejó pendiente (con la de quien
    /// escribió). Sin credencial, un formato que distinga trata a quien opera
    /// como alguien común. Por omisión no hace nada: casi todos los formatos
    /// no distinguen a quien opera.
    fn poner_credencial(&mut self, _credencial: Option<Credencial>) {}

    /// Barrera: todo lo escrito antes queda en el aparato y el aparato
    /// vaciado (`AparatoBloques::vaciar`). Al volver, una caída no pierde nada
    /// de lo hecho antes. En un montaje de solo lectura no hace nada y
    /// devuelve bien.
    fn vaciar(&mut self) -> Result<(), ErrorArchivos>;

    /// Al volver, una caída no pierde nada de lo hecho antes en `nodo`; de los
    /// demás no promete nada. Un formato que sepa que lo de ese nodo ya está en
    /// el medio no tiene que escribir lo ajeno. Por omisión, `vaciar`.
    fn asegurar(&mut self, _nodo: Nodo) -> Result<(), ErrorArchivos> {
        self.vaciar()
    }

    // ---- Consulta --------------------------------------------------------

    /// El nodo que tiene `nombre` en `directorio`. Atiende `.` y `..`. Da
    /// `NoExiste` si no está y `NoEsDirectorio` si `directorio` no lo es.
    fn buscar(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Nodo, ErrorArchivos>;

    /// Los atributos de un nodo.
    fn atributos(&mut self, nodo: Nodo) -> Result<Atributos, ErrorArchivos>;

    /// Lee la entrada de enlace simbólico: copia el destino en `destino` lo
    /// que quepa y devuelve el largo **total** del destino (si es mayor que
    /// `destino.len()`, quedó cortado). `ArgumentoInvalido` si el nodo no es
    /// un enlace simbólico.
    fn leer_simbolico(&mut self, nodo: Nodo, destino: &mut [u8]) -> Result<usize, ErrorArchivos>;

    /// Lee las entradas de `directorio` desde `posicion` (0 al comenzar),
    /// incluyendo `.` y `..` al principio. Por cada una llama a `entrega`;
    /// si `entrega` devuelve `false`, esa entrada **no cuenta como leída**
    /// (por ejemplo, porque no cupo en el búfer de quien llama) y la lectura
    /// termina ahí con `siguiente` apuntando a ella. `NoEsDirectorio` si el
    /// nodo no lo es. Ver «Posiciones de directorio» en el comentario del
    /// módulo.
    fn leer_directorio(
        &mut self,
        directorio: Nodo,
        posicion: u64,
        entrega: &mut dyn FnMut(EntradaDirectorio<'_>) -> bool,
    ) -> Result<LecturaDirectorio, ErrorArchivos>;

    // ---- Contenido -------------------------------------------------------

    /// Lee hasta `destino.len()` bytes del archivo desde `posicion`; devuelve
    /// cuántos leyó. Devuelve menos solo si el archivo termina antes; en o
    /// después del final devuelve `0`. Las partes sin asignar (huecos) leen
    /// ceros. `EsDirectorio` si el nodo es un directorio.
    fn leer(&mut self, nodo: Nodo, posicion: u64, destino: &mut [u8]) -> Result<usize, ErrorArchivos>;

    /// El primer tramo `[a, b)` de datos con `a >= desde`, dentro del tamaño
    /// del archivo; `None` si desde ahí solo queda hueco o no queda nada. Lo
    /// que no cae en un tramo lee ceros: ante la duda, son datos. El que sigue
    /// puede empezar justo en `b`. Por omisión, todo el archivo son datos.
    fn datos_desde(&mut self, nodo: Nodo, desde: u64) -> Result<Option<(u64, u64)>, ErrorArchivos> {
        let tamano = self.atributos(nodo)?.tamano;
        Ok((desde < tamano).then_some((desde, tamano)))
    }

    /// Escribe `origen` en el archivo desde `posicion`; devuelve cuántos
    /// bytes escribió. Si `posicion` pasa del final, lo que queda entre medias
    /// lee ceros y el archivo crece. Si se acaba el espacio habiendo
    /// escrito algo, devuelve cuántos alcanzó a escribir; si no alcanzó a
    /// escribir nada, `SinEspacio`. Pasarse del tamaño máximo es
    /// `ArchivoGrande` (sin escribir nada).
    fn escribir(&mut self, nodo: Nodo, posicion: u64, origen: &[u8]) -> Result<usize, ErrorArchivos>;

    /// Cambia el tamaño de un archivo. Si crece, lo nuevo lee ceros; si
    /// encoge, el espacio se devuelve al volumen.
    fn truncar(&mut self, nodo: Nodo, tamano: u64) -> Result<(), ErrorArchivos>;

    /// `fallocate` sobre un tramo: todo o nada. El que llama lleva antes al
    /// formato lo que tenga pendiente del nodo y olvida después su copia.
    fn cambiar_tramo(&mut self, _nodo: Nodo, _cambio: CambioTramo, _desde: u64, _largo: u64) -> Result<(), ErrorArchivos> {
        Err(ErrorArchivos::NoSoportado)
    }

    // ---- Atributos -------------------------------------------------------

    /// Las banderas de `FS_IOC_GETFLAGS` y el proyecto del nodo.
    fn banderas(&mut self, _nodo: Nodo) -> Result<(u32, u32), ErrorArchivos> {
        Err(ErrorArchivos::NoSoportado)
    }

    /// Pone las banderas (todas las que da `banderas`, con los cambios).
    /// `NoSoportado` si cambia una que el formato no cumple.
    fn fijar_banderas(&mut self, _nodo: Nodo, _banderas: u32) -> Result<(), ErrorArchivos> {
        Err(ErrorArchivos::NoSoportado)
    }

    /// Aplica `cambios` (todos o ninguno) y devuelve los atributos nuevos.
    /// Toca el tiempo de cambio con la hora actual salvo que `cambios.cambio`
    /// lo fije. No comprueba permisos de usuario.
    fn cambiar_atributos(&mut self, nodo: Nodo, cambios: &Cambios) -> Result<Atributos, ErrorArchivos>;

    // ---- Nombres ---------------------------------------------------------

    /// Crea un nodo nuevo (archivo, directorio, aparato, tubería o enchufe)
    /// con nombre `nombre` en `directorio` y devuelve su número. `YaExiste` si
    /// el nombre ya está. Un directorio nuevo sale con `.` y `..`, 2 enlaces,
    /// y suma uno a los del padre.
    fn crear(&mut self, directorio: Nodo, nombre: &[u8], nuevo: &NodoNuevo) -> Result<Nodo, ErrorArchivos>;

    /// Crea un enlace simbólico con el texto `destino` (no se interpreta ni
    /// se comprueba que exista).
    fn crear_simbolico(
        &mut self,
        directorio: Nodo,
        nombre: &[u8],
        destino: &[u8],
        dueno: u32,
        grupo: u32,
    ) -> Result<Nodo, ErrorArchivos>;

    /// Enlace duro: da a `nodo` el nombre `nombre` en `directorio`. No se
    /// pueden enlazar directorios (`EsDirectorio`); `DemasiadosEnlaces` al
    /// llegar al máximo del formato; `NoSoportado` sin `ENLACES_DUROS`.
    fn enlazar(&mut self, directorio: Nodo, nombre: &[u8], nodo: Nodo) -> Result<(), ErrorArchivos>;

    /// Quita el nombre `nombre` de `directorio`. No sirve con directorios
    /// (`EsDirectorio`: para eso, `quitar_directorio`). Ver «Nodos huérfanos».
    fn desenlazar(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Desenlace, ErrorArchivos>;

    /// Quita el directorio vacío `nombre` de `directorio`. `DirectorioNoVacio`
    /// si tiene algo más que `.` y `..`; `NoEsDirectorio` si no lo es.
    fn quitar_directorio(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Desenlace, ErrorArchivos>;

    /// Renombra (mueve) `nombre_origen` de `directorio_origen` a
    /// `nombre_destino` en `directorio_destino`, los dos del mismo volumen.
    ///
    /// - Si el destino existe, se reemplaza **de forma atómica** (nadie ve el
    ///   nombre sin nodo): un archivo reemplaza a otro archivo (o a cualquier
    ///   nodo que no sea directorio); un directorio solo reemplaza a un
    ///   directorio **vacío**. Origen directorio y destino no directorio es
    ///   `NoEsDirectorio`; origen no directorio y destino directorio es
    ///   `EsDirectorio`; destino directorio con entradas, `DirectorioNoVacio`.
    /// - Si origen y destino son el mismo nodo (el mismo nombre, o dos
    ///   enlaces duros del mismo nodo), no hace nada y devuelve bien.
    /// - No se puede mover un directorio dentro de sí mismo ni de sus
    ///   descendientes: `ArgumentoInvalido`. Al mover un directorio a otro
    ///   padre se corrige su `..` y los enlaces de los dos padres.
    /// - Devuelve el desenlace del nodo reemplazado, si había uno.
    ///
    /// Los permisos de cada paso los comprobó antes el árbol de nombres
    /// ([`puede_quitar_entrada`], [`puede_crear_entrada`]).
    fn renombrar(
        &mut self,
        directorio_origen: Nodo,
        nombre_origen: &[u8],
        directorio_destino: Nodo,
        nombre_destino: &[u8],
    ) -> Result<Option<Desenlace>, ErrorArchivos>;

    /// Libera de verdad un nodo huérfano (sin enlaces) cuando ya nadie lo
    /// tiene abierto: devuelve sus bloques y su número al volumen. El árbol de
    /// nombres la llama al último cierre, o enseguida si nadie lo tenía
    /// abierto. `ArgumentoInvalido` si el nodo aún tiene enlaces; `NodoInvalido`
    /// si no es un huérfano conservado.
    fn liberar(&mut self, nodo: Nodo) -> Result<(), ErrorArchivos>;

    // ---- Atributos extendidos --------------------------------------------

    // Pares nombre-valor de un nodo, con el nombre completo («user.x»). Los
    // formatos que no los guardan dejan lo de por omisión.

    /// Llama a `entrega` con cada nombre que tiene el nodo.
    fn listar_extendidos(&mut self, _nodo: Nodo, _entrega: &mut dyn FnMut(&[u8])) -> Result<(), ErrorArchivos> {
        Err(ErrorArchivos::NoSoportado)
    }

    /// Copia en `destino` lo que quepa del valor y devuelve su largo total;
    /// `None` si el nodo no lo tiene.
    fn leer_extendido(&mut self, _nodo: Nodo, _nombre: &[u8], _destino: &mut [u8]) -> Result<Option<usize>, ErrorArchivos> {
        Err(ErrorArchivos::NoSoportado)
    }

    /// Lo pone (`Some`) o lo quita (`None`; `NoExiste` si no estaba).
    fn fijar_extendido(&mut self, _nodo: Nodo, _nombre: &[u8], _valor: Option<&[u8]>) -> Result<(), ErrorArchivos> {
        Err(ErrorArchivos::NoSoportado)
    }
}
