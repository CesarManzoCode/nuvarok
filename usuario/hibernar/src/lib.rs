//! Hibernar: el protocolo del servicio `hibernar` y el cliente que lo habla.
//!
//! El servicio (`main.rs`) escribe la imagen de hibernación (S4) que toma el
//! núcleo en la partición GPT de hibernación de Nuvarok
//! (`comun::hibernacion::GUID_PARTICION`), por el servicio `disco`, y entra a
//! S4. Nunca escribe en otra partición. Declaración:
//! `docs/declaraciones/hibernar.md`; mecanismo del núcleo y formato:
//! `docs/declaraciones/hibernacion.md`.
//!
//! # Protocolo
//! Por un canal con el servicio, con `CanalLlamar`. Petición de 16 bytes
//! (`orden: u32`, `a: u32`, `b: u64`, a veces una manija); respuesta de 16
//! bytes (`resultado: i64` = 0 o `-(Error)`, `valor: u64`) más los extra.
//! Todo en little endian.
//!
//! | Orden | Petición | Respuesta |
//! |---|---|---|
//! | `BUSCAR` | — | `Particion` de la partición hallada; `NoEncontrado` si no hay (solo lee la GPT) |
//! | `HIBERNAR` | — | 0 = aceptada (el servicio hiberna después de responder); `NoEncontrado` sin partición, sin tocar nada; `Ocupado` si ya hiberna |
//! | `ESTADO` | — | `Estado` |
//! | `NO_CONGELAR` | manija de un proceso (`LEER`) | cuántos procesos quedan sin congelar; solo por la conexión de control |
//! | `CONECTAR` | manija de canal | — ; ese canal queda como otra conexión (sin `NO_CONGELAR`) |
//!
//! `HIBERNAR` responde antes de hibernar a propósito: quien la pide (por
//! ejemplo `politica-energia`) tiene que seguir leyendo sus eventos de
//! energía para dar su conformidad al aviso `SUSPENDIENDO` que el núcleo
//! manda al preparar la instantánea. El resultado final queda en `Estado`
//! (y en pantalla si algo falla).

#![no_std]

extern crate alloc;

use alloc::vec::Vec;
use core::mem::size_of;

use biblioteca as nv;
use nv::canal::Adjunto;
use nv::tiempo::Duracion;
use nv::{Canal, Error, Manija};

pub use disco::{Plano, bytes_de, fijar_texto, leer, texto};

/// Nombre del archivo en el paquete de arranque.
pub const NOMBRE_ARCHIVO: &str = "hibernar.elf";
/// Nombre del proceso.
pub const NOMBRE_PROCESO: &str = "hibernar";
/// Nombre del canal del servicio (`papel::CANAL`) y con el que se lo conoce.
pub const NOMBRE_CANAL: &str = "hibernar";

/// Lo que recibe en su mensaje inicial.
pub mod entrega {
    /// Canal de control (`papel::CANAL`): el primer cliente, el único que
    /// puede usar `NO_CONGELAR`.
    pub const CONTROL: &str = "hibernar";
    /// Recurso con la parte `Hibernacion` (`papel::RECURSO`, índice
    /// `TipoRecurso::Hibernacion`).
    pub const HIBERNACION: &str = "hibernacion";
    /// Conexión con todos los derechos con el servicio `disco` (`papel::CANAL`).
    pub const DISCO: &str = "disco";
}

/// Órdenes de un cliente.
pub mod orden {
    pub const BUSCAR: u32 = 1;
    pub const HIBERNAR: u32 = 2;
    pub const ESTADO: u32 = 3;
    pub const NO_CONGELAR: u32 = 4;
    pub const CONECTAR: u32 = 5;
}

/// En qué paso está (o en cuál falló) la hibernación (`Estado::fase`).
pub mod fase {
    pub const REPOSO: u64 = 0;
    pub const BUSCANDO: u64 = 1;
    pub const PREPARANDO: u64 = 2;
    /// Borrando la firma vieja de la página 0 antes de escribir.
    pub const BORRANDO_FIRMA: u64 = 3;
    pub const ESCRIBIENDO_DATOS: u64 = 4;
    pub const VACIANDO_DATOS: u64 = 5;
    pub const ESCRIBIENDO_ENCABEZADO: u64 = 6;
    pub const VACIANDO_ENCABEZADO: u64 = 7;
    pub const COMPROBANDO_ENCABEZADO: u64 = 8;
    pub const ENTRANDO: u64 = 9;
    pub const CANCELANDO: u64 = 10;

    pub const fn nombre(f: u64) -> &'static str {
        match f {
            REPOSO => "en reposo",
            BUSCANDO => "buscando la partición",
            PREPARANDO => "preparando la instantánea",
            BORRANDO_FIRMA => "borrando la firma anterior",
            ESCRIBIENDO_DATOS => "escribiendo índice y datos",
            VACIANDO_DATOS => "vaciando la caché tras los datos",
            ESCRIBIENDO_ENCABEZADO => "escribiendo el encabezado",
            VACIANDO_ENCABEZADO => "vaciando la caché tras el encabezado",
            COMPROBANDO_ENCABEZADO => "comprobando el encabezado escrito",
            ENTRANDO => "entrando a S4",
            CANCELANDO => "cancelando",
            _ => "desconocida",
        }
    }
}

/// Bytes de una petición.
pub const BYTES_PETICION: usize = 16;
/// Bytes de la cabecera de una respuesta.
pub const BYTES_RESPUESTA: usize = 16;

