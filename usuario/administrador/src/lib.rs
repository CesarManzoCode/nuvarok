//! Administrador de aparatos: protocolo, nombres estables y cliente.
//!
//! El servicio (`main.rs`) recorre el árbol de aparatos que expone el núcleo
//! (`AparatoEnumerar`), le da a cada aparato un nombre estable, lleva la
//! lista al día con los avisos del núcleo (`AparatoEventos`), avisa a quien se
//! suscriba y entrega la manija de un aparato a quien la pida. Esta parte la
//! comparten el servicio y sus clientes.
//!
//! # Protocolo
//! Por un canal con el servicio, con `CanalLlamar` (la biblioteca pone el
//! identificador de transacción). Cada petición empieza con `Peticion`; cada
//! respuesta con `Respuesta` (`estado` = 0 o `-(Error)`).
//!
//! | Operación | Petición | Respuesta |
//! |---|---|---|
//! | `LISTAR` | `desde` = primera entrada | `total`, `cantidad` y `cantidad` × `EntradaAparato` |
//! | `SUSCRIBIR` | una manija de canal (copia) | — ; el servicio escribe un `EventoAparato` por mensaje en ese canal |
//! | `OBTENER` | `nombre` (nombre o ruta) | la manija del aparato (se mueve) |
//! | `CONECTAR` | una manija de canal (copia) | — ; ese canal queda como otra conexión con el servicio |
//! | `PUBLICAR`, `RETIRAR`, `IDENTIDAD`, `PLANTILLA`, `OBTENER_DE_BUS` | ver `publicado` | |
//!
//! En la misma lista van los aparatos que no son PCI: los que describe ACPI,
//! que lee el propio servicio, y los que publica el servicio de su bus (ver
//! `publicado`). `EntradaAparato::es_pci` los distingue.
//!
//! # Nombres
//! - **Ruta**: `pci<segmento>/<dispositivo>.<función>/…` desde el puente del
//!   anfitrión hasta la función, siguiendo los puentes. No depende de los
//!   números de bus que reparta el firmware: cambia solo si el aparato cambia
//!   de lugar.
//! - **Nombre**: clase y número (`red0`, `usb1`, `almacenamiento0`…). Los
//!   números se reparten por clase en el orden de las rutas: con el mismo
//!   equipo, el mismo aparato tiene el mismo nombre en cada arranque.
//!   Lo que se conecta después toma el primer número libre de su clase, sin
//!   cambiarle el nombre a nadie; lo que vuelve a la misma ruta recupera el suyo.

#![no_std]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

pub mod publicado;

use biblioteca as nv;
use nv::canal::Adjunto;
use nv::interfaz::{Instante, InfoAparato, SIN_PADRE};
use nv::{Aparato, Canal, Error};
use paquete_controladores::regla::Identidad;
pub use publicado::{AparatoPublicado, Apertura, BusAparato, Obtenido, Testigo};

/// Nombre del canal del servicio en el mensaje inicial (`papel::CANAL`).
pub const NOMBRE_CANAL: &str = "aparatos";

/// Operaciones.
pub mod operacion {
    pub const LISTAR: u32 = 1;
    pub const SUSCRIBIR: u32 = 2;
    pub const OBTENER: u32 = 3;
    pub const CONECTAR: u32 = 4;
    /// Como `CONECTAR`, pero la conexión nueva cuenta como la misma dueña que
    /// la que la pidió para la regla del grupo de aislamiento (la usa el
    /// `anfitrion`, que corre varios manejadores en un proceso).
    pub const CONECTAR_MISMO_DUENO: u32 = 5;
    /// `nombre` = ruta; detrás, `CabeceraPublicar` y la identidad. Una manija:
    /// el canal del proveedor. `cantidad` de la respuesta = identificador.
    pub const PUBLICAR: u32 = 6;
    /// `desde` = identificador que dio `PUBLICAR`.
    pub const RETIRAR: u32 = 7;
    /// `desde` = dirección. Detrás de la respuesta, los bytes de la `Identidad`.
    pub const IDENTIDAD: u32 = 8;
    /// `desde` = dirección de un aparato ACPI. Detrás de la respuesta, su `_CRS`.
    pub const PLANTILLA: u32 = 9;
    /// Como `OBTENER`, para el servicio de los buses: entrega un aparato ACPI
    /// que cuelga de uno (`estado::EN_BUS`).
    pub const OBTENER_DE_BUS: u32 = 10;
    /// `desde` = dirección de una función PCI que ya tomó quien pide: entrega el
    /// aparato ACPI que la describe. Una manija y la descripción, como en uno ACPI.
    pub const ACOMPANANTE: u32 = 11;
}

