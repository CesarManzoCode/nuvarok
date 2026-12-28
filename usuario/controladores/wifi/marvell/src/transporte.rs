//! Lo que el controlador le pide a un bus: mandar órdenes y tramas al firmware y
//! recoger lo que conteste. Las órdenes son las mismas por PCIe, USB y SDIO;
//! cambia cómo se cargan el firmware y los búferes.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::wifi::ErrorTx;
use controlador::modulo::Diario;
use controlador::Fallo;

/// El aviso con que un transporte se llama a sí mismo cuando guardó algo
/// mientras esperaba. Es el mismo que llega tras reanudar.
pub const AVISO_PENDIENTE: u32 = 0;

/// Cabecera de interfaz de PCIe y SDIO: largo y clase.
pub const CABECERA_BUS: usize = 4;
pub const CLASE_DATOS: u16 = 0;
pub const CLASE_ORDEN: u16 = 1;
pub const CLASE_AVISO: u16 = 3;

/// Antepone la cabecera de interfaz a lo que va al firmware.
pub fn con_cabecera(clase: u16, datos: &[u8]) -> Vec<u8> {
    let largo = CABECERA_BUS.saturating_add(datos.len()).min(u16::MAX as usize);
    let mut v = Vec::with_capacity(largo);
    v.extend_from_slice(&(largo as u16).to_le_bytes());
    v.extend_from_slice(&clase.to_le_bytes());
    v.extend_from_slice(datos);
    v
}

/// Lo que dejó el bus en una pasada.
#[derive(Default)]
pub struct Recogido {
    /// Respuestas a órdenes, desde su cabecera.
    pub respuestas: Vec<Vec<u8>>,
    /// Avisos: la causa (4 bytes) y su cuerpo.
    pub avisos: Vec<Vec<u8>>,
    /// Paquetes recibidos, desde su descriptor de recepción.
    pub datos: Vec<Vec<u8>>,
    /// Las enviadas con marca, y si salieron.
    pub enviadas: Vec<(u32, bool)>,
    /// Lo que hay que dejar en el diario.
    pub notas: Vec<String>,
    /// El firmware dejó de funcionar, con lo que se sepa del porqué.
    pub caido: Option<String>,
    /// Volvió a haber lugar para enviar.
    pub hay_lugar: bool,
}

impl Recogido {
    pub fn vacio(&self) -> bool {
        self.respuestas.is_empty()
            && self.avisos.is_empty()
            && self.datos.is_empty()
            && self.enviadas.is_empty()
            && self.notas.is_empty()
            && self.caido.is_none()
            && !self.hay_lugar
    }

    /// Añade al final lo de `otro`.
    pub fn juntar(&mut self, mut otro: Recogido) {
        self.respuestas.append(&mut otro.respuestas);
        self.avisos.append(&mut otro.avisos);
        self.datos.append(&mut otro.datos);
        self.enviadas.append(&mut otro.enviadas);
        self.notas.append(&mut otro.notas);
        self.caido = self.caido.take().or(otro.caido);
        self.hay_lugar |= otro.hay_lugar;
    }
}

pub trait Transporte: Send {
    /// Manda una orden sin esperar la respuesta. Va una a la vez.
    fn mandar(&mut self, orden: &[u8]) -> Result<(), Fallo>;
    /// Un descriptor de envío con su trama. No espera.
    fn transmitir(&mut self, paquete: &[u8], marca: u32) -> Result<(), ErrorTx>;
    /// Llegó el aviso `numero`; `id` es el de la transferencia, si es de una.
    fn atender(&mut self, numero: u32, id: u64, salida: &mut Recogido);
    /// Mira si llegó algo sin esperar la interrupción.
    fn sondear(&mut self, salida: &mut Recogido);
    /// Comprobación periódica de que el aparato sigue ahí.
    fn revisar(&mut self, salida: &mut Recogido);
    /// Saca al firmware de su sueño antes de hablarle.
    fn despertar(&mut self) -> Result<(), Fallo>;
    /// Manda la confirmación de que puede dormir.
    fn dejar_dormir(&mut self, confirmacion: &[u8]) -> Result<(), Fallo>;
    /// La orden que el bus necesita antes de iniciar el firmware (código y
    /// cuerpo).
    fn orden_previa(&mut self) -> Option<(u16, Vec<u8>)> {
        None
    }
    /// Lo que mide cada búfer de envío del firmware.
    fn bufer(&self) -> u16;
    /// El puerto que sigue al último de envío, que dice el firmware (SDIO).
    fn fijar_puertos(&mut self, _fin: u16) {}
    /// Si el firmware de este chip tiene la búsqueda extendida.
    fn busqueda_extendida(&self) -> bool;
    /// El archivo de firmware que se cargó.
    fn firmware(&self) -> &str;
    /// Si el firmware de este chip deja que la autenticación la haga el equipo
    /// (SAE y el cambio rápido).
    fn autentica_el_equipo(&self) -> bool {
        false
    }
    /// Vuelve a cargar el firmware desde cero.
    fn reiniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo>;
    fn suspender(&mut self) -> Vec<String>;
    /// `true` si el chip perdió lo que tenía y se volvió a cargar.
    fn reanudar(&mut self, diario: &mut Diario) -> Result<bool, Fallo>;
    fn ausente(&self) -> bool;
    fn describir(&self) -> String;
}
