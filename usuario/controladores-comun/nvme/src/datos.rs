//! Los datos de la especificación (NVM Express Base 1.4 y 2.0): registros,
//! códigos, y las estructuras de IDENTIFY y de los registros internos.

use alloc::string::String;
use alloc::vec::Vec;

use crate::{byte, le16, le32, le64};

/// Registros del controlador, en el BAR 0.
pub mod reg {
    /// Capacidades, 64 bits.
    pub const CAP: usize = 0x00;
    pub const VERSION: usize = 0x08;
    pub const CC: usize = 0x14;
    pub const CSTS: usize = 0x1c;
    /// Medidas de las colas de administración, y dónde están.
    pub const AQA: usize = 0x24;
    pub const ASQ: usize = 0x28;
    pub const ACQ: usize = 0x30;
    /// Plazos para estar listo (con `Capacidades::crwms`).
    pub const CRTO: usize = 0x68;
    pub const TIMBRES: usize = 0x1000;
}

pub mod cc {
    pub const ENCENDIDO: u32 = 1 << 0;
    /// Juego de órdenes: NVM (0), los que diga el aparato (6) o ninguno (7).
    pub const CSS_CSI: u32 = 6 << 4;
    pub const CSS_SOLO_ADMIN: u32 = 7 << 4;
    /// Aviso de apagado ordenado.
    pub const APAGAR: u32 = 1 << 14;
    pub const APAGAR_MASCARA: u32 = 3 << 14;
    /// Entradas de 64 bytes (2^6) y de 16 (2^4).
    pub const ENTRADAS: u32 = 6 << 16 | 4 << 20;
}

pub mod csts {
    pub const LISTO: u32 = 1 << 0;
    /// Error fatal: solo sale con un reinicio.
    pub const FATAL: u32 = 1 << 1;
    pub const APAGADO_MASCARA: u32 = 3 << 2;
    pub const APAGADO: u32 = 2 << 2;
    /// Detenido a propósito, mientras activa un firmware.
    pub const EN_PAUSA: u32 = 1 << 5;
}

/// Órdenes de administración.
pub mod admin {
    pub const BORRAR_SQ: u8 = 0x00;
    pub const CREAR_SQ: u8 = 0x01;
    pub const LEER_REGISTRO: u8 = 0x02;
    pub const BORRAR_CQ: u8 = 0x04;
    pub const CREAR_CQ: u8 = 0x05;
    pub const IDENTIFICAR: u8 = 0x06;
    pub const ABORTAR: u8 = 0x08;
    pub const PONER: u8 = 0x09;
    pub const PREGUNTAR: u8 = 0x0a;
    pub const EVENTO: u8 = 0x0c;
    pub const GESTION_ESPACIOS: u8 = 0x0d;
    pub const ACTIVAR_FIRMWARE: u8 = 0x10;
    pub const ATAR_ESPACIOS: u8 = 0x15;
    pub const SEGUIR_VIVO: u8 = 0x18;
    pub const FORMATEAR: u8 = 0x80;
    pub const SANEAR: u8 = 0x84;
}

/// Órdenes de E/S.
pub mod es {
    pub const VACIAR: u8 = 0x00;
    pub const ESCRIBIR: u8 = 0x01;
    pub const LEER: u8 = 0x02;
    pub const CEROS: u8 = 0x08;
    /// Dataset Management: el descarte.
    pub const GESTION_DATOS: u8 = 0x09;

    /// Bits de la palabra 12 al leer, escribir o poner ceros.
    pub const FUA: u32 = 1 << 30;
    /// Con ceros: puede además soltar los bloques.
    pub const LIBERAR: u32 = 1 << 25;
    /// El aparato pone y quita él los datos de protección.
    pub const PRACT: u32 = 1 << 29;
    pub const COMPROBAR_GUARDA: u32 = 1 << 28;
    pub const COMPROBAR_REFERENCIA: u32 = 1 << 26;
    /// Palabra 11 de Dataset Management.
    pub const DESCARTAR: u32 = 1 << 2;
}

/// Características, para `PONER` y `PREGUNTAR`.
pub mod caracteristica {
    pub const ENERGIA: u32 = 0x02;
    pub const CACHE: u32 = 0x06;
    pub const COLAS: u32 = 0x07;
    pub const EVENTOS: u32 = 0x0b;
    pub const APST: u32 = 0x0c;
    pub const MEMORIA: u32 = 0x0d;
    pub const HORA: u32 = 0x0e;
    pub const COMPORTAMIENTO: u32 = 0x16;
}

