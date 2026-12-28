//! Varios aparatos de bloques juntos como uno solo, con redundancia (RAID).
//! Declaración: `docs/declaraciones/raid.md`.
//!
//! El formato en el disco es el superbloque md de versión 1 (1.0, 1.1 y 1.2),
//! el mismo que usa mdadm: un conjunto hecho allá se arma aquí y al revés.
//! La investigación del formato está en I-042.
//!
//! - `reconocer` dice si un aparato es miembro de un conjunto y de cuál.
//! - `crear` hace un conjunto nuevo y `armar` junta los miembros de uno.
//! - `firmware` arma los volúmenes que hizo el firmware de la máquina.
//! - `Conjunto` es a su vez un `AparatoBloques`; sus operaciones (fallar,
//!   quitar, agregar, avanzar, comprobar, crecer, detener) están en él.

#![no_std]

extern crate alloc;

mod armado;
mod conjunto;
pub mod firmware;
mod geometria;
mod mapabits;
mod miembro;
mod superbloque;
mod tareas;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use comun::bloques::{AparatoBloques, ErrorBloques};

pub use armado::{armar, crear};
pub use conjunto::Conjunto;

/// Cómo se reparten los datos entre los miembros.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nivel {
    /// Un miembro tras otro.
    Lineal,
    /// Franjas sin redundancia.
    Raid0,
    /// Espejo.
    Raid1,
    /// Franjas y espejo en una sola disposición.
    Raid10,
    /// Franjas con paridad en el último miembro.
    Raid4,
    /// Franjas con una paridad que rota.
    Raid5,
    /// Franjas con dos paridades que rotan.
    Raid6,
}

impl Nivel {
    fn codigo(self) -> u32 {
        match self {
            Nivel::Lineal => 0xffff_ffff,
            Nivel::Raid0 => 0,
            Nivel::Raid1 => 1,
            Nivel::Raid10 => 10,
            Nivel::Raid4 => 4,
            Nivel::Raid5 => 5,
            Nivel::Raid6 => 6,
        }
    }

    fn de_codigo(c: u32) -> Option<Nivel> {
        Some(match c {
            0xffff_ffff => Nivel::Lineal,
            0 => Nivel::Raid0,
            1 => Nivel::Raid1,
            10 => Nivel::Raid10,
            4 => Nivel::Raid4,
            5 => Nivel::Raid5,
            6 => Nivel::Raid6,
            _ => return None,
        })
    }

    /// Si el nivel guarda redundancia (se puede reconstruir y comprobar).
    pub fn redundante(self) -> bool {
        !matches!(self, Nivel::Lineal | Nivel::Raid0)
    }
}

/// Cómo rota la paridad en RAID5 y RAID6.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposicion {
    IzquierdaAsimetrica = 0,
    DerechaAsimetrica = 1,
    /// La de mdadm si no se dice otra.
    IzquierdaSimetrica = 2,
    DerechaSimetrica = 3,
}

/// Cómo se ponen las copias en RAID10.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopiasRaid10 {
    /// Copias en miembros vecinos (`n2`).
    Cercanas(u8),
    /// Copias en la otra mitad de cada miembro (`f2`).
    Lejanas(u8),
    /// Copias en la fila siguiente, corridas un miembro (`o2`).
    Desplazadas(u8),
}

/// Lugar del superbloque dentro del miembro.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    /// Cerca del final.
    V1_0,
    /// Al principio.
    V1_1,
    /// A 4 KiB del principio (la normal).
    V1_2,
}

/// Cómo crear un conjunto.
#[derive(Clone, Debug)]
pub struct Opciones {
    pub nivel: Nivel,
    /// Solo para RAID5 y RAID6.
    pub disposicion: Disposicion,
    /// Solo para RAID10.
    pub copias: CopiasRaid10,
    /// Bytes de cada franja (RAID0, 10, 4, 5 y 6): potencia de dos, al menos 4096.
    pub trozo: u32,
    pub version: Version,
    /// Nombre del conjunto, hasta 32 bytes.
    pub nombre: String,
    /// Mapa de bits de intención de escritura (niveles con redundancia).
    pub mapa_de_bits: bool,
    /// Bytes que cubre cada bit del mapa; 0 los elige según el tamaño.
    pub trozo_mapa: u64,
    /// No sincronizar al crear (solo si el contenido ya coincide o no importa).
    pub dar_por_limpio: bool,
}

