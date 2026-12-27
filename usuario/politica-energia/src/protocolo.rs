//! Protocolo del servicio `politica-energia`.
//!
//! # Conexión
//! Quien lanza el servicio (`biblioteca::lanzar`) le entrega en su mensaje
//! inicial (`entrega`): el canal de control (`papel::CANAL`, el primer
//! cliente), un recurso con la parte `Energia` (`papel::RECURSO`) y, si
//! quiere, un recurso con la parte `Acpi` (`papel::RECURSO`, solo para leer
//! el estado de la tapa). Cada cliente habla por su propio canal con
//! `CanalLlamar`; un cliente puede abrir otro canal para otro programa
//! (`orden::CONECTAR`).
//!
//! # Mensajes (todo en little endian)
//! - Petición, 16 bytes: `orden: u32`, `a: u32`, `b: u64`, y a veces una
//!   manija.
//! - Respuesta, 16 bytes y a veces más: `resultado: i64` (0 o
//!   `-(Error as i64)`), `valor: u64`, y los bytes extra de la orden.
//! - Aviso a los suscritos, `BYTES_AVISO` bytes: `tipo: u32`, `origen: u32`,
//!   `dato: u64`, `instante: i64` (monotónico, ns).
//!
//! # Órdenes
//! | Orden | `a` | `b` | Manija | Respuesta |
//! |---|---|---|---|---|
//! | `ESTADO` | — | — | — | `Estado` en los bytes extra |
//! | `FIJAR` | clave | valor | — | — |
//! | `LEER` | clave | — | — | valor |
//! | `ACTIVIDAD` | — | — | — | — |
//! | `ACCION` | acción | 1 = sin mirar inhibiciones | — | — (`Ocupado` si está inhibida) |
//! | `INHIBIR` | `inhibe::*` | — | extremo de un par de eventos o de un canal | identificador |
//! | `SUSCRIBIR` | — | — | extremo de un canal | — |
//! | `CONECTAR` | — | — | extremo de un canal | — |
//!
//! Una inhibición dura mientras quien la pidió conserve el otro extremo: al
//! cerrarse (`PAR_CERRADO`) el servicio la quita.
//!
//! Zona protegida `forma` (ver la declaración `politica-energia`): la forma en
//! bytes de peticiones, respuestas, avisos, `Config` y `Vivo` la comparten el
//! servicio y sus clientes; un cambio de orden o de tamaño de un solo lado se
//! lee corrido sin ningún error.

use alloc::vec::Vec;

use biblioteca as nv;
use nv::Error;

/// Nombre del archivo del servicio en el paquete de arranque (el cargador
/// lo entrega en minúsculas).
pub const NOMBRE_ARCHIVO: &str = "politica-energia.elf";
/// Nombre del proceso del servicio.
pub const NOMBRE_PROCESO: &str = "politica-energia";

/// Nombres de las manijas que recibe el servicio en su mensaje inicial.
pub mod entrega {
    /// Canal de control (`papel::CANAL`): el primer cliente.
    pub const CONTROL: &str = "control";
    /// Recurso con la parte `Energia` (`papel::RECURSO`, índice
    /// `TipoRecurso::Energia`).
    pub const ENERGIA: &str = "energia";
    /// Recurso con la parte `Acpi` (`papel::RECURSO`, índice
    /// `TipoRecurso::Acpi`; opcional): estado de la tapa.
    pub const ACPI: &str = "acpi";
}

/// Órdenes de un cliente.
pub mod orden {
    pub const ESTADO: u32 = 1;
    pub const FIJAR: u32 = 2;
    pub const LEER: u32 = 3;
    pub const ACTIVIDAD: u32 = 4;
    pub const ACCION: u32 = 5;
    pub const INHIBIR: u32 = 6;
    pub const SUSCRIBIR: u32 = 7;
    pub const CONECTAR: u32 = 8;
    /// Con el extremo de un canal conectado al servicio `hibernar`: la
    /// conexión por donde se hiberna (`ESTADO_SUSPENSION` = 4). Reemplaza a la
    /// anterior.
    pub const HIBERNADOR: u32 = 9;
}