/// Bits de `EntradaAparato::estado`.
pub mod estado {
    /// Entregado a un proceso.
    pub const ENTREGADO: u8 = 1 << 0;
    /// Dejó de responder.
    pub const RETIRADO: u8 = 1 << 1;
    /// Responde pero no está en el registro del núcleo: no se puede obtener.
    pub const DESCONOCIDO: u8 = 1 << 2;
    /// Aparato ACPI que cuelga de un bus (I²C, SPI, serie): lo usa el servicio
    /// de los buses, que lo publica aparte unido a su bus.
    pub const EN_BUS: u8 = 1 << 3;
}

/// Entradas de `LISTAR` como mucho por respuesta.
pub const MAX_ENTRADAS_RESPUESTA: usize = 128;

/// Largo de los nombres y de las rutas.
pub const LARGO_NOMBRE: usize = 16;
pub const LARGO_RUTA: usize = 64;

/// Cabecera de una petición.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Peticion {
    pub operacion: u32,
    /// `LISTAR`: primera entrada.
    pub desde: u32,
    /// `OBTENER`: nombre o ruta, terminado en 0 o lleno.
    pub nombre: [u8; LARGO_RUTA],
}

impl Default for Peticion {
    fn default() -> Peticion {
        Peticion { operacion: 0, desde: 0, nombre: [0; LARGO_RUTA] }
    }
}

/// Cabecera de una respuesta.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Respuesta {
    /// 0 bien; `-(Error as i32)` si no.
    pub estado: i32,
    /// `LISTAR`: entradas en total.
    pub total: u32,
    /// `LISTAR`: entradas en esta respuesta.
    pub cantidad: u32,
    pub _relleno: u32,
    /// Generación del último aviso del núcleo que el servicio aplicó.
    pub generacion: u64,
}

/// Un aparato de la lista del servicio.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct EntradaAparato {
    /// Como `InfoAparato::direccion`; en los que no son PCI, su identificador
    /// (con el bit 31), que no se repite mientras corre el servicio.
    pub direccion: u32,
    /// Como `InfoAparato::padre`.
    pub padre: u32,
    pub fabricante: u16,
    pub aparato: u16,
    pub clase: u8,
    pub subclase: u8,
    pub interfaz: u8,
    /// `estado::*`.
    pub estado: u8,
    pub grupo: u32,
    /// Como en `InfoAparato`: el catálogo de controladores también elige por ellos.
    pub subsistema_fabricante: u16,
    pub subsistema: u16,
    /// Proceso que lo tiene (0 si ninguno o no se sabe).
    pub proceso: u64,
    pub nombre: [u8; LARGO_NOMBRE],
    pub ruta: [u8; LARGO_RUTA],
    pub revision: u8,
    /// `BusAparato::codigo` (0 y 1 = PCI).
    pub bus: u8,
    /// 1 si una IOMMU traduce su DMA.
    pub aislado: u8,
    pub _relleno: [u8; 5],
}

