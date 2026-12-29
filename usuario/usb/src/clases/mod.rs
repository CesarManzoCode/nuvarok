//! Capa de clases USB: lo que sabe de una clase de aparato (HID, RNDIS del
//! celular, y después lo que se agregue: almacenamiento…) vive aquí, separado
//! del controlador. El núcleo (`nucleo`) enumera, direcciona y
//! configura; esta capa decide qué interfaces atiende cada clase y qué hace
//! con lo que llega por sus endpoints.
//!
//! # Cómo se agrega una clase
//! 1. Un módulo nuevo en `clases/` con un tipo que implemente `Clase`
//!    (`reconocer` dice qué interfaces reclama; `crear` arma su manejador) y
//!    otro que implemente `Manejador` (lo que hace con cada transferencia).
//! 2. Una línea en `registro()` de este archivo.
//!
//! Nada más cambia: el controlador agrega los endpoints de las interfaces
//! reclamadas a la configuración, pone la configuración en el aparato y llama
//! `Manejador::iniciar`.
//!
//! # Contrato
//! - Todo corre en el hilo del servicio. Un manejador no debe quedarse
//!   esperando: `ContextoClase::control` bloquea (con plazo) pero es lo único
//!   que lo hace; bulk e interrupción son asíncronas y terminan en
//!   `Manejador::completada`.
//! - `ContextoClase::armar_periodica` deja una transferencia de entrada de
//!   interrupción (o bulk) armada para siempre: cada vez que termina, llega
//!   `completada` con los datos y el controlador la vuelve a armar solo.
//!   `recibir` y `enviar` arman una sola transferencia; terminan con la
//!   `id` que se les dio.
//! - Al desconectar el aparato se llama `desconectado` una vez; después no
//!   llega nada más. Las transferencias que seguían armadas se descartan.
//! - Los eventos de entrada (`ContextoClase::publicar`) llegan a los
//!   suscriptores del servicio.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::Canal;
use biblioteca::tiempo::Instante;
use usb::EventoUsb;

use controlador::familias::usb::Fin;

use crate::descriptores::{ConfiguracionUsb, SolicitudControl};
use crate::error::R;

pub mod hid;
pub mod hid_reporte;
pub mod masa;
pub mod rndis;

/// Lo que se sabe de un aparato al ofrecérselo a las clases.
#[derive(Clone, Debug, Default)]
pub struct InfoDispositivo {
    /// `EntradaUsb::id`.
    pub id: u32,
    pub controlador: u8,
    pub ranura: u8,
    /// `usb::velocidad::*`.
    pub velocidad: u8,
    pub fabricante: u16,
    pub producto: u16,
    pub bcd_usb: u16,
    pub bcd_dispositivo: u16,
    pub clase: u8,
    pub subclase: u8,
    pub protocolo: u8,
    pub cadena_producto: String,
    pub cadena_fabricante: String,
}

/// Lo que una clase reclama: las interfaces de un manejador, cada una con su
/// configuración alterna. El controlador agrega sus endpoints.
#[derive(Clone, Debug, Default)]
pub struct Reclamo {
    /// `(número de interfaz, configuración alterna)`.
    pub interfaces: Vec<(u8, u8)>,
}

impl Reclamo {
    pub fn de_una(numero: u8) -> Reclamo {
        Reclamo { interfaces: vec![(numero, 0)] }
    }
}

/// Una transferencia asíncrona que terminó.
#[derive(Clone, Debug)]
pub struct Completada {
    /// `bEndpointAddress` del endpoint.
    pub endpoint: u8,
    /// La que se dio al armarla (0 en las periódicas).
    pub id: u64,
    pub fin: Fin,
    /// El código del controlador, para los mensajes.
    pub codigo: u32,
    /// Entrada: los bytes recibidos. Salida: vacío.
    pub datos: Vec<u8>,
    /// Bytes que se transfirieron.
    pub transferidos: usize,
}

impl Completada {
    /// Terminó bien (con éxito o con un paquete corto).
    pub fn bien(&self) -> bool {
        self.fin.bien()
    }

    /// Cómo terminó, para los mensajes.
    pub fn texto(&self) -> String {
        format!("el código {} ({})", self.codigo, self.fin.texto())
    }
}

/// Lo que el controlador da a un manejador para actuar sobre su aparato.
pub trait ContextoClase {
    /// El aparato.
    fn aparato(&self) -> &InfoDispositivo;
    /// Una transferencia de control en el endpoint 0; espera su fin (3 s como
    /// mucho). Si `solicitud` es de entrada, `max_entrada` es lo máximo que se
    /// pide y se devuelve lo recibido; si es de salida, `salida` son los datos.
    fn control(&mut self, solicitud: SolicitudControl, salida: &[u8], max_entrada: usize) -> R<Vec<u8>>;
    /// Deja armada una transferencia de entrada en el endpoint (de
    /// interrupción o bulk) que se vuelve a armar cada vez que termina.
    fn armar_periodica(&mut self, endpoint: u8, largo: usize) -> R<()>;
    /// Como `armar_periodica`, con hasta `cuantas` transferencias a la vez (las
    /// que quepan en la memoria DMA; una, siempre): el aparato sigue mandando
    /// mientras se atiende lo que ya llegó. Llegan en orden.
    fn armar_periodicas(&mut self, endpoint: u8, largo: usize, cuantas: usize) -> R<()>;
    /// Arma una transferencia de salida (interrupción o bulk).
    fn enviar(&mut self, endpoint: u8, datos: &[u8], id: u64) -> R<()>;
    /// Arma una transferencia de entrada, una sola vez.
    fn recibir(&mut self, endpoint: u8, largo: usize, id: u64) -> R<()>;
    /// Cancela lo armado en el endpoint (y deja de rearmar la periódica).
    fn cancelar(&mut self, endpoint: u8) -> R<()>;
    /// Vuelve a cero la secuencia de paquetes (DATA0) del lado del controlador
    /// en un endpoint recién cancelado. Va con el `CLEAR_FEATURE(ENDPOINT_HALT)`
    /// que hace lo mismo en el aparato: si solo uno vuelve a cero, el siguiente
    /// paquete se descarta por repetido.
    fn reiniciar_secuencia(&mut self, endpoint: u8) -> R<()>;
    /// Manda un evento a los suscriptores.
    fn publicar(&mut self, evento: EventoUsb);
    /// Anota una línea en el registro del servicio.
    fn anotar(&mut self, texto: String);
    /// Pide que el servicio despierte a este manejador (`Manejador::senal`)
    /// cuando `canal` tenga un mensaje o su otro extremo se cierre. Devuelve
    /// la clave con la que se despierta. Cada manejador puede observar un solo
    /// canal; la observación termina con `dejar_de_observar` o al quitarse el
    /// aparato.
    fn observar(&mut self, canal: &Canal) -> R<u64>;
    /// Termina la observación de `observar`.
    fn dejar_de_observar(&mut self, clave: u64);
}

