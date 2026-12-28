//! Servicio de capas de bloques: arma cifrado, RAID y volúmenes lógicos encima
//! de discos, particiones, rangos de una USB o memoria, en cualquier orden, y
//! ofrece el resultado **con el mismo protocolo que el servicio `disco`**, para
//! que `disco::Cliente` lo use sin cambios. Declaración: `docs/declaraciones/capas.md`.
//!
//! # Nodos
//! Todo lo que el servicio tiene es un nodo con un número: una base, un cifrado
//! abierto, un conjunto RAID, un grupo de volúmenes o un volumen abierto. Cada
//! nodo dice sobre qué nodos está. Se **ofrece** (LISTAR, LEER, ESCRIBIR…) el
//! nodo que es un aparato de bloques y no tiene nada encima; su número es el
//! «disco» del protocolo de `disco`.
//!
//! # Protocolo propio
//! Las operaciones desde la 100 empiezan con `Cabecera` y siguen con un cuerpo
//! (`codec`); la respuesta es `disco::Respuesta` y un cuerpo. Si `estado` no es
//! 0, el cuerpo es el texto completo de por qué (D-035). Las claves viajan en
//! el cuerpo y las dos partes borran su copia al usarla.

#![no_std]

extern crate alloc;

// Los módulos del servicio nombran a su propio crate como `capas::…`.
extern crate self as capas;

mod adaptadores;
mod cliente;
pub mod codec;
mod nodos;
mod operaciones;
mod servicio;

use biblioteca::{Canal, eprintln};

pub use cliente::{Cliente, ErrorCapas};

/// Nombre del canal de servicio (`papel::CANAL`) en el mensaje inicial.
pub const NOMBRE_CANAL: &str = "capas";

/// Operaciones propias (las de 1 a 11 son las de `disco::operacion`).
pub mod operacion {
    pub const PRIMERA: u32 = 100;
    pub const ARBOL: u32 = 100;
    pub const AGREGAR_BASE: u32 = 101;
    pub const CERRAR: u32 = 102;
    pub const RECONOCER: u32 = 103;
    pub const AVANCE: u32 = 104;
    pub const SINCRONIZAR: u32 = 105;
    pub const APAGAR: u32 = 106;
    pub const CIFRADO_FORMATEAR: u32 = 110;
    pub const CIFRADO_ABRIR: u32 = 111;
    pub const CIFRADO_AGREGAR_CLAVE: u32 = 112;
    pub const CIFRADO_QUITAR_CLAVE: u32 = 113;
    pub const CIFRADO_CAMBIAR_CLAVE: u32 = 114;
    pub const RAID_CREAR: u32 = 120;
    pub const RAID_ARMAR: u32 = 121;
    pub const RAID_MARCAR_FALLIDO: u32 = 122;
    pub const RAID_QUITAR: u32 = 123;
    pub const RAID_AGREGAR: u32 = 124;
    pub const RAID_COMPROBAR: u32 = 125;
    pub const RAID_CRECER: u32 = 126;
    /// Arma los volúmenes que hizo el firmware en unos discos: el de ese nombre, o
    /// todos.
    pub const RAID_FIRMWARE: u32 = 127;
    /// Los RAID del firmware que hay en los discos de una conexión con `disco`, y
    /// los ya armados. No escribe nada.
    pub const RAID_FIRMWARE_VER: u32 = 128;
    pub const GRUPO_CREAR: u32 = 130;
    pub const GRUPO_ABRIR: u32 = 131;
    pub const GRUPO_AGREGAR_FISICO: u32 = 132;
    pub const GRUPO_QUITAR_FISICO: u32 = 133;
    pub const GRUPO_MOVER: u32 = 134;
    pub const VOLUMEN_CREAR: u32 = 140;
    pub const VOLUMEN_BORRAR: u32 = 141;
    pub const VOLUMEN_RENOMBRAR: u32 = 142;
    pub const VOLUMEN_REDIMENSIONAR: u32 = 143;
    pub const VOLUMEN_INSTANTANEA: u32 = 144;
    pub const VOLUMEN_UNIR: u32 = 145;
    pub const VOLUMEN_ABRIR: u32 = 146;
}

/// Bits de `Cabecera::opciones`.
pub mod opciones {
    /// `AGREGAR_BASE`: la base admite escritura (sin esto es de solo lectura).
    pub const ESCRITURA: u32 = 1 << 0;
    /// Abrir de solo lectura (cifrado, conjunto, grupo, volumen).
    pub const SOLO_LECTURA: u32 = 1 << 1;
    /// Armar un conjunto degradado, o abrir un grupo al que le falta un físico.
    pub const INCOMPLETO: u32 = 1 << 2;
    /// `RAID_COMPROBAR`: corregir lo que no coincida.
    pub const REPARAR: u32 = 1 << 3;
    /// Armar un conjunto que quedó con escrituras a medias y sin un miembro: lo
    /// que se estaba escribiendo puede salir mal.
    pub const FORZAR: u32 = 1 << 4;
}