impl Default for EntradaAparato {
    fn default() -> EntradaAparato {
        EntradaAparato {
            direccion: 0,
            padre: SIN_PADRE,
            fabricante: 0,
            aparato: 0,
            clase: 0,
            subclase: 0,
            interfaz: 0,
            estado: 0,
            grupo: 0,
            subsistema_fabricante: 0,
            subsistema: 0,
            proceso: 0,
            nombre: [0; LARGO_NOMBRE],
            ruta: [0; LARGO_RUTA],
            revision: 0,
            bus: 0,
            aislado: 0,
            _relleno: [0; 5],
        }
    }
}

impl EntradaAparato {
    pub fn nombre(&self) -> &str {
        texto(&self.nombre)
    }

    pub fn ruta(&self) -> &str {
        texto(&self.ruta)
    }

    pub fn entregado(&self) -> bool {
        self.estado & estado::ENTREGADO != 0
    }

    pub fn retirado(&self) -> bool {
        self.estado & estado::RETIRADO != 0
    }

    pub fn desconocido(&self) -> bool {
        self.estado & estado::DESCONOCIDO != 0
    }

    /// `true` si es una función PCI del núcleo. Los demás no tienen fabricante,
    /// clase ni grupo aquí.
    pub fn es_pci(&self) -> bool {
        self.bus <= publicado::codigo_bus::PCI
    }

    pub fn en_bus(&self) -> bool {
        self.estado & estado::EN_BUS != 0
    }

    /// Con qué se le busca controlador en el catálogo a uno PCI. La de los
    /// demás la da `Cliente::identidad`; aquí es una que no elige a nadie.
    pub fn identidad(&self) -> Identidad {
        if !self.es_pci() {
            return Identidad::otro("", &[]);
        }
        let clase = u32::from(self.clase) << 16 | u32::from(self.subclase) << 8 | u32::from(self.interfaz);
        Identidad::pci(self.fabricante, self.aparato, (self.subsistema_fabricante, self.subsistema), clase, self.revision)
    }
}

/// Un aviso a los suscriptores: un mensaje por aviso.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EventoAparato {
    /// Generación del aviso del núcleo (0 si es un resumen tras perder avisos).
    pub generacion: u64,
    /// `comun::llamadas::evento_aparato::*`, o `RESINCRONIZADO`.
    pub evento: u32,
    pub _relleno: u32,
    /// Detalle del aviso del núcleo (ranuras: bit 0 tarjeta, bit 1 enlace).
    pub detalle: u32,
    pub _relleno2: u32,
    /// El aparato como quedó después del aviso.
    pub aparato: EntradaAparato,
}

/// Evento propio del servicio: se perdieron avisos del núcleo y la lista se
/// volvió a leer entera; quien lleve una copia debe volver a `LISTAR`.
pub const RESINCRONIZADO: u32 = 100;
/// Evento propio del servicio: apareció un aparato que no es PCI. Estos avisos,
/// y los `RETIRADO`, `ENTREGADO` y `SOLTADO` de esos aparatos, llevan la
/// generación del último aviso del núcleo.
pub const PUBLICADO: u32 = 101;

const _: () = {
    assert!(size_of::<Peticion>() == 72);
    assert!(size_of::<Respuesta>() == 24);
    assert!(size_of::<EntradaAparato>() == 120);
    assert!(size_of::<EventoAparato>() == 24 + 120);
};

/// Texto de un campo de largo fijo: hasta el primer 0 (o todo).
pub fn texto(bytes: &[u8]) -> &str {
    let fin = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    match core::str::from_utf8(&bytes[..fin]) {
        Ok(t) => t,
        Err(e) => core::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or(""),
    }
}

/// Copia `texto` en un campo de largo fijo (recortado sin partir un carácter).
pub fn fijar_texto(campo: &mut [u8], texto: &str) {
    campo.fill(0);
    let mut largo = texto.len().min(campo.len());
    while !texto.is_char_boundary(largo) {
        largo -= 1;
    }
    campo[..largo].copy_from_slice(&texto.as_bytes()[..largo]);
}

