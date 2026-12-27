//! Módems celulares: los usa el servicio `buses`, todos desde un solo hilo.
//!
//! El controlador no sabe de redes celulares: da los puertos de control del
//! módem (por donde hablan MBIM, QMI o las órdenes AT) y mueve paquetes IP. Qué
//! se dice por esos puertos lo sabe el crate `modem`, igual para todos.
//!
//! Un aparato con varias funciones (USB) puede tener varios controladores: el
//! servicio los junta por `ubicacion`.
//!
//! **Lo mínimo**: arrancar, `ubicacion`, `identificador`, `puertos`, `escribir`,
//! `leer` y `atender`. Sin `datos`, los paquetes van por PPP en un puerto AT.
//!
//! Lo que se recibe viene de un aparato ajeno: nada se da por bueno arriba.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;

use crate::fallo::Fallo;
use crate::familias::Comun;
pub use crate::familias::Reanudacion;
use crate::modulo::Familia;

/// La familia, para `modulo!` y para el servicio.
pub struct Modem;

impl Familia for Modem {
    const NOMBRE: &'static str = "modem";
    type Controlador = Box<dyn ControladorModem>;
}

/// Qué protocolo se habla por un puerto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Habla {
    /// Un mensaje entero por `escribir` y por `leer`.
    Mbim,
    /// Un mensaje QMUX entero por `escribir` y por `leer`.
    Qmi,
    /// Un puerto serie: bytes sueltos (órdenes AT y PPP).
    At,
    /// Un mensaje XMMRPC entero por `escribir` y por `leer`; va con un puerto AT.
    XmmRpc,
}

#[derive(Clone, Debug)]
pub struct PuertoControl {
    pub habla: Habla,
    pub nombre: String,
    /// Lo más que cabe en una llamada a `escribir`.
    pub maximo: usize,
}

/// Cómo sabe mover paquetes IP.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OfertaDatos {
    /// Versión mayor de QMAP que entiende el controlador; 0 si no multiplexa así.
    pub qmap: u8,
    /// Lo más que puede recibir en una transferencia.
    pub max_descarga: u32,
    pub max_datagramas: u32,
    /// Tipo de enlace de QMI (2 USB, 3 PCIe) y su interfaz.
    pub enlace: u32,
    pub interfaz: u32,
    /// Cuántas conexiones de datos a la vez.
    pub sesiones: u8,
    pub mtu: u16,
}

/// Lo que pasó al atender un aviso o un plazo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Novedades {
    /// Algún puerto de control tiene algo que leer.
    pub control: bool,
    /// Llegaron paquetes.
    pub datos: bool,
    /// Volvió a haber lugar para enviar.
    pub puede_enviar: bool,
    /// El módem se reinició: hay que rehacer la conversación desde cero.
    pub reiniciado: bool,
}

pub trait ControladorModem: Comun {
    fn modelo(&self) -> String;
    /// El aparato físico: igual en todas las funciones de uno mismo.
    fn ubicacion(&self) -> String;
    /// Fabricante y producto, USB o PCI.
    fn identificador(&self) -> (u16, u16);
    /// Los puertos de control, en orden fijo.
    fn puertos(&self) -> Vec<PuertoControl>;
    /// Manda por el puerto `puerto` de `puertos()`. No espera la respuesta.
    fn escribir(&mut self, puerto: usize, datos: &[u8]) -> Result<(), Fallo>;
    /// Lo siguiente que llegó por ese puerto, sin esperar.
    fn leer(&mut self, puerto: usize) -> Result<Option<Vec<u8>>, Fallo>;
    /// Llegó el aviso `numero` de su contexto.
    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades;
    /// Cuándo hay que llamar a `vencer` (monotónico, ns).
    fn proximo_plazo(&self) -> i64 {
        i64::MAX
    }
    fn vencer(&mut self) -> Novedades {
        Novedades::default()
    }

    /// `None` si no tiene camino propio para los datos.
    fn datos(&self) -> Option<OfertaDatos> {
        None
    }
    /// Prepara el camino de datos con lo acordado con el módem.
    fn activar_datos(&mut self, _qmap: u8, _max_descarga: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("datos por el módem"))
    }
    /// Los paquetes van en tramas 802.3 (QMI sin IP desnuda). Después de
    /// `activar_datos`.
    fn tramas_ethernet(&mut self) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("tramas 802.3"))
    }
    fn desactivar_datos(&mut self) {}
    /// Las sesiones se cuentan desde 0; con QMAP, el «mux id» es la sesión más 1.
    ///
    /// Envía paquetes IP de la sesión; devuelve cuántos aceptó (0 si no hay
    /// lugar: llegará `puede_enviar`).
    fn enviar_ip(&mut self, _sesion: u8, _paquetes: &[&[u8]]) -> Result<usize, Fallo> {
        Err(Fallo::no_soportado("datos por el módem"))
    }
    /// Los paquetes que llegaron, con su sesión.
    fn recibir_ip(&mut self) -> Vec<(u8, Vec<u8>)> {
        Vec::new()
    }

    /// Reinicia el módem entero.
    fn reiniciar_aparato(&mut self) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("reiniciar el módem"))
    }
    /// El método de ACPI que reinicia el aparato, cuando solo así vuelve: quien
    /// lo aloja lo suelta (`ausente`), lo evalúa y lo toma de nuevo.
    fn reinicio_fisico(&self) -> Option<&'static str> {
        None
    }
    /// Si puede despertar al equipo mientras duerme (se pide antes de
    /// `suspender`).
    fn despertar_remoto(&mut self, _activar: bool) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("despertar el equipo"))
    }
    /// Sin conexión de datos ni órdenes (o al volver a tenerlas): ahorrar.
    fn ahorrar(&mut self, _ocioso: bool) {}
}