/// Qué es un nodo (`Entrada::clase`).
pub mod clase {
    pub const DISCO: u32 = 1;
    pub const USB: u32 = 2;
    pub const MEMORIA: u32 = 3;
    pub const CIFRADO: u32 = 4;
    pub const CONJUNTO: u32 = 5;
    pub const GRUPO: u32 = 6;
    pub const VOLUMEN: u32 = 7;

    pub fn nombre(c: u32) -> &'static str {
        match c {
            DISCO => "disco",
            USB => "usb",
            MEMORIA => "memoria",
            CIFRADO => "cifrado",
            CONJUNTO => "conjunto RAID",
            GRUPO => "grupo de volúmenes",
            VOLUMEN => "volumen",
            _ => "desconocido",
        }
    }
}

/// Qué se reconoció en un nodo (`RECONOCER`).
pub mod contenido {
    pub const NADA: u32 = 0;
    pub const CIFRADO: u32 = 1;
    pub const MIEMBRO_RAID: u32 = 2;
    pub const FISICO_LVM: u32 = 3;
    /// Un disco de un RAID hecho por el firmware.
    pub const RAID_FIRMWARE: u32 = 4;
}

/// Nivel de un conjunto (`OpcionesConjunto::nivel`).
pub mod nivel {
    pub const LINEAL: u32 = 100;
    pub const RAID0: u32 = 0;
    pub const RAID1: u32 = 1;
    pub const RAID4: u32 = 4;
    pub const RAID5: u32 = 5;
    pub const RAID6: u32 = 6;
    pub const RAID10: u32 = 10;
}

/// Cómo se formatea un cifrado. Cero en un campo es «lo de siempre».
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpcionesCifrado {
    /// Bytes del sector cifrado (512 o 4096).
    pub sector: u32,
    /// Costos de Argon2id.
    pub memoria_kib: u32,
    pub pasadas: u32,
    pub carriles: u32,
    /// Dónde empiezan los datos, desde el principio del nodo.
    pub datos_kib: u32,
}

/// Cómo se reparte un volumen nuevo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TipoVolumen {
    Lineal,
    Franjas { franjas: u32, trozo: u32 },
    Espejo { copias: u32 },
    /// Delgado en el depósito del grupo (si no hay ninguno, se crea uno).
    Delgado,
    /// Delgado dentro del depósito dado.
    DelgadoEn { deposito: alloc::string::String },
    /// Depósito de reserva delgada; el tamaño pedido es el de sus datos.
    Deposito { bytes_bloque: u32 },
    /// Como `Espejo`, sin diario: se resincroniza entero al abrirlo.
    EspejoSinDiario { copias: u32 },
}

/// Cabecera de una petición propia.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cabecera {
    pub operacion: u32,
    pub nodo: u32,
    pub opciones: u32,
}

/// Un nodo del árbol.
#[derive(Clone, Debug)]
pub struct Entrada {
    pub id: u32,
    /// `clase::*`.
    pub clase: u32,
    pub nombre: alloc::string::String,
    /// Bytes del aparato (0 si no es un aparato de bloques, como un grupo).
    pub bytes: u64,
    pub tamano_bloque: u32,
    pub solo_lectura: bool,
    /// Los nodos sobre los que está.
    pub abajo: alloc::vec::Vec<u32>,
    /// Los que están encima de él (si hay alguno, no se ofrece ni se cierra).
    pub encima: alloc::vec::Vec<u32>,
    /// Lo que la capa dice de sí.
    pub detalle: alloc::string::String,
}

/// Unos discos con volúmenes que hizo el firmware (`RAID_FIRMWARE_VER`).
#[derive(Clone, Debug, Default)]
pub struct GrupoFirmware {
    pub formato: alloc::string::String,
    /// `InfoDisco::indice` de cada uno.
    pub discos: alloc::vec::Vec<u32>,
    /// Series de los que esperan de repuesto.
    pub repuestos: alloc::vec::Vec<alloc::string::String>,
    pub volumenes: alloc::vec::Vec<VolumenFirmware>,
    /// Por qué no se pudo leer; entonces no hay volúmenes.
    pub fallo: alloc::string::String,
}

#[derive(Clone, Debug, Default)]
pub struct VolumenFirmware {
    pub nombre: alloc::string::String,
    pub nivel: alloc::string::String,
    pub bytes: u64,
    /// El nodo que lo tiene armado, o 0.
    pub nodo: u32,
    pub solo_lectura: bool,
    /// Cómo está, y qué pasa con cada lugar.
    pub estado: alloc::string::String,
    pub lugares: alloc::vec::Vec<alloc::string::String>,
    pub avance: Avance,
}

/// Cuánto falta del trabajo que un nodo hace a ratos.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Avance {
    pub hecho: u64,
    pub total: u64,
    pub terminado: bool,
}

/// Corre el servicio en el hilo que lo llama. `canal` es su primera conexión,
/// la que puede escribir. Vuelve cuando se pide `APAGAR` o se cierran todas las
/// conexiones, después de cerrar todo de arriba abajo.
pub fn servir(canal: Canal) -> i64 {
    match servicio::Servicio::iniciar(canal) {
        Ok(mut s) => s.atender(),
        Err(e) => {
            eprintln!("capas: no se pudo arrancar: {} ({:?})", e.nombre(), e);
            -(e as i64)
        }
    }
}
