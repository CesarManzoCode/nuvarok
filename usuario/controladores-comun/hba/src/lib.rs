//! Lo común de los controladores cuyo firmware presenta unidades que hablan
//! SCSI. Cada módulo implementa `Adaptador` (su hardware: órdenes, colas,
//! topología, reinicio) y `Controlador` hace de él un controlador entero de la
//! familia `almacenamiento`: reconoce las unidades, traduce las órdenes, vence
//! plazos, recupera, duerme y avisa de lo que aparece y se va.
//!
//! Una orden que entró en el aparato no se da por terminada hasta que el
//! aparato la devuelve o se lo reinicia: mientras tanto puede tocar su memoria.

#![no_std]

extern crate alloc;

pub mod mapa;
pub mod motor;
pub mod util;

pub use motor::Controlador;

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::ModoInterrupcion;
use controlador::Fallo;
use controlador::familias::almacenamiento::{FalloOrden, InfoUnidad, Sentido};
use controlador::pci::{Dma, Tramo};
use scsi::{Rarezas, Resultado};

/// Algo que el firmware presenta y que puede ser una unidad.
#[derive(Clone)]
pub struct Hallado {
    /// Identifica a la misma cosa entre dos búsquedas; es el `destino` de sus
    /// órdenes.
    pub clave: u64,
    /// Lo que sabe el adaptador: transporte, lugar, límites, identificador.
    pub base: InfoUnidad,
    pub rarezas: Rarezas,
    /// Bits de `estado` que solo conoce el firmware (degradada, caída).
    pub estado: u32,
}

/// Una orden SCSI lista para el aparato.
pub struct Pedido<'a> {
    /// Menor que `Adaptador::ranuras`; no se repite entre las que están dentro.
    pub ranura: u16,
    pub destino: u64,
    pub cdb: &'a [u8],
    pub tramos: &'a [Tramo],
    /// Bytes que suman los tramos.
    pub largo: u32,
    pub direccion: Sentido,
    pub plazo_ms: u32,
}

/// Cómo acabó una orden para el aparato.
pub enum Final {
    /// Llegó a la unidad y contestó.
    Scsi(Resultado),
    /// No llegó a ejecutarse o falló en el camino.
    Fallo(FalloOrden),
    /// No se ejecutó y conviene mandarla de nuevo.
    Repetir,
}

pub struct Hecho {
    pub ranura: u16,
    pub fin: Final,
}

/// El hardware de un controlador con firmware.
pub trait Adaptador: Send {
    /// El dominio en que se fija la memoria de las órdenes.
    fn dma(&self) -> Dma;
    fn modo_interrupcion(&self) -> ModoInterrupcion;
    /// Órdenes a la vez que admite por `mandar` (al menos 2). Las propias del
    /// adaptador van aparte.
    fn ranuras(&self) -> u16;
    /// Contesta una orden de reconocimiento de algo que no habla SCSI (un
    /// volumen con protocolo propio). `None`: la orden va al aparato. El error
    /// es el sentido como `(clave, asc, ascq)`.
    fn simular(&mut self, _destino: u64, _cdb: &[u8]) -> Option<Result<Vec<u8>, (u8, u8, u8)>> {
        None
    }
    /// Deja la orden en el aparato. Con un `Err` no quedó nada en él.
    fn mandar(&mut self, pedido: &Pedido<'_>) -> Result<(), FalloOrden>;
    /// Toca los timbres pendientes.
    fn empujar(&mut self) {}
    /// Recoge lo terminado desde la última vez.
    fn recoger(&mut self, hechos: &mut Vec<Hecho>);
    /// Llegó la interrupción `numero`: apaga su causa y la rearma.
    fn atender(&mut self, numero: u32);
    /// Mira la salud del firmware. `Err`: está colgado y hay que reiniciarlo.
    fn revisar(&mut self) -> Result<(), Fallo>;
    /// `true` si desde la última vez el firmware avisó de cambios en lo que hay.
    fn cambios(&mut self) -> bool;
    /// Todo lo que hay ahora. Puede mandar órdenes propias.
    fn listar(&mut self) -> Result<Vec<Hallado>, Fallo>;
    /// Pide sacar la orden de una ranura; igual termina por `recoger`.
    fn abortar(&mut self, _ranura: u16) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("abortar una orden en este controlador"))
    }
    /// Reinicia un destino colgado.
    fn reiniciar_destino(&mut self, destino: u64) -> Result<(), Fallo>;
    /// Reinicia el controlador entero. Al volver con `Ok` no queda ninguna
    /// orden dentro y vuelve a admitirlas.
    fn reiniciar(&mut self) -> Result<(), Fallo>;
    /// Manda al medio la caché del controlador.
    fn vaciar_cache(&mut self) -> Result<(), Fallo>;
    /// Sin DMA ni interrupciones hasta `reanudar`.
    fn suspender(&mut self);
    /// `Ok(true)`: hubo que arrancarlo de nuevo.
    fn reanudar(&mut self) -> Result<bool, Fallo>;
    /// Detiene todo y apaga el bus maestro. Se puede llamar más de una vez.
    fn apagar(&mut self);
    fn ausente(&self) -> bool;
    /// Chip, firmware, colas y contadores.
    fn describir(&self) -> String;
}
