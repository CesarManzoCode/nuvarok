//! El servicio de impresión y escaneo (`impresion.elf`): impresoras por USB y por
//! red (IPP, IPPS, LPD y puerto 9100), escáneres (eSCL, WSD y SANE por red), sus
//! colas de trabajos y su búsqueda en la red (mDNS y WS-Discovery).
//!
//! Los programas lo usan con [`Cliente`]: órdenes de texto, la entrega de un
//! documento y la lectura de lo escaneado.

#![no_std]

extern crate alloc;

pub mod protocolo;

mod autenticar;
mod buscar;
mod consulta;
mod documento;
mod equipos;
mod escaner;
mod flujo;
mod guardado;
mod http;
mod ipp;
mod local;
mod lpd;
mod paralelo;
mod servicio;
mod trabajos;
mod uri;
mod xml;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::Canal;
use nv::tiempo::{Duracion, Instante};

use protocolo::{MAX_CUERPO, armar, operacion, partir};

pub use guardado::ESTADO as ARCHIVO_GUARDADO;
pub use servicio::servir;

/// El canal con el que se llega al servicio.
pub const NOMBRE_CANAL: &str = "impresion";
/// El de su conexión con el administrador de aparatos.
pub const NOMBRE_CANAL_ADMINISTRADOR: &str = "administrador";

/// Lo que se espera cada respuesta: una búsqueda o un equipo lento tardan.
const PLAZO: Duracion = Duracion::desde_s(90);

/// Le da al servicio dónde guardar sus equipos y su cola, sin esperar respuesta:
/// `primera` es la conexión de quien lo arrancó (o la que él unió) y `archivos`,
/// una conexión nueva con `archivos` que pueda escribir en `/sistema`.
pub fn dar_almacen(primera: &Canal, archivos: Canal) -> Result<(), String> {
    // Las respuestas de las veces anteriores.
    while primera.leer().is_ok() {}
    let mut pedido = [0u8; 8];
    pedido[4..].copy_from_slice(&operacion::ALMACEN.to_le_bytes());
    primera
        .escribir_moviendo(&pedido, alloc::vec![archivos.en_manija()])
        .map_err(|e| format!("CanalEscribir: {} ({:?})", e.error.nombre(), e.error))
}

/// Le da al servicio su conexión con `buses` para los puertos paralelo, sin esperar
/// respuesta; `primera`, como en [`dar_almacen`].
pub fn dar_buses(primera: &Canal, buses: Canal) -> Result<(), String> {
    while primera.leer().is_ok() {}
    let mut pedido = [0u8; 8];
    pedido[4..].copy_from_slice(&operacion::BUSES.to_le_bytes());
    primera
        .escribir_moviendo(&pedido, alloc::vec![buses.en_manija()])
        .map_err(|e| format!("CanalEscribir: {} ({:?})", e.error.nombre(), e.error))
}

/// Una conexión con el servicio.
pub struct Cliente {
    canal: Canal,
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal }
    }

    fn llamar(&self, operacion: u32, cuerpo: &[u8]) -> Result<Vec<u8>, String> {
        let m = self
            .canal
            .llamar(&armar(operacion, cuerpo), Instante::ahora().mas(PLAZO).plazo())
            .map_err(|e| format!("el servicio de impresión no contestó: {} ({:?})", e.nombre(), e))?;
        let Some((estado, respuesta)) = partir(&m.datos) else {
            return Err(String::from("el servicio de impresión contestó algo que no se entiende"));
        };
        if estado != 0 {
            let texto = String::from_utf8_lossy(respuesta);
            return Err(if texto.is_empty() {
                format!("el servicio de impresión contestó el error {}", estado as i32)
            } else {
                texto.into_owned()
            });
        }
        Ok(respuesta.to_vec())
    }

    /// Manda una orden y devuelve su respuesta. Las órdenes, con sus opciones, se
    /// ven con `ayuda`.
    pub fn orden(&self, linea: &str) -> Result<String, String> {
        if linea.len() > MAX_CUERPO {
            return Err(String::from("la orden es demasiado larga"));
        }
        self.llamar(operacion::ORDEN, linea.as_bytes()).map(|r| String::from_utf8_lossy(&r).into_owned())
    }

    /// Imprime `documento` según `opciones` (lo que sigue a `imprimir` en la orden:
    /// «- formato=texto copias=2»). Devuelve el número del trabajo.
    pub fn imprimir(&self, opciones: &str, documento: &[u8]) -> Result<u32, String> {
        let respuesta = self.orden(&format!("imprimir {}", opciones))?;
        let trabajo: u32 = respuesta
            .split_whitespace()
            .find_map(|p| p.strip_prefix("trabajo="))
            .and_then(|n| n.parse().ok())
            .ok_or_else(|| format!("respuesta sin número de trabajo: {}", respuesta))?;
        for trozo in documento.chunks(MAX_CUERPO - 4) {
            let mut cuerpo = trabajo.to_le_bytes().to_vec();
            cuerpo.extend_from_slice(trozo);
            self.llamar(operacion::DATOS, &cuerpo)?;
        }
        self.llamar(operacion::FIN, &trabajo.to_le_bytes())?;
        Ok(trabajo)
    }

    /// Los bytes de la página `pagina` (desde 0) de un escaneo terminado, a partir
    /// de `desde`; vacío al final.
    pub fn leer_escaneo(&self, escaneo: u32, pagina: u32, desde: u64) -> Result<Vec<u8>, String> {
        let mut cuerpo = escaneo.to_le_bytes().to_vec();
        cuerpo.extend_from_slice(&pagina.to_le_bytes());
        cuerpo.extend_from_slice(&desde.to_le_bytes());
        self.llamar(operacion::LEER, &cuerpo)
    }
}
