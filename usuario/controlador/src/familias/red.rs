//! Controladores de Ethernet: los usa el servicio `red`, una interfaz
//! `ethernetN` por cada uno.
//!
//! El controlador mueve tramas Ethernet enteras, sin el CRC. Todo lo de arriba
//! (ARP, IP, filtros por grupo) es del servicio. Un solo hilo lo llama.
//!
//! **Lo mínimo**: arrancar aceptando su MAC, la difusión y **toda** la
//! multidifusión (la pila de IPv6 la necesita); `mac`, `chip`, `enlace`,
//! `revisar_enlace`, `atender` y `enviar`. Todo lo demás es opcional: se anuncia
//! en `capacidades` y el servicio solo lo usa si está.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;

use crate::fallo::Fallo;
use crate::familias::Comun;
pub use crate::familias::Reanudacion;
use crate::modulo::Familia;

/// La familia, para `modulo!`.
pub struct Red;

impl Familia for Red {
    const NOMBRE: &'static str = "red";
    type Controlador = Box<dyn ControladorRed>;
}

/// Por qué no se pudo poner una trama en la cola de envío.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorTx {
    /// Mide menos que una cabecera Ethernet o más de lo que admite.
    Medida,
    /// El chip dejó de responder.
    Ausente,
    /// La cola de envío del chip está llena.
    ColaLlena,
    /// El sistema está durmiendo o acaba de despertar y el chip no se ha
    /// vuelto a tomar.
    Suspendido,
    /// Pide algo que no está en sus capacidades.
    NoSoportado,
}

impl ErrorTx {
    pub fn texto(&self) -> &'static str {
        match self {
            ErrorTx::Medida => "la trama mide menos que una cabecera Ethernet o más de lo que admite el chip",
            ErrorTx::Ausente => "el chip no responde",
            ErrorTx::ColaLlena => "la cola de envío del chip está llena",
            ErrorTx::Suspendido => "el chip está quieto por una suspensión",
            ErrorTx::NoSoportado => "el chip no sabe enviarla como se le pidió",
        }
    }
}

/// Cómo está el enlace.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EstadoEnlace {
    pub arriba: bool,
    /// Mbit/s (0 si no hay enlace o no se sabe).
    pub velocidad: u32,
    /// 0 no se sabe, 1 medio, 2 completo.
    pub duplex: u8,
}

impl EstadoEnlace {
    /// En una frase.
    pub fn texto(&self) -> String {
        if !self.arriba {
            return String::from("sin enlace");
        }
        alloc::format!(
            "con enlace a {} Mbit/s, {}",
            self.velocidad,
            match self.duplex {
                2 => "dúplex completo",
                1 => "dúplex medio",
                _ => "dúplex desconocido",
            }
        )
    }
}

/// Lo que se le pide al enlace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Negociar {
    /// Autonegociar anunciando todo lo que se pueda.
    Todo,
    /// Autonegociar anunciando solo estas velocidades (bits de `velocidades`).
    Solo(u32),
    /// Fijo, sin autonegociar: Mbit/s y dúplex completo o no.
    Fijo(u32, bool),
}

/// Velocidades, un bit por cada una (`Capacidades::velocidades`).
pub mod velocidades {
    pub const M10: u32 = 1 << 0;
    pub const M100: u32 = 1 << 1;
    pub const G1: u32 = 1 << 2;
    pub const G2_5: u32 = 1 << 3;
    pub const G5: u32 = 1 << 4;
    pub const G10: u32 = 1 << 5;
    pub const G20: u32 = 1 << 6;
    pub const G25: u32 = 1 << 7;
    pub const G40: u32 = 1 << 8;
    pub const G50: u32 = 1 << 9;
    pub const G100: u32 = 1 << 10;
    pub const G200: u32 = 1 << 11;
    pub const G400: u32 = 1 << 12;
}

