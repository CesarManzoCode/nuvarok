//! Una interfaz (o un aparato entero) de USB.
//!
//! Un módulo recibe **una función** del aparato: la interfaz que eligió su regla
//! y las que van con ella (una asociación de interfaces, la de datos de CDC). Las
//! puede manejar todas; las demás del aparato son de otros controladores.
//!
//! Hay dos formas de transferir:
//! - Con espera: `control_entrada`, `control_salida`, `leer`, `escribir`.
//! - Asíncrona: `encolar` devuelve un `id` enseguida; al terminar llega el aviso
//!   `AVISO` con ese `id` en `datos[0]`, y `recoger(id)` da el resultado. Es la
//!   de los puntos de interrupción e isócronos y la de tener varias en vuelo.
//!
//! Tras un `Causa::Rechazado` en un punto que no es el 0, hay que llamar a
//! `despejar` antes de volver a usarlo.

use alloc::string::String;
use alloc::vec::Vec;

use crate::avisos::Avisos;
use crate::fallo::Fallo;

/// Bits de `Pedido::tipo` (USB 2.0, 9.3).
pub mod tipo {
    pub const HACIA_EL_EQUIPO: u8 = 0x80;
    pub const ESTANDAR: u8 = 0x00;
    pub const CLASE: u8 = 0x20;
    pub const FABRICANTE: u8 = 0x40;
    pub const APARATO: u8 = 0x00;
    pub const INTERFAZ: u8 = 0x01;
    pub const PUNTO: u8 = 0x02;
    pub const OTRO: u8 = 0x03;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Velocidad {
    /// 1.5 Mbit/s.
    Baja,
    /// 12 Mbit/s.
    Completa,
    /// 480 Mbit/s.
    Alta,
    /// 5 Gbit/s.
    Super,
    /// 10 Gbit/s o más.
    SuperPlus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoPunto {
    Control,
    Isocrono,
    Bulk,
    Interrupcion,
}

/// Un punto (*endpoint*) de una interfaz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Punto {
    /// Con el bit 7 encendido, hacia el equipo.
    pub direccion: u8,
    pub tipo: TipoPunto,
    /// Los atributos tal como vienen (los isócronos llevan ahí su sincronía y uso).
    pub atributos: u8,
    /// Bytes por paquete, sin los bits de paquetes extra.
    pub paquete_maximo: u16,
    /// Paquetes por microtrama (alta velocidad) o por intervalo (SuperSpeed), desde 1.
    pub por_intervalo: u8,
    /// `bInterval` tal como viene.
    pub intervalo: u8,
    /// Paquetes por ráfaga en SuperSpeed, desde 1; 1 si no aplica.
    pub rafaga: u8,
    /// Corrientes que admite en SuperSpeed (0 = ninguna).
    pub corrientes: u32,
}

impl Punto {
    pub fn es_entrada(&self) -> bool {
        self.direccion & 0x80 != 0
    }

    /// Bytes que puede mover por intervalo.
    pub fn bytes_por_intervalo(&self) -> usize {
        usize::from(self.paquete_maximo) * usize::from(self.por_intervalo.max(1)) * usize::from(self.rafaga.max(1))
    }
}

/// Una alternativa de una interfaz.
#[derive(Clone, Debug)]
pub struct Interfaz {
    pub numero: u8,
    pub alternativa: u8,
    pub clase: u8,
    pub subclase: u8,
    pub protocolo: u8,
    pub nombre: String,
    pub puntos: Vec<Punto>,
    /// Los descriptores que van entre el de la interfaz y el del punto siguiente,
    /// y los que siguen a cada punto, crudos y en orden (los de su clase).
    pub extra: Vec<u8>,
}

impl Interfaz {
    /// El primer punto de ese tipo y sentido.
    pub fn punto(&self, tipo: TipoPunto, entrada: bool) -> Option<&Punto> {
        self.puntos.iter().find(|p| p.tipo == tipo && p.es_entrada() == entrada)
    }

    /// Los descriptores de `extra`, uno por uno y con su encabezado; se detiene
    /// en el primero mal formado.
    pub fn descriptores(&self) -> impl Iterator<Item = &[u8]> {
        let mut resto = self.extra.as_slice();
        core::iter::from_fn(move || {
            let largo = usize::from(*resto.first()?);
            if largo < 2 || largo > resto.len() {
                return None;
            }
            let (este, sigue) = resto.split_at(largo);
            resto = sigue;
            Some(este)
        })
    }
}

/// Un pedido de control sin sus datos.
#[derive(Clone, Copy, Debug)]
pub struct Pedido {
    /// Bits de `tipo`; el del sentido lo pone la llamada.
    pub tipo: u8,
    pub pedido: u8,
    pub valor: u16,
    pub indice: u16,
}

/// Lo que se encola en un punto.
#[derive(Debug)]
pub enum Transferencia {
    /// Bulk o interrupción hacia el equipo: hasta `usize` bytes.
    Leer(usize),
    /// Bulk o interrupción hacia el aparato. Con `true` termina con un paquete
    /// vacío si el largo es múltiplo del paquete.
    Escribir(Vec<u8>, bool),
    /// Isócrona hacia el equipo: el largo de cada paquete.
    LeerIsocrona(Vec<u32>),
    /// Isócrona hacia el aparato: los datos seguidos y el largo de cada paquete.
    EscribirIsocrona(Vec<u8>, Vec<u32>),
    /// Bulk de SuperSpeed por una corriente abierta con `abrir_corrientes`.
    LeerCorriente(u16, usize),
    EscribirCorriente(u16, Vec<u8>),
}

/// Un paquete isócrono terminado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaqueteIsocrono {
    /// Dónde empieza en `Terminada::datos` (en lectura).
    pub desplazamiento: u32,
    /// Bytes que se movieron de verdad.
    pub largo: u32,
    /// `false` si ese paquete se perdió o llegó con error.
    pub bien: bool,
}