/// Las claves con las que el servicio despierta a un manejador (`observar`)
/// empiezan en esta; las de las conexiones con clientes y las de las
/// interrupciones de los controladores son menores.
pub const BASE_CLAVE_MANEJADOR: u64 = 1 << 32;
/// Desde aquí son de los anfitriones y de los clientes de otros procesos.
const FIN_CLAVE_MANEJADOR: u64 = 1 << 33;

/// La clave de un manejador: controlador, ranura y posición en la ranura.
pub fn clave_de_manejador(controlador: usize, ranura: u8, manejador: usize) -> u64 {
    BASE_CLAVE_MANEJADOR | ((controlador as u64 & 0xff) << 24) | (u64::from(ranura) << 16) | (manejador as u64 & 0xffff)
}

/// Lo contrario de `clave_de_manejador`: `(controlador, ranura, manejador)`.
pub fn manejador_de_clave(clave: u64) -> Option<(usize, u8, usize)> {
    if !(BASE_CLAVE_MANEJADOR..FIN_CLAVE_MANEJADOR).contains(&clave) {
        return None;
    }
    Some((((clave >> 24) & 0xff) as usize, ((clave >> 16) & 0xff) as u8, (clave & 0xffff) as usize))
}

/// Una clase de aparato.
pub trait Clase {
    /// Nombre corto, para el registro.
    fn nombre(&self) -> &'static str;
    /// Qué interfaces de la configuración reclama (un `Reclamo` por manejador).
    fn reconocer(&self, aparato: &InfoDispositivo, configuracion: &ConfiguracionUsb) -> Vec<Reclamo>;
    /// Arma el manejador de un reclamo. Todavía no hay endpoints configurados:
    /// lo que haga falta pedirle al aparato va en `Manejador::iniciar`.
    fn crear(&self, aparato: &InfoDispositivo, configuracion: &ConfiguracionUsb, reclamo: &Reclamo) -> R<Box<dyn Manejador>>;
}

/// Lo que atiende un aparato (una o más interfaces).
pub trait Manejador {
    /// Nombre para mostrar (`hid-teclado`).
    fn nombre(&self) -> String;
    /// El aparato ya está configurado y sus endpoints andan: se arman las
    /// transferencias. Si devuelve un error, el manejador se descarta.
    fn iniciar(&mut self, ctx: &mut dyn ContextoClase) -> R<()>;
    /// Terminó una transferencia armada por este manejador.
    fn completada(&mut self, ctx: &mut dyn ContextoClase, completada: Completada);
    /// Cuándo quiere que se lo llame (`tic`), si quiere.
    fn plazo(&self) -> Option<Instante> {
        None
    }
    /// Pasó el plazo de `plazo()`.
    fn tic(&mut self, _ctx: &mut dyn ContextoClase, _ahora: Instante) {}
    /// El aparato se desconectó.
    fn desconectado(&mut self, _ctx: &mut dyn ContextoClase) {}
    /// Lo que el manejador sabe de su aparato (estado, contadores, lo que se
    /// dijeron), en líneas, para la operación `DETALLE`.
    fn detalle(&self) -> Option<String> {
        None
    }
    /// Pasó algo en el canal que el manejador pidió observar
    /// (`ContextoClase::observar`): llegó un mensaje o se cerró el otro extremo.
    fn senal(&mut self, _ctx: &mut dyn ContextoClase, _clave: u64) {}
    /// Si este manejador es el de un aparato de almacenamiento masivo, él
    /// mismo: el servicio le pide por aquí lecturas, escrituras y vaciados.
    fn masa(&mut self) -> Option<&mut masa::Masa> {
        None
    }
    /// Por qué deja su aparato a otro controlador, si no es de los suyos: el
    /// servicio lo quita y publica sus interfaces.
    fn suelta(&self) -> Option<String> {
        None
    }
    /// Cuáles luces de teclado tiene, en los mismos bits que `luces`.
    fn luces_que_tiene(&self) -> u8 {
        0
    }
    /// Las luces de un teclado (bits en el orden de los LED de HID). `None` si
    /// este manejador no tiene ninguna.
    fn luces(&mut self, _ctx: &mut dyn ContextoClase, _luces: u8) -> Option<R<()>> {
        None
    }
}

/// Las clases que el servicio conoce, en orden de preferencia. Aquí se
/// agrega la próxima.
pub fn registro() -> Vec<Box<dyn Clase>> {
    vec![Box::new(hid::ClaseHid), Box::new(rndis::ClaseRndis), Box::new(masa::ClaseMasa)]
}