/// La partición de hibernación hallada.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Particion {
    /// Número de disco del servicio `disco`.
    pub disco: u32,
    /// Índice de la entrada en la GPT.
    pub indice: u32,
    /// Bytes de un sector lógico del disco.
    pub sector: u32,
    /// Discos revisados.
    pub discos_revisados: u32,
    pub primer_lba: u64,
    pub ultimo_lba: u64,
    /// Bytes de la partición.
    pub capacidad: u64,
    /// Otras particiones de hibernación que se hallaron y no se usan.
    pub otras: u64,
    pub modelo: [u8; 40],
    pub nombre: [u8; 72],
}

/// Estado del servicio y de la última hibernación.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Estado {
    /// `fase::*` actual (o `REPOSO`).
    pub fase: u64,
    /// Fase en la que falló la última hibernación (`REPOSO` si no falló).
    pub fase_fallo: u64,
    /// Resultado de la última hibernación: 0, `-(Error)`, o 1 = restaurada.
    pub ultimo_resultado: i64,
    /// Hibernaciones pedidas, intentadas (con partición) y restauradas.
    pub pedidas: u64,
    pub intentadas: u64,
    pub restauradas: u64,
    /// Bytes escritos en la partición en la última hibernación.
    pub bytes_escritos: u64,
    /// `Encabezado::identificador` de la última imagen tomada.
    pub identificador: u64,
    /// Procesos que no se congelan, además de este servicio.
    pub no_congelar: u64,
    /// 1 si tiene conexión con el servicio `disco`.
    pub con_disco: u64,
}

/// `Estado::ultimo_resultado` de una hibernación que volvió restaurada.
pub const RESULTADO_RESTAURADA: i64 = 1;

macro_rules! en_ceros {
    ($($t:ty),*) => {$(
        impl Default for $t {
            fn default() -> $t {
                // SEGURIDAD: `repr(C)` de enteros y arreglos de enteros; todo
                // en ceros es un valor válido.
                unsafe { core::mem::zeroed() }
            }
        }
        // SEGURIDAD: `repr(C)`, solo enteros, sin relleno implícito (el
        // tamaño se comprueba abajo).
        unsafe impl Plano for $t {}
    )*};
}

en_ceros!(Particion, Estado);

const _: () = {
    assert!(size_of::<Particion>() == 160);
    assert!(size_of::<Estado>() == 80);
};

impl Particion {
    pub fn modelo(&self) -> &str {
        texto(&self.modelo)
    }

    pub fn nombre(&self) -> &str {
        texto(&self.nombre)
    }
}

fn u32_en(bytes: &[u8], desde: usize) -> Option<u32> {
    let b = bytes.get(desde..desde + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u64_en(bytes: &[u8], desde: usize) -> Option<u64> {
    let b = bytes.get(desde..desde + 8)?;
    let mut a = [0u8; 8];
    a.copy_from_slice(b);
    Some(u64::from_le_bytes(a))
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
        return match nv::interfaz::resultado(codigo) {
            Ok(_) => Err(Error::FormatoInvalido),
            Err(e) => Err(e),
        };
    }
    Ok((valor, &bytes[BYTES_RESPUESTA..]))
}

/// Cuánto se espera cada respuesta. `BUSCAR` y `HIBERNAR` leen la tabla GPT
/// de cada disco antes de responder.
pub const ESPERA_RESPUESTA: Duracion = Duracion::desde_s(60);

/// Una conexión con el servicio.
#[derive(Debug)]
pub struct Cliente {
    canal: Canal,
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal }
    }

    pub fn canal(&self) -> &Canal {
        &self.canal
    }

    fn llamar(&self, orden_pedida: u32, a: u32, b: u64, adjunta: Option<&Manija>) -> Result<(u64, Vec<u8>), Error> {
        let bytes = peticion(orden_pedida, a, b);
        let plazo = nv::tiempo::plazo_en(ESPERA_RESPUESTA);
        let mensaje = match adjunta {
            Some(m) => self.canal.llamar_con_manijas(&bytes, &[Adjunto::igual(m)], plazo)?,
            None => self.canal.llamar(&bytes, plazo)?,
        };
        let (valor, extra) = leer_respuesta(&mensaje.datos)?;
        Ok((valor, extra.to_vec()))
    }

    /// Busca la partición de hibernación (solo lee).
    pub fn buscar(&self) -> Result<Particion, Error> {
        let (_, extra) = self.llamar(orden::BUSCAR, 0, 0, None)?;
        leer::<Particion>(&extra)
    }

    /// Pide hibernar. `Ok` = aceptada: el servicio hiberna después de
    /// responder (la máquina se apaga si todo sale bien). `NoEncontrado` si no
    /// hay partición (no se tocó nada).
    pub fn hibernar(&self) -> Result<(), Error> {
        self.llamar(orden::HIBERNAR, 0, 0, None).map(|_| ())
    }

    pub fn estado(&self) -> Result<Estado, Error> {
        let (_, extra) = self.llamar(orden::ESTADO, 0, 0, None)?;
        leer::<Estado>(&extra)
    }

    /// Agrega un proceso que no se congela (el manejador de disco y el
    /// proceso que lo hospede). Solo por la conexión de control.
    pub fn no_congelar(&self, proceso: &Manija) -> Result<u64, Error> {
        self.llamar(orden::NO_CONGELAR, 0, 0, Some(proceso)).map(|(v, _)| v)
    }

    /// Abre otra conexión con el servicio y devuelve su otro extremo, para
    /// dárselo a otro programa.
    pub fn conectar_canal(&self) -> Result<Canal, Error> {
        let (nuestro, suyo) = Canal::crear()?;
        self.llamar(orden::CONECTAR, 0, 0, Some(&suyo))?;
        Ok(nuestro)
    }
}