/// Una transferencia asíncrona terminada.
#[derive(Debug)]
pub struct Terminada {
    /// Lo leído; al escribir vuelve el búfer, para usarlo de nuevo.
    pub datos: Vec<u8>,
    /// Bytes que se movieron.
    pub largo: usize,
    pub paquetes: Vec<PaqueteIsocrono>,
    /// Número de la microtrama en que empezó (isócronas).
    pub trama: u32,
}

pub trait AparatoUsb: Send {
    fn fabricante(&self) -> u16;
    fn producto(&self) -> u16;
    /// `bcdDevice`.
    fn version(&self) -> u16;
    fn velocidad(&self) -> Velocidad;
    /// Fabricante, producto y número de serie, en texto; vacíos si no los da.
    fn textos(&self) -> (String, String, String);
    /// Dónde está enchufado, siempre igual para el mismo puerto.
    fn ruta(&self) -> String;

    /// El descriptor del aparato (18 bytes) y el de la configuración, crudos.
    fn descriptores(&self) -> (Vec<u8>, Vec<u8>);
    /// Las interfaces de este controlador con todas sus alternativas. La primera
    /// es la que eligió la regla.
    fn interfaces(&self) -> Vec<Interfaz>;
    /// Toma otra interfaz del mismo aparato que nadie esté usando.
    fn tomar_interfaz(&mut self, numero: u8) -> Result<(), Fallo>;
    /// Cambia la alternativa: abre sus puntos y cierra los de la anterior.
    fn alternar(&mut self, interfaz: u8, alternativa: u8) -> Result<(), Fallo>;
    /// Cambia de configuración. Solo si el aparato entero es de este controlador;
    /// después `interfaces` es otra.
    fn configurar(&mut self, configuracion: u8) -> Result<(), Fallo>;

    /// Control hacia el equipo; devuelve cuántos bytes contestó.
    fn control_entrada(&self, pedido: Pedido, destino: &mut [u8], plazo_ms: u32) -> Result<usize, Fallo>;
    /// Control hacia el aparato.
    fn control_salida(&self, pedido: Pedido, datos: &[u8], plazo_ms: u32) -> Result<(), Fallo>;
    /// Lee de un punto bulk o de interrupción, hasta un paquete corto.
    fn leer(&self, punto: u8, destino: &mut [u8], plazo_ms: u32) -> Result<usize, Fallo>;
    /// Escribe entero en un punto bulk o de interrupción.
    fn escribir(&self, punto: u8, datos: &[u8], plazo_ms: u32) -> Result<(), Fallo>;

    /// Encola una transferencia. Al terminar llega el aviso `aviso` de `avisos`
    /// con el `id` en `datos[0]`; hay que recogerla aunque haya fallado.
    fn encolar(&self, punto: u8, que: Transferencia, avisos: &Avisos, aviso: u32) -> Result<u64, Fallo>;
    /// El resultado de una terminada; `Causa::Lleno` si todavía no terminó.
    fn recoger(&self, id: u64) -> Result<Terminada, Fallo>;
    /// Cancela las encoladas de un punto. Cada una termina igual, con su aviso y
    /// un fallo (`Causa::Suspendido`), o bien si alcanzó a terminar.
    fn cancelar(&self, punto: u8) -> Result<(), Fallo>;
    /// Quita el rechazo de un punto y vuelve a empezar su secuencia.
    fn despejar(&self, punto: u8) -> Result<(), Fallo>;
    /// Prepara `cuantas` corrientes en puntos bulk de SuperSpeed; devuelve cuántas dio.
    fn abrir_corrientes(&mut self, puntos: &[u8], cuantas: u16) -> Result<u16, Fallo>;
    /// El número de microtrama de ahora, para las isócronas.
    fn trama(&self) -> Result<u32, Fallo>;

    /// Reinicia el puerto y vuelve a dejar la configuración y las alternativas
    /// como estaban. Las transferencias encoladas terminan con un fallo. Si el
    /// aparato vuelve siendo otro (tras subirle firmware), da `Causa::Ausente` y
    /// el otro llega como un aparato nuevo.
    fn reiniciar(&mut self) -> Result<(), Fallo>;
    /// Suspende el puerto; con `despertar`, el aparato puede pedir que lo reanuden.
    fn suspender(&mut self, despertar: bool) -> Result<(), Fallo>;
    fn reanudar(&mut self) -> Result<(), Fallo>;
    /// `true` cuando ya no está enchufado: todo lo demás da `Causa::Ausente`.
    fn ausente(&self) -> bool;
    /// Llega el aviso `aviso` cuando el aparato se desenchufa.
    fn avisar_retiro(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo>;
}