impl Default for Opciones {
    /// Las opciones normales de un espejo.
    fn default() -> Opciones {
        Opciones {
            nivel: Nivel::Raid1,
            disposicion: Disposicion::IzquierdaSimetrica,
            copias: CopiasRaid10::Cercanas(2),
            trozo: 512 * 1024,
            version: Version::V1_2,
            nombre: String::new(),
            mapa_de_bits: true,
            trozo_mapa: 0,
            dar_por_limpio: false,
        }
    }
}

impl Opciones {
    /// Las opciones normales para `nivel`.
    pub fn nuevas(nivel: Nivel) -> Opciones {
        Opciones { nivel, ..Opciones::default() }
    }
}

/// Qué se permite al armar. Por defecto, solo un conjunto completo.
#[derive(Clone, Copy, Debug, Default)]
pub struct OpcionesArmar {
    /// Armar aunque falten miembros, si los datos se pueden seguir leyendo.
    pub degradado: bool,
    /// Armar un RAID4/5/6 con escrituras a medias y sin un miembro de datos:
    /// lo reconstruido de las filas a medio escribir puede ser basura.
    pub forzar_sucio: bool,
    /// No escribir nada en ningún miembro.
    pub solo_lectura: bool,
}

/// Qué dice el superbloque de un miembro.
#[derive(Clone, Debug)]
pub struct InfoMiembro {
    /// Identificador del conjunto.
    pub uuid: [u8; 16],
    pub uuid_miembro: [u8; 16],
    pub nombre: String,
    pub nivel: Nivel,
    pub version: Version,
    /// Lugares del conjunto (sin contar repuestos).
    pub lugares: u32,
    /// Lugar que ocupa; `None` si es repuesto o está dado por fallido.
    pub lugar: Option<u32>,
    pub repuesto: bool,
    /// Número permanente del miembro dentro del conjunto.
    pub numero: u32,
    pub eventos: u64,
    /// Bytes usados de cada miembro en los niveles con redundancia; 0 en
    /// lineal y RAID0.
    pub bytes_por_miembro: u64,
    /// Byte del miembro donde empiezan los datos.
    pub datos_desde: u64,
    /// Bytes de datos que caben en este miembro.
    pub bytes_datos: u64,
    pub trozo: u32,
    /// Segundos desde 1970.
    pub creado: u64,
    pub limpio: bool,
    pub mapa_de_bits: bool,
}

/// En qué está un miembro.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EstadoMiembro {
    AlDia,
    /// Se le están rearmando los datos; hecho hasta ese byte de su área.
    Reconstruyendo { hasta: u64 },
    Repuesto,
    Fallido { motivo: String },
}

#[derive(Clone, Debug)]
pub struct MiembroEstado {
    /// El `i` de `marcar_fallido` y `quitar`: en un conjunto armado, el orden
    /// en que se pasó a `armar` (en uno creado, miembros y luego repuestos).
    pub indice: usize,
    pub lugar: Option<u32>,
    pub estado: EstadoMiembro,
    /// Lecturas fallidas corregidas reescribiendo.
    pub corregidas: u32,
    /// Rangos de sectores anotados como malos.
    pub malos: usize,
}

/// Qué trabajo de fondo hay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operacion {
    Nada,
    Resincronizacion,
    Reconstruccion,
    Comprobacion,
    Reparacion,
}

/// Lo hecho por una llamada a `avanzar` (o lo que queda, en `Estado`).
/// `hecho` y `total` van en bloques del conjunto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Avance {
    pub operacion: Operacion,
    pub hecho: u64,
    pub total: u64,
    /// No queda ningún trabajo que `avanzar` pueda adelantar.
    pub terminado: bool,
    /// Bloques que no coincidían (comprobación).
    pub diferencias: u64,
    /// Bloques que no se pudieron rearmar y quedaron anotados como malos.
    pub perdidos: u64,
}