/// Perfiles de energía: ahorro, equilibrado y rendimiento, más uno fijo.
pub mod perfil {
    /// Ahorro: frecuencia según la carga sin margen, tope en la nominal, sin
    /// impulso; preferencia 255.
    pub const AHORRO: u64 = 0;
    /// Equilibrado: frecuencia según la carga con margen e impulso;
    /// preferencia 128. El que rige si el usuario no elige otro.
    pub const EQUILIBRADO: u64 = 1;
    /// Rendimiento: todo en lo más alto con impulso; preferencia 0.
    pub const RENDIMIENTO: u64 = 2;
    /// Fijo: el rendimiento de `clave::FRECUENCIA_FIJA`; preferencia 128.
    pub const FIJO: u64 = 3;

    pub const fn nombre(perfil: u64) -> &'static str {
        match perfil {
            AHORRO => "ahorro",
            EQUILIBRADO => "equilibrado",
            RENDIMIENTO => "rendimiento",
            FIJO => "fijo",
            _ => "desconocido",
        }
    }

    /// `(modo, preferencia)` de `PoliticaFrecuencia` que pide cada perfil.
    pub const fn politica(perfil: u64) -> (u32, u32) {
        match perfil {
            AHORRO => (2, 255),
            RENDIMIENTO => (1, 0),
            FIJO => (3, 128),
            _ => (0, 128),
        }
    }
}

/// Qué se hace ante un botón, la tapa, la inactividad o un pedido.
pub mod accion {
    pub const NINGUNA: u64 = 0;
    pub const APAGAR: u64 = 1;
    pub const REINICIAR: u64 = 2;
    /// Suspender como diga `clave::ESTADO_SUSPENSION`: por el núcleo, o hibernar (4) por el servicio `hibernar` si se le dio la
    /// conexión (`orden::HIBERNADOR`).
    pub const SUSPENDER: u64 = 3;
    /// Avisar a los suscritos que bloqueen la sesión (no duerme nada).
    pub const BLOQUEAR: u64 = 4;
    pub const ULTIMA: u64 = BLOQUEAR;

    pub const fn nombre(accion: u64) -> &'static str {
        match accion {
            NINGUNA => "ninguna",
            APAGAR => "apagar",
            REINICIAR => "reiniciar",
            SUSPENDER => "suspender",
            BLOQUEAR => "bloquear",
            _ => "desconocida",
        }
    }
}

/// Ahorro de energía de los enlaces PCIe (`clave::ASPM`): los mismos números
/// que `politica_aspm` del núcleo.
pub mod aspm {
    /// Lo que dejó el firmware (lo de una máquina Linux normal sin elección:
    /// la política `default` de ASPM). El servicio no pide nada al núcleo.
    pub const FIRMWARE: u64 = 0;
    /// Sin ahorro en ningún enlace.
    pub const RENDIMIENTO: u64 = 1;
    /// L0s y L1 donde caben las latencias.
    pub const AHORRO: u64 = 2;
    /// L0s, L1 y los subestados L1.1 y L1.2.
    pub const AHORRO_MAXIMO: u64 = 3;
    pub const ULTIMA: u64 = AHORRO_MAXIMO;

    pub const fn nombre(valor: u64) -> &'static str {
        match valor {
            FIRMWARE => "firmware",
            RENDIMIENTO => "rendimiento",
            AHORRO => "ahorro",
            AHORRO_MAXIMO => "ahorro máximo",
            _ => "desconocida",
        }
    }
}

/// Qué impide una inhibición (bits).
pub mod inhibe {
    /// Apagar y reiniciar.
    pub const APAGAR: u32 = 1 << 0;
    /// Suspender.
    pub const SUSPENDER: u32 = 1 << 1;
    /// La acción por inactividad.
    pub const INACTIVIDAD: u32 = 1 << 2;
    /// Que el servicio atienda los botones y la tapa (otro programa los atiende).
    pub const BOTONES: u32 = 1 << 3;
    pub const TODO: u32 = APAGAR | SUSPENDER | INACTIVIDAD | BOTONES;
}

/// De dónde vino una acción.
pub mod origen {
    pub const PEDIDO: u32 = 0;
    pub const BOTON_ENCENDIDO: u32 = 1;
    pub const BOTON_REPOSO: u32 = 2;
    pub const TAPA: u32 = 3;
    pub const INACTIVIDAD: u32 = 4;
    /// Lo pidió el anfitrión de una máquina virtual.
    pub const ANFITRION: u32 = 5;

    pub const fn nombre(origen: u32) -> &'static str {
        match origen {
            PEDIDO => "pedido",
            BOTON_ENCENDIDO => "botón de encendido",
            BOTON_REPOSO => "botón de reposo",
            TAPA => "tapa",
            INACTIVIDAD => "inactividad",
            ANFITRION => "anfitrión",
            _ => "desconocido",
        }
    }
}