/// Tipos que viajan como bytes: `repr(C)` y solo enteros (cualquier patrón de
/// bits es válido).
///
/// # Seguridad
/// Quien lo implementa garantiza eso.
pub unsafe trait Plano: Copy + Default {}
// SEGURIDAD: las cuatro son `repr(C)` y solo tienen enteros y arreglos de enteros.
unsafe impl Plano for Peticion {}
unsafe impl Plano for Respuesta {}
unsafe impl Plano for EntradaAparato {}
unsafe impl Plano for EventoAparato {}

/// Los bytes de un valor plano.
pub fn bytes_de<T: Plano>(valor: &T) -> &[u8] {
    // SEGURIDAD: `T: Plano` es `repr(C)` y solo enteros; se leen exactamente
    // sus `size_of::<T>()` bytes, vivos mientras viva `valor`. El relleno
    // implícito no existe: los tipos lo declaran con campos `_relleno`.
    unsafe { core::slice::from_raw_parts((valor as *const T).cast::<u8>(), size_of::<T>()) }
}

/// Lee un valor plano al comienzo de `bytes` (`FormatoInvalido` si no alcanza).
pub fn leer<T: Plano>(bytes: &[u8]) -> Result<T, Error> {
    if bytes.len() < size_of::<T>() {
        return Err(Error::FormatoInvalido);
    }
    // SEGURIDAD: hay `size_of::<T>()` bytes; `T` acepta cualquier patrón de
    // bits; la lectura no exige alineación.
    Ok(unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<T>()) })
}

// --- Nombres --------------------------------------------------------------------------

/// Prefijo del nombre según la clase PCI.
pub fn prefijo_clase(clase: u8, subclase: u8) -> &'static str {
    match (clase, subclase) {
        (0x01, _) => "almacenamiento",
        (0x02, _) => "red",
        (0x03, _) => "pantalla",
        (0x04, _) => "multimedia",
        (0x05, _) => "memoria",
        (0x06, _) => "puente",
        (0x07, _) => "comunicacion",
        (0x08, _) => "sistema",
        (0x09, _) => "entrada",
        (0x0c, 0x03) => "usb",
        (0x0c, 0x05) => "smbus",
        (0x0c, _) => "serie",
        (0x0d, _) => "inalambrico",
        (0x10, _) => "cifrado",
        (0x11, _) => "adquisicion",
        (0x12, _) => "acelerador",
        _ => "aparato",
    }
}

fn dispositivo_funcion(direccion: u32) -> (u32, u32) {
    ((direccion >> 3) & 0x1f, direccion & 7)
}

/// Ruta estable de cada aparato (mismo orden que `aparatos`): el segmento y
/// la cadena de `dispositivo.función` desde el bus raíz. Un aparato cuyo
/// padre no está en la lista (o una cadena con ciclos) queda con la ruta
/// que alcanza, marcada con `?`.
pub fn rutas(aparatos: &[InfoAparato]) -> Vec<String> {
    let mut salida = Vec::with_capacity(aparatos.len());
    for a in aparatos {
        let mut cadena: Vec<u32> = Vec::new();
        let mut actual = a;
        let mut completa = true;
        loop {
            cadena.push(actual.direccion);
            if actual.padre == SIN_PADRE {
                break;
            }
            match aparatos.iter().find(|p| p.direccion == actual.padre) {
                Some(p) if cadena.len() < 32 => actual = p,
                _ => {
                    completa = false;
                    break;
                }
            }
        }
        let mut ruta = format!("pci{:04x}", a.direccion >> 16);
        if !completa {
            ruta.push_str("/?");
        }
        for &d in cadena.iter().rev() {
            let (dispositivo, funcion) = dispositivo_funcion(d);
            ruta.push_str(&format!("/{:02x}.{}", dispositivo, funcion));
        }
        salida.push(ruta);
    }
    salida
}

