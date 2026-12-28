//! Lo que el controlador le pide a un bus: órdenes al firmware, tramas que
//! salen y lo que llega. PCIe usa anillos de mensajes y USB el protocolo BCDC.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::wifi::ErrorTx;
use controlador::modulo::Diario;
use controlador::Fallo;

/// El aviso con que un transporte se llama a sí mismo cuando guardó algo
/// mientras esperaba una respuesta. Es el mismo que llega tras reanudar.
pub const AVISO_PENDIENTE: u32 = 0;

/// Lo que dejó el bus en una pasada.
#[derive(Default)]
pub struct Recogido {
    /// Tramas Ethernet de datos, cada una con el índice de su interfaz en el
    /// firmware.
    pub tramas: Vec<(u8, Vec<u8>)>,
    /// Tramas 802.11 oídas en monitor, como las entrega el firmware.
    pub monitor: Vec<Vec<u8>>,
    /// Tramas con avisos del firmware, que no se mezclan con las de datos.
    pub avisos: Vec<Vec<u8>>,
    /// Lo que hay que dejar en el diario.
    pub notas: Vec<String>,
    /// Las enviadas con marca, y si salieron.
    pub enviadas: Vec<(u32, bool)>,
    /// El firmware dejó de funcionar, con lo que se sepa del porqué.
    pub caido: Option<String>,
    /// Volvió a haber lugar para enviar.
    pub hay_lugar: bool,
}

impl Recogido {
    pub fn vacio(&self) -> bool {
        self.tramas.is_empty()
            && self.monitor.is_empty()
            && self.avisos.is_empty()
            && self.notas.is_empty()
            && self.enviadas.is_empty()
            && self.caido.is_none()
            && !self.hay_lugar
    }

    /// Añade al final lo de `otro`.
    pub fn juntar(&mut self, mut otro: Recogido) {
        self.tramas.append(&mut otro.tramas);
        self.monitor.append(&mut otro.monitor);
        self.avisos.append(&mut otro.avisos);
        self.notas.append(&mut otro.notas);
        self.enviadas.append(&mut otro.enviadas);
        self.caido = self.caido.take().or(otro.caido);
        self.hay_lugar |= otro.hay_lugar;
    }
}

pub trait Transporte: Send {
    /// Una orden del firmware a la interfaz `interfaz` (su índice en él) y su
    /// respuesta (hasta `respuesta` bytes). Con `escribir` cambia algo; sin
    /// ella, pregunta.
    fn orden(&mut self, interfaz: u8, orden: u32, escribir: bool, datos: &[u8], respuesta: usize) -> Result<Vec<u8>, Fallo>;
    /// Una trama Ethernet con su prioridad 802.1D. No espera.
    fn transmitir(&mut self, interfaz: u8, trama: &[u8], prioridad: u8, marca: u32) -> Result<(), ErrorTx>;
    /// Llegó el aviso `numero`; `id` es el de la transferencia, si es de una.
    fn atender(&mut self, numero: u32, id: u64, salida: &mut Recogido);
    /// Comprobación periódica de que el firmware sigue vivo.
    fn revisar(&mut self, salida: &mut Recogido);
    /// Recoge lo que ya llegó sin esperar a su aviso: para esperar un aviso del
    /// firmware en medio de una petición.
    fn sondear(&mut self, salida: &mut Recogido);
    /// Si la interfaz pasa a ser punto de acceso (cambia cómo se encolan).
    fn modo_punto(&mut self, interfaz: u8, si: bool);
    /// Ya no hay con quién hablar: se sueltan las colas de envío de una
    /// interfaz, o todas.
    fn soltar_destinos(&mut self, interfaz: Option<u8>);
    /// Si sabe recibir las tramas 802.11 del modo monitor.
    fn da_monitor(&self) -> bool {
        false
    }
    /// Un archivo de calibración regulatoria (CLM) para este chip, si hay.
    fn clm(&mut self) -> Option<(String, Vec<u8>)>;
    /// Vuelve a cargar el firmware desde cero.
    fn reiniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo>;
    fn suspender(&mut self) -> Vec<String>;
    /// `true` si el chip perdió lo que tenía y se volvió a cargar.
    fn reanudar(&mut self, diario: &mut Diario) -> Result<bool, Fallo>;
    fn ausente(&self) -> bool;
    fn describir(&self) -> String;
}