/// Tipos de aviso a los suscritos.
pub mod aviso {
    /// Cambió el perfil (`dato` = perfil).
    pub const PERFIL: u32 = 1;
    /// Bloquear la sesión (`origen` dice por qué).
    pub const BLOQUEAR: u32 = 2;
    /// Se va a ejecutar una acción que apaga, reinicia o suspende (`dato` = acción).
    pub const ACCION: u32 = 3;
    /// La máquina volvió de una suspensión.
    pub const REANUDADO: u32 = 4;
}

/// Claves de `orden::FIJAR` y `orden::LEER`. Cada una es un campo de `Config`.
pub mod clave {
    /// `perfil::*`.
    pub const PERFIL: u32 = 1;
    /// Preferencia rendimiento/energía 0..=255, o `PREFERENCIA_DEL_PERFIL`.
    pub const PREFERENCIA: u32 = 2;
    /// Rendimiento del perfil fijo (escala CPPC 0..=255, o índice de estado P).
    pub const FRECUENCIA_FIJA: u32 = 3;
    /// `accion::*` al pulsar el botón de encendido.
    pub const ACCION_BOTON_ENCENDIDO: u32 = 4;
    /// `accion::*` al pulsar el botón de reposo.
    pub const ACCION_BOTON_REPOSO: u32 = 5;
    /// `accion::*` al cerrar la tapa.
    pub const ACCION_TAPA: u32 = 6;
    /// `accion::*` tras `PLAZO_INACTIVIDAD_MS` sin actividad.
    pub const ACCION_INACTIVIDAD: u32 = 7;
    /// Milisegundos sin actividad antes de la acción por inactividad (≥ 1).
    pub const PLAZO_INACTIVIDAD_MS: u32 = 8;
    /// Con qué se suspende: `SUSPENSION_AUTOMATICA`, 0 reposo activo, 3 S3, 4
    /// se pide al servicio `hibernar` (1 y 2 el núcleo no los hace).
    pub const ESTADO_SUSPENSION: u32 = 9;
    /// Segundos hasta despertar por la alarma del reloj al suspender (0 = no).
    pub const DESPERTAR_SEGUNDOS: u32 = 10;
    /// 1: la tapa actúa aunque haya inhibiciones de apagar o suspender.
    pub const TAPA_IGNORA_INHIBICIONES: u32 = 11;
    /// 1: los botones actúan aunque haya inhibiciones de apagar o suspender.
    pub const BOTONES_IGNORAN_INHIBICIONES: u32 = 12;
    /// `aspm::*`: ahorro de energía de los enlaces PCIe.
    pub const ASPM: u32 = 13;
    pub const PRIMERA: u32 = PERFIL;
    pub const ULTIMA: u32 = ASPM;

    pub const fn nombre(clave: u32) -> &'static str {
        match clave {
            PERFIL => "perfil",
            PREFERENCIA => "preferencia",
            FRECUENCIA_FIJA => "frecuencia fija",
            ACCION_BOTON_ENCENDIDO => "acción del botón de encendido",
            ACCION_BOTON_REPOSO => "acción del botón de reposo",
            ACCION_TAPA => "acción de la tapa",
            ACCION_INACTIVIDAD => "acción por inactividad",
            PLAZO_INACTIVIDAD_MS => "plazo de inactividad (ms)",
            ESTADO_SUSPENSION => "estado de suspensión",
            DESPERTAR_SEGUNDOS => "despertar (s)",
            TAPA_IGNORA_INHIBICIONES => "la tapa ignora inhibiciones",
            BOTONES_IGNORAN_INHIBICIONES => "los botones ignoran inhibiciones",
            ASPM => "ahorro de los enlaces PCIe",
            _ => "desconocida",
        }
    }
}

/// Valor de `clave::PREFERENCIA` que usa la preferencia del perfil.
pub const PREFERENCIA_DEL_PERFIL: u64 = 256;

/// Valor de `clave::ESTADO_SUSPENSION` que deja elegir a la máquina: reposo
/// activo si el firmware anuncia que ahorra tanto como S3, S3 si no.
pub const SUSPENSION_AUTOMATICA: u64 = comun::aparatos_acpi::suspension::AUTOMATICA as u64;

/// Bytes de una petición.
pub const BYTES_PETICION: usize = 16;
/// Bytes de la cabecera de una respuesta.
pub const BYTES_RESPUESTA: usize = 16;
/// Bytes de un aviso.
pub const BYTES_AVISO: usize = 24;