/// Nombre de cada aparato (mismo orden que `aparatos`): prefijo de su clase y
/// un número por clase en el orden de las rutas.
pub fn nombres(aparatos: &[InfoAparato], rutas: &[String]) -> Vec<String> {
    let mut orden: Vec<usize> = (0..aparatos.len()).collect();
    orden.sort_by(|&i, &j| rutas[i].cmp(&rutas[j]).then(aparatos[i].direccion.cmp(&aparatos[j].direccion)));
    let mut salida: Vec<String> = alloc::vec![String::new(); aparatos.len()];
    let mut cuentas: Vec<(&'static str, u32)> = Vec::new();
    for i in orden {
        let prefijo = prefijo_clase(aparatos[i].clase, aparatos[i].subclase);
        let numero = match cuentas.iter_mut().find(|(p, _)| *p == prefijo) {
            Some((_, n)) => {
                *n += 1;
                *n - 1
            }
            None => {
                cuentas.push((prefijo, 1));
                0
            }
        };
        salida[i] = format!("{}{}", prefijo, numero);
    }
    salida
}

/// Nombres cuando ya se repartieron algunos: cada ruta conserva el suyo (si es
/// de la misma clase) y una ruta nueva toma el primer número que nadie usó.
/// `conocidos` son los pares (ruta, nombre) de todo lo visto desde el arranque.
pub fn nombres_al_dia(aparatos: &[InfoAparato], rutas: &[String], conocidos: &[(String, String)]) -> Vec<String> {
    if conocidos.is_empty() {
        return nombres(aparatos, rutas);
    }
    let mut salida: Vec<String> = Vec::with_capacity(aparatos.len());
    for (a, ruta) in aparatos.iter().zip(rutas) {
        let prefijo = prefijo_clase(a.clase, a.subclase);
        let numero = |nombre: &str| nombre.strip_prefix(prefijo).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        let suyo = conocidos.iter().rev().find(|(r, n)| r == ruta && numero(n)).map(|(_, n)| n.clone());
        let nombre = suyo.unwrap_or_else(|| {
            let mut n = 0u32;
            loop {
                let candidato = format!("{}{}", prefijo, n);
                if !conocidos.iter().any(|(_, x)| *x == candidato) && !salida.contains(&candidato) {
                    break candidato;
                }
                n += 1;
            }
        });
        salida.push(nombre);
    }
    salida
}

// --- Cliente ----------------------------------------------------------------------------

/// Una conexión con el servicio.
#[derive(Debug)]
pub struct Cliente {
    canal: Canal,
    /// Cuánto se espera cada respuesta.
    pub espera: nv::tiempo::Duracion,
}

/// Una suscripción: el canal por el que llegan los `EventoAparato`.
#[derive(Debug)]
pub struct Suscripcion {
    canal: Canal,
}

impl Suscripcion {
    /// Espera el siguiente aviso hasta el plazo.
    pub fn esperar(&self, plazo: Instante) -> Result<EventoAparato, Error> {
        let mensaje = self.canal.esperar_mensaje(plazo)?;
        leer::<EventoAparato>(&mensaje.datos)
    }

    /// El canal (para esperarlo junto con otras cosas en un puerto).
    pub fn canal(&self) -> &Canal {
        &self.canal
    }
}

fn estado_a_resultado(estado: i32) -> Result<(), Error> {
    if estado == 0 {
        return Ok(());
    }
    match nv::interfaz::resultado(i64::from(estado)) {
        Ok(_) => Err(Error::FormatoInvalido),
        Err(e) => Err(e),
    }
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal, espera: nv::tiempo::Duracion::desde_s(5) }
    }

    /// El canal de esta conexión (para entregarlo a otro programa, que lo
    /// usa con `Cliente::nuevo`).
    pub fn en_canal(self) -> Canal {
        self.canal
    }

    fn llamar(&self, peticion: &Peticion, adjunta: Option<&Canal>) -> Result<(Respuesta, nv::canal::Mensaje), Error> {
        let plazo = nv::tiempo::plazo_en(self.espera);
        let mensaje = match adjunta {
            Some(c) => self.canal.llamar_con_manijas(bytes_de(peticion), &[Adjunto::igual(c)], plazo)?,
            None => self.canal.llamar(bytes_de(peticion), plazo)?,
        };
        let respuesta = leer::<Respuesta>(&mensaje.datos)?;
        estado_a_resultado(respuesta.estado)?;
        Ok((respuesta, mensaje))
    }

    /// La lista entera de aparatos y la generación del último aviso aplicado.
    pub fn listar(&self) -> Result<(Vec<EntradaAparato>, u64), Error> {
        let mut lista = Vec::new();
        let generacion = loop {
            let peticion = Peticion { operacion: operacion::LISTAR, desde: lista.len() as u32, ..Peticion::default() };
            let (respuesta, mensaje) = self.llamar(&peticion, None)?;
            let cuerpo = &mensaje.datos[size_of::<Respuesta>()..];
            let cantidad = respuesta.cantidad as usize;
            if cuerpo.len() < cantidad * size_of::<EntradaAparato>() {
                return Err(Error::FormatoInvalido);
            }
            for k in 0..cantidad {
                lista.push(leer::<EntradaAparato>(&cuerpo[k * size_of::<EntradaAparato>()..])?);
            }
            if cantidad == 0 || lista.len() >= respuesta.total as usize {
                break respuesta.generacion;
            }
        };
        Ok((lista, generacion))
    }

    /// Se suscribe a los avisos de aparatos.
    pub fn suscribir(&self) -> Result<Suscripcion, Error> {
        let (nuestro, suyo) = Canal::crear()?;
        let peticion = Peticion { operacion: operacion::SUSCRIBIR, ..Peticion::default() };
        self.llamar(&peticion, Some(&suyo))?;
        Ok(Suscripcion { canal: nuestro })
    }

    /// Pide la manija de un aparato por su nombre o su ruta.
    pub fn obtener(&self, nombre: &str) -> Result<Aparato, Error> {
        let mut peticion = Peticion { operacion: operacion::OBTENER, ..Peticion::default() };
        fijar_texto(&mut peticion.nombre, nombre);
        let (_, mut mensaje) = self.llamar(&peticion, None)?;
        let recibida = mensaje.manijas.pop().ok_or(Error::FormatoInvalido)?;
        if recibida.tipo != Some(nv::interfaz::TipoObjeto::Aparato) {
            return Err(Error::TipoIncorrecto);
        }
        Ok(Aparato::desde_manija(recibida.manija))
    }

    /// Publica un aparato que cuelga de un bus que no es PCI. Entra a la misma
    /// lista que los demás; cuando alguien lo pide, llega una `Apertura` por el
    /// otro extremo de `proveedor` con el canal del cliente. Si ese extremo se
    /// cierra, el aparato se retira. Devuelve su identificador, que es también
    /// la `direccion` de su entrada.
    pub fn publicar(&self, que: &AparatoPublicado, proveedor: Canal) -> Result<u32, Error> {
        let mut peticion = Peticion { operacion: operacion::PUBLICAR, ..Peticion::default() };
        fijar_texto(&mut peticion.nombre, &publicado::ruta_corta(&que.ruta));
        let mut bytes = bytes_de(&peticion).to_vec();
        bytes.extend_from_slice(&que.cuerpo()?);
        let mensaje = self.canal.llamar_con_manijas(&bytes, &[Adjunto::igual(&proveedor)], nv::tiempo::plazo_en(self.espera))?;
        let respuesta = leer::<Respuesta>(&mensaje.datos)?;
        estado_a_resultado(respuesta.estado)?;
        Ok(respuesta.cantidad)
    }

    /// Retira un aparato publicado por esta conexión (o por una del mismo dueño).
    pub fn retirar(&self, id: u32) -> Result<(), Error> {
        self.llamar(&Peticion { operacion: operacion::RETIRAR, desde: id, ..Peticion::default() }, None)?;
        Ok(())
    }

    /// Con qué se le busca controlador en el catálogo, sea del bus que sea.
    pub fn identidad(&self, e: &EntradaAparato) -> Result<Identidad, Error> {
        if e.es_pci() {
            return Ok(e.identidad());
        }
        let peticion = Peticion { operacion: operacion::IDENTIDAD, desde: e.direccion, ..Peticion::default() };
        let (_, mensaje) = self.llamar(&peticion, None)?;
        mensaje.datos.get(size_of::<Respuesta>()..).and_then(Identidad::leer).ok_or(Error::FormatoInvalido)
    }

    /// El `_CRS` de un aparato ACPI, sin tomarlo (`biblioteca::acpi::recursos`).
    pub fn plantilla(&self, e: &EntradaAparato) -> Result<Vec<u8>, Error> {
        let peticion = Peticion { operacion: operacion::PLANTILLA, desde: e.direccion, ..Peticion::default() };
        let (_, mensaje) = self.llamar(&peticion, None)?;
        Ok(mensaje.datos.get(size_of::<Respuesta>()..).unwrap_or_default().to_vec())
    }

    /// Toma un aparato de cualquier bus. `DebeEsperar`: es un aparato ACPI que
    /// cuelga de un bus y todavía no lo publica el servicio de los buses.
    pub fn tomar(&self, nombre: &str) -> Result<Obtenido, Error> {
        self.tomar_con(operacion::OBTENER, nombre)
    }

    /// Como `tomar`, también los que cuelgan de un bus: es para quien lo maneja.
    pub fn tomar_de_bus(&self, nombre: &str) -> Result<Obtenido, Error> {
        self.tomar_con(operacion::OBTENER_DE_BUS, nombre)
    }

    /// El aparato ACPI que describe a una función PCI ya tomada por esta conexión
    /// (o por una del mismo dueño), si el firmware lo tiene: su ruta, sus métodos y
    /// lo que cuelga de él. Es de un solo dueño, como la función.
    pub fn acompanante(&self, e: &EntradaAparato) -> Result<Option<nv::acpi::AparatoAcpi>, Error> {
        let peticion = Peticion { operacion: operacion::ACOMPANANTE, desde: e.direccion, ..Peticion::default() };
        match self.llamar(&peticion, None) {
            Ok((_, mensaje)) => publicado::leer_acpi(mensaje).map(Some),
            Err(Error::NoEncontrado) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn tomar_con(&self, operacion: u32, nombre: &str) -> Result<Obtenido, Error> {
        let mut peticion = Peticion { operacion, ..Peticion::default() };
        fijar_texto(&mut peticion.nombre, nombre);
        let (_, mensaje) = self.llamar(&peticion, None)?;
        Obtenido::leer(mensaje)
    }

    /// Abre otra conexión con el servicio y devuelve su otro extremo, para
    /// dárselo a otro programa (que lo envuelve con `Cliente::nuevo`).
    pub fn conectar_canal(&self) -> Result<Canal, Error> {
        let (nuestro, suyo) = Canal::crear()?;
        let peticion = Peticion { operacion: operacion::CONECTAR, ..Peticion::default() };
        self.llamar(&peticion, Some(&suyo))?;
        Ok(nuestro)
    }

    /// Como `conectar_canal`, pero la conexión nueva cuenta como la misma
    /// dueña que esta para la regla del grupo de aislamiento: lo que pida por
    /// ella no choca con lo que pidió esta (`Ocupado`). Solo debe dársela a
    /// código del mismo proceso que ya es dueño del grupo (el `anfitrion`).
    pub fn conectar_canal_mismo_dueno(&self) -> Result<Canal, Error> {
        let (nuestro, suyo) = Canal::crear()?;
        let peticion = Peticion { operacion: operacion::CONECTAR_MISMO_DUENO, ..Peticion::default() };
        self.llamar(&peticion, Some(&suyo))?;
        Ok(nuestro)
    }

    /// Abre otra conexión con el servicio (para usarla aquí).
    pub fn conectar(&self) -> Result<Cliente, Error> {
        Ok(Cliente::nuevo(self.conectar_canal()?))
    }
}