/// Lo que sabe hacer un controlador.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capacidades {
    /// Lo más grande que puede llevar una trama tras su cabecera (`fijar_mtu`).
    pub mtu_maximo: u16,
    /// Colas de envío y de recepción; al menos 1.
    pub colas_envio: u16,
    pub colas_recepcion: u16,
    /// Escribe la suma de TCP y UDP (`Envio::suma`).
    pub suma_envio: bool,
    /// Comprueba las sumas recibidas (`Trama::suma`).
    pub suma_recepcion: bool,
    /// Parte segmentos TCP (`Envio::segmentar`) de hasta tantos bytes; 0 si no.
    pub segmentacion: u32,
    /// Pone y quita la etiqueta de VLAN (`Envio::vlan`, `Trama::vlan`).
    pub vlan: bool,
    /// Filtra por grupo (`filtrar`); si no, los acepta todos.
    pub filtro: bool,
    pub promiscuo: bool,
    /// Bits de `velocidades`.
    pub velocidades: u32,
    /// Despierta al equipo con un paquete mágico o al aparecer el enlace.
    pub despierta_magico: bool,
    pub despierta_enlace: bool,
}

impl Default for Capacidades {
    /// Tramas normales por una sola cola, sin ninguna ayuda.
    fn default() -> Capacidades {
        Capacidades {
            mtu_maximo: 1500,
            colas_envio: 1,
            colas_recepcion: 1,
            suma_envio: false,
            suma_recepcion: false,
            segmentacion: 0,
            vlan: false,
            filtro: false,
            promiscuo: false,
            velocidades: 0,
            despierta_magico: false,
            despierta_enlace: false,
        }
    }
}

/// Lo que dijo el chip de las sumas de una trama recibida.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Suma {
    /// No las comprobó: lo hace la pila.
    #[default]
    SinComprobar,
    /// La de IPv4 (si es IPv4) y la de TCP o UDP están bien.
    Bien,
}

/// Una trama recibida, sin el CRC. Una con error no se entrega: se cuenta.
#[derive(Clone, Debug, Default)]
pub struct Trama {
    pub datos: Vec<u8>,
    pub suma: Suma,
    /// La etiqueta de VLAN, si el chip la quitó de `datos`.
    pub vlan: Option<u16>,
    /// La cola por la que llegó.
    pub cola: u16,
}

impl From<Vec<u8>> for Trama {
    fn from(datos: Vec<u8>) -> Trama {
        Trama { datos, ..Trama::default() }
    }
}

/// La suma que tiene que escribir el chip: de `desde` hasta el final, en
/// `lugar`. En ese lugar ya viene la de la seudocabecera.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SumaEnvio {
    pub desde: u16,
    pub lugar: u16,
    /// El protocolo, para el chip que lo pide: 6 TCP o 17 UDP.
    pub protocolo: u8,
    pub ipv6: bool,
}

/// Una trama por enviar, sin el CRC. El chip rellena las cortas.
#[derive(Clone, Copy, Debug)]
pub struct Envio<'a> {
    pub datos: &'a [u8],
    pub cola: u16,
    pub vlan: Option<u16>,
    pub suma: Option<SumaEnvio>,
    /// Partirla en segmentos TCP de tantos bytes de datos (necesita `suma`).
    pub segmentar: Option<u16>,
}

impl<'a> Envio<'a> {
    /// Una trama completa, sin pedirle nada al chip.
    pub fn simple(datos: &'a [u8]) -> Envio<'a> {
        Envio { datos, cola: 0, vlan: None, suma: None, segmentar: None }
    }

    /// `true` si no pide nada.
    pub fn es_simple(&self) -> bool {
        self.cola == 0 && self.vlan.is_none() && self.suma.is_none() && self.segmentar.is_none()
    }
}

/// Lo que deja un aviso atendido.
#[derive(Debug, Default)]
pub struct Novedades {
    /// En el orden en que llegaron.
    pub tramas: Vec<Trama>,
    /// El enlace, si cambió.
    pub enlace: Option<EstadoEnlace>,
}

/// Qué recibir además de la MAC propia y la difusión.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filtro {
    pub grupos: Vec<[u8; 6]>,
    pub todos_los_grupos: bool,
    /// Otras direcciones propias.
    pub direcciones: Vec<[u8; 6]>,
    pub promiscuo: bool,
}