/// Arma una estructura de campos `u64` con su forma en bytes (en orden, 8
/// bytes cada uno, little endian).
macro_rules! campos_u64 {
    ($(#[$meta:meta])* pub struct $nombre:ident { $($(#[$campo_meta:meta])* pub $campo:ident,)* }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct $nombre {
            $($(#[$campo_meta])* pub $campo: u64,)*
        }

        impl $nombre {
            /// Cantidad de campos.
            pub const CAMPOS: usize = [$(stringify!($campo)),*].len();
            /// Bytes de la forma en bytes.
            pub const BYTES: usize = Self::CAMPOS * 8;

            /// Agrega la forma en bytes al final de `destino`.
            pub fn escribir(&self, destino: &mut Vec<u8>) {
                $(destino.extend_from_slice(&self.$campo.to_le_bytes());)*
            }

            /// Lee la forma en bytes del comienzo de `bytes`.
            pub fn leer(bytes: &[u8]) -> Option<$nombre> {
                if bytes.len() < Self::BYTES {
                    return None;
                }
                let mut leido = $nombre::default();
                let mut posicion = 0usize;
                $(
                    leido.$campo = u64_en(bytes, posicion)?;
                    posicion += 8;
                )*
                let _ = posicion;
                Some(leido)
            }
        }
    };
}

fn u64_en(bytes: &[u8], posicion: usize) -> Option<u64> {
    let trozo: [u8; 8] = bytes.get(posicion..posicion + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(trozo))
}

fn u32_en(bytes: &[u8], posicion: usize) -> Option<u32> {
    let trozo: [u8; 4] = bytes.get(posicion..posicion + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(trozo))
}

campos_u64! {
    /// Lo que eligió el usuario. Cada campo es una `clave`, en el mismo orden.
    pub struct Config {
        pub perfil,
        pub preferencia,
        pub frecuencia_fija,
        pub accion_boton_encendido,
        pub accion_boton_reposo,
        pub accion_tapa,
        pub accion_inactividad,
        pub plazo_inactividad_ms,
        pub estado_suspension,
        pub despertar_segundos,
        pub tapa_ignora_inhibiciones,
        pub botones_ignoran_inhibiciones,
        pub aspm,
    }
}

impl Config {
    /// Lo que rige mientras el usuario no elija otra cosa: lo de una máquina
    /// Linux normal (D-009), sin nada de su interfaz (D-031). Equilibrado con
    /// preferencia 128; botón de encendido → apagar; botón de reposo y tapa →
    /// suspender como prefiera la máquina (S3, o reposo activo si el firmware
    /// lo anuncia); sin acción por inactividad, con 30 min de plazo
    /// si se elige una; la tapa actúa aunque haya inhibiciones y los botones
    /// las respetan; los enlaces PCIe como los dejó el firmware. De dónde
    /// sale cada valor: investigaciones I-018 e I-024.
    pub const POR_OMISION: Config = Config {
        perfil: perfil::EQUILIBRADO,
        preferencia: PREFERENCIA_DEL_PERFIL,
        frecuencia_fija: 128,
        accion_boton_encendido: accion::APAGAR,
        accion_boton_reposo: accion::SUSPENDER,
        accion_tapa: accion::SUSPENDER,
        accion_inactividad: accion::NINGUNA,
        plazo_inactividad_ms: 30 * 60 * 1000,
        estado_suspension: SUSPENSION_AUTOMATICA,
        despertar_segundos: 0,
        tapa_ignora_inhibiciones: 1,
        botones_ignoran_inhibiciones: 0,
        aspm: aspm::FIRMWARE,
    };

    /// Valor de una clave; `None` si la clave no existe.
    pub fn valor(&self, clave: u32) -> Option<u64> {
        Some(match clave {
            clave::PERFIL => self.perfil,
            clave::PREFERENCIA => self.preferencia,
            clave::FRECUENCIA_FIJA => self.frecuencia_fija,
            clave::ACCION_BOTON_ENCENDIDO => self.accion_boton_encendido,
            clave::ACCION_BOTON_REPOSO => self.accion_boton_reposo,
            clave::ACCION_TAPA => self.accion_tapa,
            clave::ACCION_INACTIVIDAD => self.accion_inactividad,
            clave::PLAZO_INACTIVIDAD_MS => self.plazo_inactividad_ms,
            clave::ESTADO_SUSPENSION => self.estado_suspension,
            clave::DESPERTAR_SEGUNDOS => self.despertar_segundos,
            clave::TAPA_IGNORA_INHIBICIONES => self.tapa_ignora_inhibiciones,
            clave::BOTONES_IGNORAN_INHIBICIONES => self.botones_ignoran_inhibiciones,
            clave::ASPM => self.aspm,
            _ => return None,
        })
    }

    /// Cambia una clave. `NoEncontrado` si la clave no existe y `FueraDeRango`
    /// si el valor no le corresponde; en los dos casos nada cambia.
    pub fn fijar(&mut self, clave: u32, valor: u64) -> Result<(), Error> {
        let valido = match clave {
            clave::PERFIL => valor <= perfil::FIJO,
            clave::PREFERENCIA => valor <= PREFERENCIA_DEL_PERFIL,
            clave::FRECUENCIA_FIJA => valor <= 255,
            clave::ACCION_BOTON_ENCENDIDO
            | clave::ACCION_BOTON_REPOSO
            | clave::ACCION_TAPA
            | clave::ACCION_INACTIVIDAD => valor <= accion::ULTIMA,
            clave::PLAZO_INACTIVIDAD_MS => valor >= 1 && valor <= i64::MAX as u64 / 1_000_000,
            clave::ESTADO_SUSPENSION => valor <= 4 || valor == SUSPENSION_AUTOMATICA,
            clave::DESPERTAR_SEGUNDOS => valor <= u64::from(u32::MAX),
            clave::TAPA_IGNORA_INHIBICIONES | clave::BOTONES_IGNORAN_INHIBICIONES => valor <= 1,
            clave::ASPM => valor <= aspm::ULTIMA,
            _ => return Err(Error::NoEncontrado),
        };
        if !valido {
            return Err(Error::FueraDeRango);
        }
        let campo = match clave {
            clave::PERFIL => &mut self.perfil,
            clave::PREFERENCIA => &mut self.preferencia,
            clave::FRECUENCIA_FIJA => &mut self.frecuencia_fija,
            clave::ACCION_BOTON_ENCENDIDO => &mut self.accion_boton_encendido,
            clave::ACCION_BOTON_REPOSO => &mut self.accion_boton_reposo,
            clave::ACCION_TAPA => &mut self.accion_tapa,
            clave::ACCION_INACTIVIDAD => &mut self.accion_inactividad,
            clave::PLAZO_INACTIVIDAD_MS => &mut self.plazo_inactividad_ms,
            clave::ESTADO_SUSPENSION => &mut self.estado_suspension,
            clave::DESPERTAR_SEGUNDOS => &mut self.despertar_segundos,
            clave::TAPA_IGNORA_INHIBICIONES => &mut self.tapa_ignora_inhibiciones,
            clave::ASPM => &mut self.aspm,
            _ => &mut self.botones_ignoran_inhibiciones,
        };
        *campo = valor;
        Ok(())
    }

    /// `PoliticaFrecuencia` que pide esta configuración al núcleo.
    pub fn politica(&self) -> nv::interfaz::PoliticaFrecuencia {
        let (modo, preferencia_perfil) = perfil::politica(self.perfil);
        let preferencia = if self.preferencia >= PREFERENCIA_DEL_PERFIL {
            preferencia_perfil
        } else {
            self.preferencia as u32
        };
        let valor = if self.perfil == perfil::FIJO { self.frecuencia_fija as u32 } else { 0 };
        nv::interfaz::PoliticaFrecuencia { modo, valor, preferencia, _relleno: 0 }
    }
}

campos_u64! {
    /// Lo que pasa en el servicio.
    pub struct Vivo {
        /// Política pedida al núcleo por última vez: modo, valor y preferencia.
        pub politica_modo,
        pub politica_valor,
        pub politica_preferencia,
        /// Resultado de pedirla: 0 o el número del `Error`.
        pub politica_error,
        /// Unión de lo que impiden las inhibiciones vivas (`inhibe::*`) y cuántas son.
        pub inhibiciones,
        pub cantidad_inhibiciones,
        pub clientes,
        pub suscriptores,
        /// 1 si el servicio recibe los eventos de energía del núcleo.
        pub escucha_eventos,
        /// Milisegundos desde la última actividad.
        pub ms_desde_actividad,
        /// Veces que se cumplió el plazo de inactividad y se actuó.
        pub veces_inactivo,
        /// Acciones ejecutadas (pedidas, por botones, tapa o inactividad).
        pub acciones,
        /// La última: acción, origen y resultado (0 o el número del `Error`).
        pub ultima_accion,
        pub ultimo_origen,
        pub ultimo_resultado,
        /// Unión de los `evento_energia` recibidos y cuántas lecturas los trajeron.
        pub eventos_recibidos,
        pub lecturas_eventos,
        /// Avisos que no se pudieron entregar a un suscrito.
        pub avisos_perdidos,
        /// Resultado de pedir al núcleo la política de ASPM: 0 o el número del
        /// `Error`; y cuántos enlaces PCIe dijo que hay.
        pub aspm_error,
        pub aspm_enlaces,
    }
}

/// Lo que devuelve `orden::ESTADO`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Estado {
    pub config: Config,
    pub vivo: Vivo,
}

impl Estado {
    pub const BYTES: usize = Config::BYTES + Vivo::BYTES;

    pub fn escribir(&self, destino: &mut Vec<u8>) {
        self.config.escribir(destino);
        self.vivo.escribir(destino);
    }

    pub fn leer(bytes: &[u8]) -> Option<Estado> {
        let config = Config::leer(bytes)?;
        let vivo = Vivo::leer(bytes.get(Config::BYTES..)?)?;
        Some(Estado { config, vivo })
    }
}

/// Número de un error para guardarlo en un campo (`0` = sin error).
pub fn numero_error(resultado: Result<(), Error>) -> u64 {
    match resultado {
        Ok(()) => 0,
        Err(e) => e as i64 as u64,
    }
}

/// El error guardado con `numero_error`.
pub fn error_de_numero(numero: u64) -> Option<Error> {
    if numero == 0 {
        return None;
    }
    nv::interfaz::resultado(-(numero as i64)).err()
}

/// Bytes de una petición.
pub fn peticion(orden: u32, a: u32, b: u64) -> [u8; BYTES_PETICION] {
    let mut bytes = [0u8; BYTES_PETICION];
    bytes[0..4].copy_from_slice(&orden.to_le_bytes());
    bytes[4..8].copy_from_slice(&a.to_le_bytes());
    bytes[8..16].copy_from_slice(&b.to_le_bytes());
    bytes
}

/// `(orden, a, b)` de una petición.
pub fn leer_peticion(bytes: &[u8]) -> Option<(u32, u32, u64)> {
    Some((u32_en(bytes, 0)?, u32_en(bytes, 4)?, u64_en(bytes, 8)?))
}

/// Bytes de una respuesta: el resultado, el valor y los bytes extra.
pub fn respuesta(resultado: Result<u64, Error>, extra: &[u8]) -> Vec<u8> {
    let (codigo, valor) = match resultado {
        Ok(valor) => (0i64, valor),
        Err(e) => (-(e as i64), 0),
    };
    let mut bytes = Vec::with_capacity(BYTES_RESPUESTA + extra.len());
    bytes.extend_from_slice(&codigo.to_le_bytes());
    bytes.extend_from_slice(&valor.to_le_bytes());
    bytes.extend_from_slice(extra);
    bytes
}

/// El valor y los bytes extra de una respuesta, o su error.
pub fn leer_respuesta(bytes: &[u8]) -> Result<(u64, &[u8]), Error> {
    let codigo = u64_en(bytes, 0).ok_or(Error::FormatoInvalido)? as i64;
    let valor = u64_en(bytes, 8).ok_or(Error::FormatoInvalido)?;
    if codigo != 0 {
        return Err(nv::interfaz::resultado(codigo).err().unwrap_or(Error::FormatoInvalido));
    }
    Ok((valor, &bytes[BYTES_RESPUESTA..]))
}

/// Un aviso a los suscritos.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Aviso {
    pub tipo: u32,
    pub origen: u32,
    pub dato: u64,
    /// Instante monotónico (ns) en que el servicio lo envió.
    pub instante: i64,
}

impl Aviso {
    pub fn a_bytes(&self) -> [u8; BYTES_AVISO] {
        let mut bytes = [0u8; BYTES_AVISO];
        bytes[0..4].copy_from_slice(&self.tipo.to_le_bytes());
        bytes[4..8].copy_from_slice(&self.origen.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.dato.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.instante.to_le_bytes());
        bytes
    }

    pub fn leer(bytes: &[u8]) -> Option<Aviso> {
        Some(Aviso {
            tipo: u32_en(bytes, 0)?,
            origen: u32_en(bytes, 4)?,
            dato: u64_en(bytes, 8)?,
            instante: u64_en(bytes, 16)? as i64,
        })
    }
}
