//! Almacenamiento masivo USB por el servicio `usb`: el protocolo y el cliente.
//!
//! El servicio atiende memorias y discos USB con el protocolo solo-bulk (clase
//! `masa`, ver la declaración [usb](../../../docs/declaraciones/usb.md)) y
//! deja a sus clientes listar los aparatos y leer, escribir y vaciar bloques.
//! Todo por el mismo canal del servicio, con `CanalLlamar`.
//!
//! | Operación | Petición | Respuesta |
//! |---|---|---|
//! | `ALMACENES` | `Peticion` | `Respuesta` y `cantidad` × `InfoAlmacen` |
//! | `ALMACEN_LEER` | `PeticionAlmacen` (`dispositivo`, `lba`, `bloques`) | `Respuesta` y los bytes |
//! | `ALMACEN_ESCRIBIR` | `PeticionAlmacen` y los bytes | `Respuesta` |
//! | `ALMACEN_VACIAR` | `PeticionAlmacen` | `Respuesta` |
//!
//! Cada pedido lleva a lo más `MAX_BYTES_ALMACEN` bytes. Si falla, `estado` es
//! `-(Error)` y tras la `Respuesta` viene, en texto, todo lo que el servicio
//! sabe de la causa (D-035). Las escrituras solo llegan al aparato que el
//! cliente nombra con su `id`: quien las pide es responsable de haberlo
//! reconocido antes.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::mem::size_of;

use biblioteca::tiempo::Duracion;
use biblioteca::{Error, tiempo};
use comun::bloques::{AparatoBloques, ErrorBloques, comprobar_pedido};

use crate::{Cliente, Peticion, Plano, Respuesta, bytes_de, estado_a_resultado, leer, operacion, texto};

/// Bytes de datos de un pedido de lectura o escritura: las páginas que caben en
/// un mensaje de canal junto con las cabeceras.
pub const MAX_BYTES_ALMACEN: usize = 60 * 1024;
/// Largo del texto de error de una `InfoAlmacen`.
pub const LARGO_ERROR_ALMACEN: usize = 128;
/// Cuánto se espera la respuesta de una orden de almacenamiento.
const ESPERA_ALMACEN: Duracion = Duracion::desde_s(60);

/// `InfoAlmacen::estado`.
pub mod estado_almacen {
    /// Listo para leer y escribir.
    pub const LISTO: u32 = 1 << 0;
    /// No quedó listo: el motivo está en `error`.
    pub const FALLIDO: u32 = 1 << 1;
}

/// Cabecera de las peticiones de almacenamiento (empieza como `Peticion`: la
/// operación va primero).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PeticionAlmacen {
    pub operacion: u32,
    /// `EntradaUsb::id` del aparato.
    pub dispositivo: u32,
    /// Bloques a leer o escribir.
    pub bloques: u32,
    pub _relleno: u32,
    /// Primer bloque.
    pub lba: u64,
}

/// Un aparato de almacenamiento masivo.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct InfoAlmacen {
    /// `EntradaUsb::id` del aparato.
    pub id: u32,
    /// `estado_almacen::*`.
    pub estado: u32,
    /// Bytes por bloque (0 si no quedó listo).
    pub tamano_bloque: u32,
    pub _relleno: u32,
    /// Bloques del aparato.
    pub bloques: u64,
    pub fabricante: u16,
    pub producto: u16,
    pub _relleno2: u32,
    /// Texto de INQUIRY.
    pub vendedor: [u8; 8],
    pub modelo: [u8; 16],
    pub revision: [u8; 8],
    /// Por qué no quedó listo.
    pub error: [u8; LARGO_ERROR_ALMACEN],
}

impl Default for InfoAlmacen {
    fn default() -> InfoAlmacen {
        InfoAlmacen {
            id: 0,
            estado: 0,
            tamano_bloque: 0,
            _relleno: 0,
            bloques: 0,
            fabricante: 0,
            producto: 0,
            _relleno2: 0,
            vendedor: [0; 8],
            modelo: [0; 16],
            revision: [0; 8],
            error: [0; LARGO_ERROR_ALMACEN],
        }
    }
}

const _: () = {
    assert!(size_of::<PeticionAlmacen>() == 24);
    assert!(4 + size_of::<PeticionAlmacen>() + MAX_BYTES_ALMACEN <= biblioteca::interfaz::MAX_BYTES_MENSAJE);
    assert!(4 + size_of::<Respuesta>() + MAX_BYTES_ALMACEN <= biblioteca::interfaz::MAX_BYTES_MENSAJE);
    assert!(size_of::<InfoAlmacen>() == 64 + LARGO_ERROR_ALMACEN);
};

