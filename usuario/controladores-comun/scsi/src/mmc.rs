//! Unidades ópticas (MMC): sus órdenes y sus respuestas. Leer datos es el
//! `cdb::leer` de cualquier disco, con sectores de 2048 bytes.

use alloc::vec::Vec;

use crate::cdb::Cdb;
use crate::{be16, be32, byte};

/// El índice del disco (READ TOC). `formato` 0: las pistas; 1: la última sesión.
pub fn leer_indice(formato: u8, pista: u8, largo: u16) -> Cdb {
    Cdb::de::<10>(0x43).con(2, formato & 0xf).con(6, pista).con16(7, largo)
}

/// Lo que trae grabado un CD virgen: dónde empieza su entrada, sus velocidades.
pub fn leer_atip(largo: u16) -> Cdb {
    Cdb::de::<10>(0x43).con(1, 2).con(2, 4).con16(7, largo)
}

/// El plano de una sesión que se graba de una vez (SEND CUE SHEET).
pub fn mandar_plano(largo: u32) -> Cdb {
    Cdb::de::<10>(0x5d).con24(6, largo)
}

/// Lo que sabe hacer con el disco puesto. `solo_esta`: nada más la
/// característica `desde`, en vez de todas a partir de ella.
pub fn configuracion(solo_esta: bool, desde: u16, largo: u16) -> Cdb {
    Cdb::de::<10>(0x46).con(1, u8::from(solo_esta) << 1).con16(2, desde).con16(7, largo)
}

/// Qué pasó (GET EVENT STATUS NOTIFICATION, preguntando). Sirve aunque no haya
/// disco y no consume la «atención» pendiente.
pub fn eventos_medio(largo: u16) -> Cdb {
    Cdb::de::<10>(0x4a).con(1, 1).con(4, 1 << 4).con16(7, largo)
}

pub fn informacion_disco(largo: u16) -> Cdb {
    Cdb::de::<10>(0x51).con16(7, largo)
}

/// `pista`: 0xff es la que está abierta.
pub fn informacion_pista(pista: u32, largo: u16) -> Cdb {
    Cdb::de::<10>(0x52).con(1, 1).con32(2, pista).con16(7, largo)
}

pub fn reservar_pista(sectores: u32) -> Cdb {
    Cdb::de::<10>(0x53).con32(5, sectores)
}

/// Ajusta la potencia del láser antes de grabar.
pub fn ajustar_potencia() -> Cdb {
    Cdb::de::<10>(0x54).con(1, 1)
}

/// `funcion`: 1 cierra la pista y 2 la sesión. Vuelve enseguida si `ya`.
pub fn cerrar(ya: bool, funcion: u8, pista: u16) -> Cdb {
    Cdb::de::<10>(0x5b).con(1, u8::from(ya)).con(2, funcion & 7).con16(4, pista)
}

pub fn capacidad_bufer() -> Cdb {
    Cdb::de::<10>(0x5c).con16(7, 12)
}

/// Borra un disco regrabable: entero o solo el índice (`rapido`).
pub fn borrar(ya: bool, rapido: bool) -> Cdb {
    Cdb::de::<12>(0xa1).con(1, u8::from(ya) << 4 | u8::from(rapido))
}

/// Estructura de un DVD o, con `blu_ray`, de un BD.
pub fn estructura(blu_ray: bool, direccion: u32, capa: u8, formato: u8, largo: u16) -> Cdb {
    Cdb::de::<12>(0xad).con(1, u8::from(blu_ray)).con32(2, direccion).con(6, capa).con(7, formato).con16(8, largo)
}

/// En kB/s; 0xffff es lo más rápido.
pub fn velocidad_cd(leer: u16, grabar: u16) -> Cdb {
    Cdb::de::<12>(0xbb).con16(2, leer).con16(4, grabar)
}

/// Sectores enteros de un CD, de cualquier tipo (audio digital y todo lo que no
/// es de 2048 bytes). `campos`: qué partes del sector; 0x10 los datos de usuario,
/// 0xf8 los 2352 bytes. `subcanal`: 0 ninguno, 2 el Q.
pub fn leer_cd(lba: u32, sectores: u32, campos: u8, subcanal: u8) -> Cdb {
    Cdb::de::<12>(0xbe).con32(2, lba).con24(6, sectores).con(9, campos).con(10, subcanal & 7)
}

/// Cambiador: pone o saca el disco de una ranura.
pub fn cambiar_disco(cargar: bool, ranura: u8) -> Cdb {
    Cdb::de::<12>(0xa6).con(4, 2 | u8::from(cargar)).con(8, ranura)
}

pub fn estado_mecanismo(largo: u16) -> Cdb {
    Cdb::de::<12>(0xbd).con16(8, largo)
}