#[derive(Clone, Debug)]
pub struct Estado {
    pub nivel: Nivel,
    pub uuid: [u8; 16],
    pub nombre: String,
    /// Lugares del conjunto.
    pub lugares: u32,
    /// Lugares sin miembro que los ocupe.
    pub faltan: Vec<u32>,
    pub miembros: Vec<MiembroEstado>,
    /// Si falta redundancia (algún lugar vacío o a medio reconstruir).
    pub degradado: bool,
    /// Sin escrituras a medias ni sincronización pendiente.
    pub limpio: bool,
    pub solo_lectura: bool,
    /// Trabajo pendiente y por dónde va.
    pub pendiente: Avance,
    pub eventos: u64,
    pub trozo: u32,
    /// Series de los discos que el grupo del firmware tiene de repuesto (los de un
    /// conjunto md están en `miembros`).
    pub repuestos: Vec<String>,
}

/// Por qué falló una operación. Dice miembro (su índice), sector del área de
/// datos y causa.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErrorRaid {
    /// Un aparato rechazó una operación.
    Miembro { miembro: usize, sector: u64, operacion: &'static str, causa: ErrorBloques },
    /// No queda de dónde sacar esos datos.
    Perdido { sector: u64, causa: String },
    /// El superbloque de un miembro no sirve.
    Superbloque { miembro: usize, causa: String },
    /// Faltan miembros y no se permitió armar así.
    Degradado { faltan: Vec<u32> },
    /// Escrituras a medias más un miembro de datos ausente.
    SucioDegradado { faltan: Vec<u32> },
    /// Los aparatos no forman un conjunto que se pueda armar.
    NoArma(String),
    /// Lo pedido no vale.
    Argumento(String),
    /// El formato lo admite pero esta pieza no.
    NoSoportado(String),
    SoloLectura,
}

impl ErrorRaid {
    /// El código de `ErrorBloques::Aparato`: clase en los bits 56 a 63, miembro
    /// en 40 a 55 y sector en 0 a 39. El error entero lo da
    /// `Conjunto::ultimo_error`.
    fn codigo(&self) -> u64 {
        let (clase, miembro, sector) = match self {
            ErrorRaid::Miembro { miembro, sector, .. } => (1u64, *miembro as u64, *sector),
            ErrorRaid::Perdido { sector, .. } => (2, 0, *sector),
            ErrorRaid::Superbloque { miembro, .. } => (3, *miembro as u64, 0),
            _ => (4, 0, 0),
        };
        clase << 56 | (miembro & 0xffff) << 40 | (sector & 0xff_ffff_ffff)
    }
}

impl fmt::Display for ErrorRaid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErrorRaid::Miembro { miembro, sector, operacion, causa } => {
                write!(f, "el miembro {} falló al {} en el sector {}: {:?}", miembro, operacion, sector, causa)
            }
            ErrorRaid::Perdido { sector, causa } => write!(f, "datos perdidos en el sector {}: {}", sector, causa),
            ErrorRaid::Superbloque { miembro, causa } => write!(f, "superbloque del miembro {}: {}", miembro, causa),
            ErrorRaid::Degradado { faltan } => write!(f, "faltan los miembros de los lugares {:?} y no se permitió armar degradado", faltan),
            ErrorRaid::SucioDegradado { faltan } => write!(
                f,
                "el conjunto quedó con escrituras a medias y le faltan los lugares {:?}: la paridad de esas filas puede no valer; solo se arma si se fuerza",
                faltan
            ),
            ErrorRaid::NoArma(t) => write!(f, "no se puede armar: {}", t),
            ErrorRaid::Argumento(t) => f.write_str(t),
            ErrorRaid::NoSoportado(t) => write!(f, "no admitido: {}", t),
            ErrorRaid::SoloLectura => f.write_str("el conjunto es de solo lectura"),
        }
    }
}

/// Lee el superbloque md de `ap`. `None` si no tiene ninguno de versión 1; un
/// error si tiene uno dañado o no se puede leer.
pub fn reconocer(ap: &mut dyn AparatoBloques) -> Result<Option<InfoMiembro>, ErrorRaid> {
    Ok(superbloque::buscar(ap, 0)?.map(|(version, sb)| sb.info(version)))
}