// SEGURIDAD: `repr(C)`, solo enteros y arreglos de enteros, sin relleno implícito.
unsafe impl Plano for PeticionAlmacen {}
unsafe impl Plano for InfoAlmacen {}

impl InfoAlmacen {
    pub fn listo(&self) -> bool {
        self.estado & estado_almacen::LISTO != 0
    }

    pub fn vendedor(&self) -> &str {
        texto(&self.vendedor)
    }

    pub fn modelo(&self) -> &str {
        texto(&self.modelo)
    }

    pub fn revision(&self) -> &str {
        texto(&self.revision)
    }

    pub fn error(&self) -> &str {
        texto(&self.error)
    }

    /// Bytes del aparato.
    pub fn bytes(&self) -> u64 {
        self.bloques * u64::from(self.tamano_bloque)
    }
}

/// Un error de una orden de almacenamiento, con todo lo que dijo el servicio.
#[derive(Clone, Debug)]
pub struct ErrorAlmacen {
    pub error: Error,
    pub texto: String,
}

impl fmt::Display for ErrorAlmacen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.texto.is_empty() {
            write!(f, "{:?} ({})", self.error, self.error.nombre())
        } else {
            write!(f, "{} [{:?} ({})]", self.texto, self.error, self.error.nombre())
        }
    }
}

impl Cliente {
    fn llamar_almacen(&self, bytes: &[u8], capacidad: usize) -> Result<(Respuesta, biblioteca::canal::Mensaje), ErrorAlmacen> {
        let plazo = tiempo::plazo_en(ESPERA_ALMACEN);
        let mensaje = self.canal.llamar_con_capacidad(bytes, &[], capacidad, 4, plazo).map_err(|e| ErrorAlmacen {
            error: e,
            texto: String::from("el servicio USB no contestó la orden de almacenamiento"),
        })?;
        let respuesta = leer::<Respuesta>(&mensaje.datos).map_err(|e| ErrorAlmacen {
            error: e,
            texto: String::from("la respuesta del servicio USB es más corta que su cabecera"),
        })?;
        if let Err(e) = estado_a_resultado(respuesta.estado) {
            let cuerpo = mensaje.datos.get(size_of::<Respuesta>()..).unwrap_or(&[]);
            return Err(ErrorAlmacen { error: e, texto: String::from_utf8_lossy(cuerpo).into_owned() });
        }
        Ok((respuesta, mensaje))
    }

    /// Los aparatos de almacenamiento masivo que hay.
    pub fn almacenes(&self) -> Result<Vec<InfoAlmacen>, ErrorAlmacen> {
        let peticion = Peticion { operacion: operacion::ALMACENES, ..Peticion::default() };
        let (respuesta, mensaje) = self.llamar_almacen(bytes_de(&peticion), biblioteca::canal::CAPACIDAD_RESPUESTA)?;
        let cuerpo = &mensaje.datos[size_of::<Respuesta>()..];
        let cantidad = respuesta.cantidad as usize;
        if cuerpo.len() < cantidad * size_of::<InfoAlmacen>() {
            return Err(ErrorAlmacen { error: Error::FormatoInvalido, texto: String::from("la lista de almacenes viene incompleta") });
        }
        let mut lista = Vec::with_capacity(cantidad);
        for k in 0..cantidad {
            let info = leer::<InfoAlmacen>(&cuerpo[k * size_of::<InfoAlmacen>()..])
                .map_err(|e| ErrorAlmacen { error: e, texto: String::from("una entrada de la lista de almacenes viene incompleta") })?;
            lista.push(info);
        }
        Ok(lista)
    }

    /// Lee `bloques` bloques de un pedazo del aparato `id` desde `lba`
    /// (`bloques * tamano_bloque` ≤ `MAX_BYTES_ALMACEN`).
    fn almacen_leer(&self, id: u32, lba: u64, bloques: u32, destino: &mut [u8]) -> Result<(), ErrorAlmacen> {
        let p = PeticionAlmacen { operacion: operacion::ALMACEN_LEER, dispositivo: id, bloques, lba, ..PeticionAlmacen::default() };
        let (_, mensaje) = self.llamar_almacen(bytes_de(&p), size_of::<Respuesta>() + destino.len())?;
        let cuerpo = &mensaje.datos[size_of::<Respuesta>()..];
        if cuerpo.len() != destino.len() {
            return Err(ErrorAlmacen {
                error: Error::FormatoInvalido,
                texto: alloc::format!("se pidieron {} bytes y el servicio devolvió {}", destino.len(), cuerpo.len()),
            });
        }
        destino.copy_from_slice(cuerpo);
        Ok(())
    }