/// Capacidades con que se puede formatear el disco puesto.
pub fn capacidades_formato(largo: u16) -> Cdb {
    Cdb::de::<10>(0x23).con16(7, largo)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pista {
    /// 0xaa es la salida: donde terminan los datos.
    pub numero: u8,
    pub datos: bool,
    pub lba: u32,
}

pub const PISTA_SALIDA: u8 = 0xaa;

/// Las pistas de READ TOC con formato 0.
pub fn pistas(b: &[u8]) -> Vec<Pista> {
    let fin = b.len().min(2 + usize::from(be16(b, 0)));
    b.get(4..fin)
        .unwrap_or(&[])
        .chunks_exact(8)
        .map(|p| Pista { numero: p[2], datos: p[1] & 4 != 0, lba: be32(p, 4) })
        .collect()
}

/// Lo que dice GET CONFIGURATION del disco puesto.
#[derive(Clone, Debug, Default)]
pub struct Configuracion {
    /// Perfil actual; 0 si no hay disco.
    pub perfil: u16,
    /// Los perfiles que admite la unidad.
    pub perfiles: Vec<u16>,
    /// Características vigentes ahora.
    pub vigentes: Vec<u16>,
}

impl Configuracion {
    pub fn leer(b: &[u8]) -> Configuracion {
        let mut c = Configuracion { perfil: be16(b, 6), ..Configuracion::default() };
        let fin = b.len().min(usize::try_from(be32(b, 0)).unwrap_or(usize::MAX).saturating_add(4));
        let mut d = 8;
        while d + 4 <= fin {
            let (codigo, largo) = (be16(b, d), usize::from(b[d + 3]));
            if b[d + 2] & 1 != 0 {
                c.vigentes.push(codigo);
            }
            if codigo == 0 {
                let lista = b.get(d + 4..(d + 4 + largo).min(fin)).unwrap_or(&[]);
                c.perfiles.extend(lista.chunks_exact(4).map(|p| be16(p, 0)));
            }
            d += 4 + largo;
        }
        c
    }
}

pub fn nombre_perfil(perfil: u16) -> &'static str {
    match perfil {
        0x0000 => "sin disco",
        0x0001 | 0x0002 => "disco extraíble",
        0x0008 => "CD-ROM",
        0x0009 => "CD-R",
        0x000a => "CD-RW",
        0x0010 => "DVD-ROM",
        0x0011 => "DVD-R",
        0x0012 => "DVD-RAM",
        0x0013 => "DVD-RW (sobrescritura)",
        0x0014 => "DVD-RW (secuencial)",
        0x0015 | 0x0016 => "DVD-R DL",
        0x001a => "DVD+RW",
        0x001b => "DVD+R",
        0x002a => "DVD+RW DL",
        0x002b => "DVD+R DL",
        0x0040 => "BD-ROM",
        0x0041 => "BD-R (secuencial)",
        0x0042 => "BD-R (aleatorio)",
        0x0043 => "BD-RE",
        0x0050 => "HD DVD-ROM",
        0x0051 => "HD DVD-R",
        0x0052 => "HD DVD-RAM",
        _ => "perfil desconocido",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventoMedio {
    Ninguno,
    /// Apretaron el botón de expulsar.
    PidenExpulsar,
    Nuevo,
    Retirado,
    Cambiado,
}

/// Evento, si la bandeja está abierta y si hay disco. `None` si la unidad no da
/// eventos de medio.
pub fn evento_medio(b: &[u8]) -> Option<(EventoMedio, bool, bool)> {
    // Bit 7: no hay ninguno que informar; bits 0-2: la clase (4 = medio).
    if b.len() < 6 || b[2] & 0x80 != 0 || b[2] & 7 != 4 {
        return None;
    }
    let evento = match b[4] & 0xf {
        1 => EventoMedio::PidenExpulsar,
        2 => EventoMedio::Nuevo,
        3 => EventoMedio::Retirado,
        4 => EventoMedio::Cambiado,
        _ => EventoMedio::Ninguno,
    };
    Some((evento, b[5] & 1 != 0, b[5] & 2 != 0))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Disco {
    pub regrabable: bool,
    /// 0 en blanco, 1 abierto, 2 cerrado, 3 otro.
    pub estado: u8,
    pub sesiones: u16,
    pub primera_pista_ultima: u16,
    pub ultima_pista: u16,
}

pub fn disco(b: &[u8]) -> Option<Disco> {
    let par = |alto: usize, bajo: usize| u16::from(byte(b, alto)) << 8 | u16::from(byte(b, bajo));
    (b.len() >= 12).then(|| Disco {
        regrabable: b[2] & 0x10 != 0,
        estado: b[2] & 3,
        sesiones: par(9, 4),
        primera_pista_ultima: par(10, 5),
        ultima_pista: par(11, 6),
    })
}

/// Una pista de READ TRACK INFORMATION.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DetallePista {
    pub en_blanco: bool,
    pub por_paquetes: bool,
    pub comienzo: u32,
    /// Dónde se sigue grabando, si vale.
    pub siguiente: Option<u32>,
    pub libres: u32,
    pub sectores: u32,
}

pub fn detalle_pista(b: &[u8]) -> Option<DetallePista> {
    (b.len() >= 28).then(|| DetallePista {
        en_blanco: b[6] & 0x40 != 0,
        por_paquetes: b[6] & 0x20 != 0,
        comienzo: be32(b, 8),
        siguiente: (b[7] & 1 != 0).then(|| be32(b, 12)),
        libres: be32(b, 16),
        sectores: be32(b, 24),
    })
}