/// Registros internos, para `LEER_REGISTRO`.
pub mod registro {
    pub const ERRORES: u8 = 0x01;
    pub const SALUD: u8 = 0x02;
    pub const FIRMWARE: u8 = 0x03;
    pub const ESPACIOS: u8 = 0x04;
}

/// Qué se pide en IDENTIFY (CNS).
pub mod cns {
    pub const ESPACIO: u32 = 0x00;
    pub const CONTROLADOR: u32 = 0x01;
    pub const ACTIVOS: u32 = 0x02;
    pub const DESCRIPTORES: u32 = 0x03;
    /// Lo del controlador para el juego de órdenes NVM.
    pub const CONTROLADOR_NVM: u32 = 0x06;
}

/// Todos los espacios de nombres.
pub const TODOS: u32 = u32::MAX;
pub const VERSION_1_1: u32 = 0x0001_0100;
pub const VERSION_1_2: u32 = 0x0001_0200;
pub const VERSION_1_3: u32 = 0x0001_0300;

/// Una entrada de la cola de órdenes: 16 palabras de 32 bits.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sqe(pub [u32; 16]);

impl Sqe {
    pub fn nueva(codigo: u8, espacio: u32) -> Sqe {
        let mut s = Sqe::default();
        s.0[0] = u32::from(codigo);
        s.0[1] = espacio;
        s
    }

    /// Pone la palabra `n` (10 a 15 son las propias de cada orden).
    pub fn con(mut self, n: usize, valor: u32) -> Sqe {
        self.0[n] = valor;
        self
    }

    /// Los datos por PRP: las palabras 6 a 9.
    pub fn prp(mut self, uno: u64, dos: u64) -> Sqe {
        self.0[6] = uno as u32;
        self.0[7] = (uno >> 32) as u32;
        self.0[8] = dos as u32;
        self.0[9] = (dos >> 32) as u32;
        self
    }

    /// Los datos por un descriptor SGL en las mismas palabras.
    pub fn sgl(mut self, d: [u32; 4]) -> Sqe {
        self.0[0] |= 1 << 14;
        self.0[6..10].copy_from_slice(&d);
        self
    }
}

/// Descriptores SGL: datos, y el último segmento de una lista.
pub const SGL_DATOS: u8 = 0x00;
pub const SGL_LISTA: u8 = 0x30;

pub fn descriptor_sgl(tipo: u8, bus: u64, largo: u32) -> [u32; 4] {
    [bus as u32, (bus >> 32) as u32, largo, u32::from(tipo) << 24]
}

/// Lo que dice el registro CAP.
#[derive(Clone, Copy, Debug, Default)]
pub struct Capacidades {
    /// Entradas máximas de una cola.
    pub entradas: u32,
    /// Plazo para encender o apagar, en ms.
    pub plazo_ms: u64,
    /// Bytes entre dos timbres.
    pub paso_timbre: usize,
    pub nvm: bool,
    pub otros_juegos: bool,
    pub solo_admin: bool,
    /// La página más chica que usa, como potencia de dos.
    pub pagina_minima: u32,
    /// Trae el registro CRTO.
    pub crwms: bool,
}

impl Capacidades {
    pub fn de(cap: u64) -> Capacidades {
        Capacidades {
            entradas: (cap & 0xffff) as u32 + 1,
            plazo_ms: (cap >> 24 & 0xff) * 500,
            paso_timbre: 4 << (cap >> 32 & 0xf),
            nvm: cap >> 37 & 1 != 0,
            otros_juegos: cap >> 43 & 1 != 0,
            solo_admin: cap >> 44 & 1 != 0,
            pagina_minima: 12 + (cap >> 48 & 0xf) as u32,
            crwms: cap >> 59 & 1 != 0,
        }
    }
}

/// Un texto de IDENTIFY: ASCII con espacios al final.
pub fn texto(b: &[u8], d: usize, largo: usize) -> String {
    let b = b.get(d..d.saturating_add(largo)).unwrap_or(&[]);
    let s: String = b.iter().map(|&c| if (0x20..0x7f).contains(&c) { char::from(c) } else { ' ' }).collect();
    String::from(s.trim())
}