    fn almacen_escribir(&self, id: u32, lba: u64, bloques: u32, datos: &[u8]) -> Result<(), ErrorAlmacen> {
        let p = PeticionAlmacen { operacion: operacion::ALMACEN_ESCRIBIR, dispositivo: id, bloques, lba, ..PeticionAlmacen::default() };
        let mut bytes = Vec::with_capacity(size_of::<PeticionAlmacen>() + datos.len());
        bytes.extend_from_slice(bytes_de(&p));
        bytes.extend_from_slice(datos);
        self.llamar_almacen(&bytes, 4096).map(|_| ())
    }

    fn almacen_vaciar(&self, id: u32) -> Result<(), ErrorAlmacen> {
        let p = PeticionAlmacen { operacion: operacion::ALMACEN_VACIAR, dispositivo: id, ..PeticionAlmacen::default() };
        self.llamar_almacen(bytes_de(&p), 4096).map(|_| ())
    }
}

/// Un trozo (el aparato entero o una partición) de un aparato de
/// almacenamiento masivo, como aparato de bloques para `fat`.
///
/// Los bloques son los del trozo: el bloque 0 es `desde` del aparato y el
/// trozo mide `cantidad` bloques; todo pedido se comprueba contra eso antes de
/// salir. Con `solo_lectura`, `escribir` devuelve `SoloLectura` sin llamar al
/// servicio. Un fallo se devuelve como `ErrorBloques::Aparato(Error as u64)` y
/// el detalle completo queda en `ultimo_error`.
pub struct Bloques<'a> {
    cliente: &'a Cliente,
    id: u32,
    tamano: usize,
    desde: u64,
    cantidad: u64,
    solo_lectura: bool,
    ultimo_error: Option<ErrorAlmacen>,
}

impl<'a> Bloques<'a> {
    pub fn nuevo(cliente: &'a Cliente, id: u32, tamano_bloque: u32, desde: u64, cantidad: u64, solo_lectura: bool) -> Bloques<'a> {
        Bloques { cliente, id, tamano: tamano_bloque as usize, desde, cantidad, solo_lectura, ultimo_error: None }
    }

    /// El detalle del último fallo del aparato.
    pub fn ultimo_error(&self) -> Option<&ErrorAlmacen> {
        self.ultimo_error.as_ref()
    }

    /// Cuántos bloques van en el pedido que sigue si faltan `resto`: con el
    /// menor número de pedidos, parejos y de páginas enteras (dos de 32 KiB y
    /// no uno de 60 y otro de 4, que en una memoria USB cuesta casi lo mismo
    /// que uno de 32).
    fn por_pedido(&self, resto: usize) -> usize {
        let maximo = (MAX_BYTES_ALMACEN / self.tamano).max(1);
        let pagina = (4096 / self.tamano).max(1);
        resto.div_ceil(resto.div_ceil(maximo).max(1)).next_multiple_of(pagina).min(maximo).min(resto)
    }

    fn registrar(&mut self, e: ErrorAlmacen) -> ErrorBloques {
        let codigo = e.error as u64;
        self.ultimo_error = Some(e);
        ErrorBloques::Aparato(codigo)
    }
}

impl AparatoBloques for Bloques<'_> {
    fn tamano_bloque(&self) -> usize {
        self.tamano
    }

    fn cantidad_bloques(&self) -> u64 {
        self.cantidad
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        comprobar_pedido(self.tamano, self.cantidad, bloque, destino.len())?;
        let mut hecho = 0usize;
        while hecho < destino.len() / self.tamano {
            let n = self.por_pedido(destino.len() / self.tamano - hecho);
            let trozo = &mut destino[hecho * self.tamano..(hecho + n) * self.tamano];
            if let Err(e) = self.cliente.almacen_leer(self.id, self.desde + bloque + hecho as u64, n as u32, trozo) {
                return Err(self.registrar(e));
            }
            hecho += n;
        }
        Ok(())
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        if self.solo_lectura {
            return Err(ErrorBloques::SoloLectura);
        }
        comprobar_pedido(self.tamano, self.cantidad, bloque, origen.len())?;
        let mut hecho = 0usize;
        while hecho < origen.len() / self.tamano {
            let n = self.por_pedido(origen.len() / self.tamano - hecho);
            let trozo = &origen[hecho * self.tamano..(hecho + n) * self.tamano];
            if let Err(e) = self.cliente.almacen_escribir(self.id, self.desde + bloque + hecho as u64, n as u32, trozo) {
                return Err(self.registrar(e));
            }
            hecho += n;
        }
        Ok(())
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        if self.solo_lectura {
            return Ok(());
        }
        match self.cliente.almacen_vaciar(self.id) {
            Ok(()) => Ok(()),
            Err(e) => Err(self.registrar(e)),
        }
    }

    fn solo_lectura(&self) -> bool {
        self.solo_lectura
    }
}
