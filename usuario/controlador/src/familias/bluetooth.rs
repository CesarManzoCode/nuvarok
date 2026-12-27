//! Controladores de Bluetooth: los usa el servicio `bluetooth`, un adaptador
//! por cada uno.
//!
//! El controlador es un **transporte HCI**: mueve paquetes enteros (órdenes,
//! eventos, ACL, SCO e ISO) entre el equipo y el chip por USB, puerto serie
//! (H4, H5, BCSP), SDIO o PCIe, y le sube al chip lo que necesite antes de
//! empezar. Todo lo que pasa dentro de esos paquetes (buscar, emparejar,
//! L2CAP, perfiles) es del servicio y de la biblioteca `bluetooth-pila`. Un
//! solo hilo lo llama. Lo común de USB, serie y SDIO está en la biblioteca
//! `bluetooth-transporte`.
//!
//! # Qué hace el módulo antes de entregar el controlador
//! Dentro de su `iniciar`: identifica el chip, le sube el firmware (con sus
//! órdenes de fabricante, preguntando y esperando él mismo), lo reinicia y lo
//! deja contestando HCI normal. El servicio manda después `HCI_Reset`, así que
//! lo que un reinicio HCI borre va en `ajustes_tras_reinicio`.
//!
//! # Recuperación
//! Un chip colgado o que se reinició solo se anuncia en `Novedades::averia` (o
//! lo nota el servicio: una orden sin respuesta, `Hardware_Error`). El servicio
//! llama a `recuperar`; si vuelve bien, rehace la inicialización HCI, y si no,
//! suelta el controlador y vuelve a tomar el aparato.
//!
//! **Lo mínimo**: `chip`, `transporte`, `enviar` y `atender`, además de `Comun`.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;

use crate::fallo::Fallo;
use crate::familias::Comun;
pub use crate::familias::Reanudacion;
use crate::modulo::Familia;

/// La familia, para `modulo!`.
pub struct Bluetooth;

impl Familia for Bluetooth {
    const NOMBRE: &'static str = "bluetooth";
    type Controlador = Box<dyn ControladorBluetooth>;
}

/// La clase de un paquete HCI. El número es el del indicador de H4.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoHci {
    /// Del equipo al chip.
    Orden = 1,
    Acl = 2,
    /// Voz síncrona.
    Sco = 3,
    /// Del chip al equipo.
    Evento = 4,
    /// Canales isócronos de LE.
    Iso = 5,
}

impl TipoHci {
    pub const fn de(indicador: u8) -> Option<TipoHci> {
        Some(match indicador {
            1 => TipoHci::Orden,
            2 => TipoHci::Acl,
            3 => TipoHci::Sco,
            4 => TipoHci::Evento,
            5 => TipoHci::Iso,
            _ => return None,
        })
    }

    pub const fn nombre(self) -> &'static str {
        match self {
            TipoHci::Orden => "orden",
            TipoHci::Acl => "ACL",
            TipoHci::Sco => "SCO",
            TipoHci::Evento => "evento",
            TipoHci::Iso => "ISO",
        }
    }

    /// Bytes de la cabecera de un paquete de esta clase.
    pub const fn largo_cabecera(self) -> usize {
        match self {
            TipoHci::Orden | TipoHci::Sco => 3,
            TipoHci::Evento => 2,
            TipoHci::Acl | TipoHci::Iso => 4,
        }
    }

    /// Cuánto mide entero el paquete que empieza así; `None` si todavía no está
    /// toda la cabecera.
    pub fn largo_total(self, comienzo: &[u8]) -> Option<usize> {
        let c = comienzo.get(..self.largo_cabecera())?;
        let cuerpo = match self {
            TipoHci::Orden | TipoHci::Sco => usize::from(c[2]),
            TipoHci::Evento => usize::from(c[1]),
            TipoHci::Acl => usize::from(u16::from_le_bytes([c[2], c[3]])),
            // Los dos bits altos del largo de ISO son del futuro.
            TipoHci::Iso => usize::from(u16::from_le_bytes([c[2], c[3]]) & 0x3fff),
        };
        Some(self.largo_cabecera() + cuerpo)
    }
}

/// Un paquete HCI entero: su cabecera y sus datos, sin indicador de transporte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaqueteHci {
    pub tipo: TipoHci,
    pub datos: Vec<u8>,
}

/// Por dónde se habla con el chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transporte {
    Usb,
    /// UART de cuatro hilos: un byte de indicador y el paquete.
    H4,
    /// UART de tres hilos: SLIP con acuses y reenvíos.
    H5,
    /// El antecesor de H5 de los chips de CSR.
    Bcsp,
    Sdio,
    Pcie,
    Otro,
}

impl Transporte {
    pub const fn nombre(self) -> &'static str {
        match self {
            Transporte::Usb => "USB",
            Transporte::H4 => "UART H4",
            Transporte::H5 => "UART H5",
            Transporte::Bcsp => "UART BCSP",
            Transporte::Sdio => "SDIO",
            Transporte::Pcie => "PCIe",
            Transporte::Otro => "otro",
        }
    }
}