/// Un estado de energía.
#[derive(Clone, Copy, Debug, Default)]
pub struct EstadoEnergia {
    /// Atiende órdenes en él.
    pub trabaja: bool,
    /// Microsegundos en entrar y en salir.
    pub entrar_us: u32,
    pub salir_us: u32,
}

/// Lo que se usa de IDENTIFY del controlador.
#[derive(Clone, Debug, Default)]
pub struct IdControlador {
    pub fabricante: u16,
    pub serie: String,
    pub modelo: String,
    pub firmware: String,
    /// Puede haber otro camino al mismo disco (CMIC).
    pub compartido: u8,
    /// Bytes por orden como potencia de dos de la página mínima; 0 sin límite.
    pub mdts: u8,
    pub numero: u16,
    pub version: u32,
    /// Microsegundos que tarda en apagarse.
    pub apagado_us: u32,
    pub eventos: u32,
    /// 1 de E/S, 2 de descubrimiento, 3 de administración; 0 no lo dice.
    pub tipo: u8,
    /// Demoras antes de reintentar, en décimas de segundo.
    pub demoras: [u16; 3],
    /// Abortos a la vez.
    pub abortos: u32,
    /// Entradas que guarda en su registro de errores.
    pub registro_errores: usize,
    pub apst: bool,
    pub energia: Vec<EstadoEnergia>,
    /// Kelvin.
    pub temperatura_aviso: u16,
    pub temperatura_critica: u16,
    /// Lo que tarda en activar un firmware, en décimas de segundo.
    pub activacion: u16,
    /// Memoria del equipo que querría y la mínima, en páginas de 4 KiB; el menor
    /// trozo, igual, y cuántos trozos.
    pub memoria: u32,
    pub memoria_minima: u32,
    pub memoria_trozo: u32,
    pub memoria_trozos: u16,
    pub espacios: u32,
    pub descarta: bool,
    pub pone_ceros: bool,
    pub lleva_hora: bool,
    pub cache: bool,
    /// Sectores (menos uno) que escribe enteros aunque se corte la corriente.
    pub atomico: u16,
    /// 1 admite SGL de cualquier largo, 2 de a 4 bytes, 0 no admite.
    pub sgl: u8,
}

impl IdControlador {
    pub fn de(b: &[u8]) -> IdControlador {
        let cuantos = usize::from(byte(b, 263)).min(31) + 1;
        let oncs = le16(b, 520);
        IdControlador {
            fabricante: le16(b, 0),
            serie: texto(b, 4, 20),
            modelo: texto(b, 24, 40),
            firmware: texto(b, 64, 8),
            compartido: byte(b, 76),
            mdts: byte(b, 77),
            numero: le16(b, 78),
            version: le32(b, 80),
            apagado_us: le32(b, 88),
            eventos: le32(b, 92),
            tipo: byte(b, 111),
            demoras: [le16(b, 128), le16(b, 130), le16(b, 132)],
            abortos: u32::from(byte(b, 258)) + 1,
            registro_errores: usize::from(byte(b, 262)) + 1,
            apst: byte(b, 265) & 1 != 0,
            energia: (0..cuantos)
                .map(|n| {
                    let d = 2048 + 32 * n;
                    EstadoEnergia { trabaja: byte(b, d + 3) & 2 == 0, entrar_us: le32(b, d + 4), salir_us: le32(b, d + 8) }
                })
                .collect(),
            temperatura_aviso: le16(b, 266),
            temperatura_critica: le16(b, 268),
            activacion: le16(b, 270),
            memoria: le32(b, 272),
            memoria_minima: le32(b, 276),
            memoria_trozo: le32(b, 332),
            memoria_trozos: le16(b, 336),
            espacios: le32(b, 516),
            descarta: oncs & 1 << 2 != 0,
            pone_ceros: oncs & 1 << 3 != 0,
            lleva_hora: oncs & 1 << 6 != 0,
            cache: byte(b, 525) & 1 != 0,
            atomico: le16(b, 528),
            sgl: (le32(b, 536) & 3) as u8,
        }
    }
}