/// Contadores del chip o del controlador; los que no tenga quedan en 0.
#[derive(Clone, Debug, Default)]
pub struct Contadores {
    pub rx_tramas: u64,
    pub rx_bytes: u64,
    pub rx_errores: u64,
    /// Perdidas porque no había dónde ponerlas.
    pub rx_perdidas: u64,
    pub tx_tramas: u64,
    pub tx_bytes: u64,
    pub tx_errores: u64,
    pub interrupciones: u64,
    /// Los propios de este chip, con su nombre.
    pub otros: Vec<(String, u64)>,
}

/// Con qué puede despertar al equipo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Despertar {
    pub magico: bool,
    pub enlace: bool,
}

pub trait ControladorRed: Comun {
    /// La dirección con que recibe y envía. No puede ser de grupo ni ceros: si
    /// el chip no trae una válida, el controlador pone una local al azar y lo
    /// dice en su diario.
    fn mac(&self) -> [u8; 6];
    /// El nombre comercial del chip, con su versión.
    fn chip(&self) -> String;
    /// El último estado que se vio.
    fn enlace(&self) -> EstadoEnlace;
    /// Vuelve a leer el enlace; `Some` si cambió. Se llama cada segundo, por si
    /// la interrupción no llega: también es el lugar para notar que el aparato
    /// se colgó o ya no está.
    fn revisar_enlace(&mut self) -> Option<EstadoEnlace>;
    /// Llegó el aviso `numero` de los suyos (también el 0, sin nada, después de
    /// `reanudar`; puede llegar alguno de más): recoge lo recibido y lo enviado y
    /// vuelve a habilitar la interrupción. Si queda más de lo que conviene
    /// entregar de una vez (unas 256 tramas), se avisa a sí mismo y sigue luego.
    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades;
    /// Pone una trama en la cola de envío y vuelve enseguida: copia los datos.
    /// Lo que no esté en sus capacidades es `ErrorTx::NoSoportado`.
    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx>;

    fn capacidades(&self) -> Capacidades {
        Capacidades::default()
    }

    fn contadores(&self) -> Contadores {
        Contadores::default()
    }

    /// Cambia su dirección hasta que se suelte.
    fn fijar_mac(&mut self, _mac: [u8; 6]) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("cambiar la dirección MAC"))
    }

    fn fijar_mtu(&mut self, _mtu: u16) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("cambiar el MTU"))
    }

    fn filtrar(&mut self, _filtro: &Filtro) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("filtrar por dirección"))
    }

    /// Empieza a quitar y poner etiquetas de VLAN, solo para estas; `None` las
    /// deja en los datos.
    fn filtrar_vlan(&mut self, _vlan: Option<&[u16]>) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("las VLAN en el chip"))
    }

    fn negociar(&mut self, _como: Negociar) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("elegir la velocidad del enlace"))
    }

    /// Queda preparado para despertar al equipo desde el próximo `suspender`.
    fn despertar_con(&mut self, _que: Despertar) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("despertar al equipo"))
    }

    /// El nombre con que el servicio conserva entre arranques algo de este
    /// aparato (letras, cifras y «-»); `None` si no recuerda nada.
    fn recuerdo(&self) -> Option<String> {
        None
    }

    /// Lo que había guardado con ese nombre, o nada.
    fn recordar(&mut self, _guardado: Option<&[u8]>) {}

    /// Lo pendiente de guardar (`Some(Some)`) o de borrar (`Some(None)`). Es un
    /// secreto: no va al diario ni a `describir`.
    fn por_recordar(&mut self) -> Option<Option<Vec<u8>>> {
        None
    }

    /// El usuario pidió olvidar lo guardado.
    fn olvidar(&mut self) {}
}