/// Lo que sabe hacer el transporte y el chip más allá de mover órdenes, eventos
/// y ACL. Lo que el chip dice por HCI (versiones, búferes, LE) no va aquí.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capacidades {
    /// Lleva la voz (SCO) por HCI.
    pub voz: bool,
    /// Lleva ISO por HCI.
    pub iso: bool,
    /// Puede despertar al equipo cuando un aparato emparejado lo llama.
    pub despierta: bool,
}

/// Cómo viajan las muestras de voz por HCI (lo que el controlador Bluetooth
/// negoció al abrir la conexión síncrona).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatoVoz {
    /// CVSD con muestras de 8 bits hacia el equipo.
    Cvsd8,
    /// CVSD con muestras de 16 bits.
    Cvsd16,
    /// Transparente: el códec (mSBC, LC3-SWB) lo hace el equipo.
    Transparente,
}

/// Por qué no se pudo poner un paquete en la cola de envío.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorEnvio {
    /// Más largo de lo que admite el transporte o sin cabecera entera.
    Medida,
    /// El chip dejó de responder.
    Ausente,
    /// La cola de envío está llena: se vuelve a intentar al próximo aviso.
    Lleno,
    /// El sistema está durmiendo o el controlador no se ha vuelto a tomar.
    Suspendido,
    /// El transporte no lleva esa clase de paquete.
    NoSoportado,
}

impl ErrorEnvio {
    pub fn texto(&self) -> &'static str {
        match self {
            ErrorEnvio::Medida => "el paquete no tiene la medida que admite el transporte",
            ErrorEnvio::Ausente => "el chip no responde",
            ErrorEnvio::Lleno => "la cola de envío está llena",
            ErrorEnvio::Suspendido => "el chip está quieto por una suspensión",
            ErrorEnvio::NoSoportado => "el transporte no lleva esa clase de paquete",
        }
    }
}

/// Lo que deja un aviso o un plazo atendido.
#[derive(Debug, Default)]
pub struct Novedades {
    /// Lo que llegó del chip, en orden. Nunca `TipoHci::Orden`.
    pub paquetes: Vec<PaqueteHci>,
    /// El chip se colgó o se reinició solo: el texto completo de lo que se vio.
    pub averia: Option<String>,
}

impl Novedades {
    pub fn agregar(&mut self, otras: Novedades) {
        self.paquetes.extend(otras.paquetes);
        self.averia = self.averia.take().or(otras.averia);
    }
}

pub trait ControladorBluetooth: Comun {
    /// El nombre comercial del chip, con su versión y la del firmware que lleva.
    fn chip(&self) -> String;

    fn transporte(&self) -> Transporte;

    /// Pone un paquete en la cola de envío y vuelve enseguida: copia los datos
    /// (la cabecera HCI y el cuerpo, sin indicador). Los paquetes de una misma
    /// clase salen en el orden en que se pusieron.
    fn enviar(&mut self, tipo: TipoHci, datos: &[u8]) -> Result<(), ErrorEnvio>;

    /// Llegó el aviso `numero` de los suyos (también el 0, sin nada, después de
    /// `reanudar`; puede llegar alguno de más): recoge lo recibido y lo
    /// enviado. Un transporte que no distingue ISO de ACL (el de USB) entrega
    /// todo como ACL: la pila lo separa por el manejador de la conexión.
    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades;

    /// El próximo instante monotónico (ns) en que quiere que se llame a
    /// `vencer`: reenvíos de H5 y BCSP, o revisar un aparato sin interrupción.
    fn plazo(&self) -> Option<i64> {
        None
    }

    /// Llegó el plazo que dio `plazo` (o ya pasó).
    fn vencer(&mut self, _ahora: i64) -> Novedades {
        Novedades::default()
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades::default()
    }

    /// Órdenes HCI enteras (código, largo y parámetros) que el servicio manda,
    /// en orden y esperando cada respuesta, después de cada `HCI_Reset`: lo de
    /// fabricante que el reinicio borra (dirección, ajustes de radio, bajo
    /// consumo).
    fn ajustes_tras_reinicio(&self) -> Vec<Vec<u8>> {
        Vec::new()
    }

    /// Prepara el transporte para `conexiones` de voz con ese formato; 0 lo
    /// deja sin voz. En USB elige la alternativa de la interfaz isócrona.
    fn voz(&mut self, _conexiones: u8, _formato: FormatoVoz) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("la voz por HCI en este transporte"))
    }

    /// Vuelve a dejar el chip como al entregarlo: reinicia el transporte y, si
    /// hace falta, sube otra vez el firmware. Puede tardar (es como arrancar).
    /// Con un fallo, el servicio suelta el controlador y vuelve a tomar el
    /// aparato.
    fn recuperar(&mut self) -> Result<Vec<String>, Fallo> {
        Err(Fallo::no_soportado("recuperar el chip sin volver a tomarlo"))
    }

    /// Con `true`, desde el próximo `suspender` el chip queda escuchando y
    /// despierta al equipo cuando lo llame un aparato emparejado.
    fn despertar_con(&mut self, _si: bool) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("despertar al equipo por Bluetooth"))
    }
}