/// Límites propios del juego NVM (CNS 6); en 0 lo que no dice.
#[derive(Clone, Copy, Debug, Default)]
pub struct LimitesNvm {
    /// Ceros por orden, como potencia de dos de la página mínima.
    pub ceros: u8,
    /// Descarte: rangos, sectores por rango y sectores por orden.
    pub rangos: u8,
    pub por_rango: u32,
    pub por_orden: u64,
}

impl LimitesNvm {
    pub fn de(b: &[u8]) -> LimitesNvm {
        LimitesNvm { ceros: byte(b, 1), rangos: byte(b, 3), por_rango: le32(b, 4), por_orden: le64(b, 8) }
    }
}

/// Lo que se usa de IDENTIFY de un espacio de nombres.
#[derive(Clone, Copy, Debug, Default)]
pub struct IdEspacio {
    pub sectores: u64,
    /// Bytes de un sector como potencia de dos, y de metadatos por sector.
    pub potencia: u8,
    pub metadatos: u16,
    /// Los metadatos van detrás de cada sector y no aparte.
    pub metadatos_seguidos: bool,
    /// Tipo de protección en uso; 0 ninguna.
    pub proteccion: u8,
    /// Lo descartado se lee en ceros.
    pub descarte_en_ceros: bool,
    /// Los ceros pueden además soltar los bloques.
    pub ceros_liberan: bool,
    /// Sectores en que conviene partir; 0 no lo dice.
    pub frontera: u16,
    /// Granularidad (base 1) de escritura y de descarte, y el
    /// tamaño que conviene; 0 no lo dice.
    pub escritura: u32,
    pub descarte: u32,
    pub conviene: u32,
    pub atomico: u32,
    pub solo_lectura: bool,
    pub nguid: [u8; 16],
    pub eui64: [u8; 8],
}

impl IdEspacio {
    pub fn de(b: &[u8]) -> IdEspacio {
        let nsfeat = byte(b, 24);
        let flbas = byte(b, 26);
        // Los bits altos del índice solo valen con más de 16 formatos.
        let alto = if byte(b, 25) >= 16 { usize::from(flbas >> 5 & 3) << 4 } else { 0 };
        let formato = 128 + 4 * (usize::from(flbas & 0xf) | alto);
        let sugiere = |d: usize| if nsfeat & 1 << 4 != 0 { u32::from(le16(b, d)) + 1 } else { 0 };
        let dlfeat = byte(b, 33);
        IdEspacio {
            sectores: le64(b, 0),
            potencia: byte(b, formato + 2),
            metadatos: le16(b, formato),
            metadatos_seguidos: flbas & 1 << 4 != 0,
            proteccion: byte(b, 29) & 7,
            descarte_en_ceros: dlfeat & 7 == 1,
            ceros_liberan: dlfeat & 1 << 3 != 0,
            frontera: le16(b, 46),
            escritura: sugiere(64),
            descarte: sugiere(68),
            conviene: sugiere(72),
            atomico: if nsfeat & 1 << 1 != 0 { u32::from(le16(b, 36)) + 1 } else { 0 },
            solo_lectura: byte(b, 99) & 1 != 0,
            nguid: b.get(104..).and_then(|b| b.first_chunk()).copied().unwrap_or_default(),
            eui64: b.get(120..).and_then(|b| b.first_chunk()).copied().unwrap_or_default(),
        }
    }
}

/// Los descriptores de un espacio (CNS 3): su identificador y su juego de órdenes.
#[derive(Clone, Debug, Default)]
pub struct Descriptores {
    pub nguid: Option<[u8; 16]>,
    pub eui64: Option<[u8; 8]>,
    pub uuid: Option<[u8; 16]>,
    pub juego: u8,
}

impl Descriptores {
    pub fn de(b: &[u8]) -> Descriptores {
        let mut r = Descriptores::default();
        let mut d = 0;
        while d + 4 <= b.len() {
            let (tipo, largo) = (byte(b, d), usize::from(byte(b, d + 1)));
            if largo == 0 {
                break;
            }
            let v = b.get(d + 4..d + 4 + largo).unwrap_or(&[]);
            match tipo {
                1 => r.eui64 = v.first_chunk().copied(),
                2 => r.nguid = v.first_chunk().copied(),
                3 => r.uuid = v.first_chunk().copied(),
                4 => r.juego = byte(v, 0),
                _ => {}
            }
            d += 4 + largo;
        }
        r
    }
}
