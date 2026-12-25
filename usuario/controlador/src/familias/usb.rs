//! Anfitriones USB: xHCI, EHCI, OHCI y UHCI. Los usa el servicio `usb`, que
//! pone todo lo que no depende del controlador: enumerar, los concentradores,
//! las configuraciones, las clases y a quién se le da cada interfaz.
//!
//! El anfitrión hace tres cosas: sus puertos raíz, los aparatos que el servicio
//! le agrega (con sus puntos) y mover transferencias. Un solo hilo lo llama, el
//! del servicio, y solo pueden esperar las funciones que lo dicen.
//!
//! # La vida de un aparato
//! 1. `Suceso::Puerto(n)` o un puerto conectado al arrancar. El servicio llama a
//!    `conectar_puerto`, que lo deja habilitado y dice su velocidad.
//! 2. `agregar` da su **ranura** (1..=255) con el punto 0 abierto. En xHCI es la
//!    del chip; los demás numeran las suyas.
//! 3. Dirección. Con `Capacidades::asigna_direccion` (xHCI) el servicio llama a
//!    `direccionar` y el chip manda `SET_ADDRESS`. Sin ella, el servicio elige la
//!    dirección, manda `SET_ADDRESS` por el punto 0 (que habla con la 0) y con
//!    `direccionar` le dice al anfitrión cuál quedó.
//! 4. `fijar_paquete_cero`, `abrir`, `encolar`…
//! 5. `quitar`. Lo encolado se suelta sin ningún suceso.
//!
//! # Transferencias
//! `encolar` vuelve enseguida. Cada una termina una sola vez, con un
//! `Suceso::Terminada` que trae el `id` que le puso el servicio, o sale en la
//! lista que devuelve `cancelar`.
//!
//! Las de un punto terminan en orden. Un fin que `Fin::detiene` deja el punto
//! **detenido**: el anfitrión no sigue con lo que hay detrás y `encolar` da
//! `Causa::Rechazado` hasta que el servicio llame a `cancelar`, que lo vacía y
//! lo deja listo. Los isócronos no se detienen: cada paquete dice si llegó.
//!
//! # Baja y plena velocidad detrás de alta (`Tt`)
//! Un aparato de esos lleva el concentrador que traduce. EHCI parte las
//! transacciones (SSPLIT/CSPLIT) con la dirección de ese concentrador
//! (`direccionar` se la dio) y `Tt::puerto`; xHCI lo hace solo; OHCI y UHCI no
//! tienen puertos de alta velocidad y nunca lo reciben. Limpiar el búfer del
//! concentrador tras un error (`CLEAR_TT_BUFFER`) lo hace el servicio.
//!
//! # Compañeros de EHCI
//! Un aparato de baja o plena velocidad en un puerto de EHCI es de su OHCI o
//! UHCI: `conectar_puerto` cede el puerto (`PORT_OWNER`) y contesta
//! `Conexion::Cedida`; el compañero lo ve llegar como cualquier conexión. El
//! servicio arranca los EHCI antes que los demás para que, al encender
//! `CONFIGFLAG`, no le quiten a un compañero un aparato ya enumerado.
//!
//! # Lo mínimo
//! Las funciones sin cuerpo. Las demás contestan `no_soportado` y se anuncian en
//! `capacidades` o en `PuertoRaiz`. El firmware se pide con `leer_ya`.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;

pub use crate::buses::usb::{PaqueteIsocrono, Punto, TipoPunto, Velocidad};
use crate::fallo::Fallo;
use crate::familias::{Comun, Reanudacion};
use crate::modulo::Familia;
use crate::pci::{Dma, Tramo};

/// La familia, para `modulo!`.
pub struct Usb;

impl Familia for Usb {
    const NOMBRE: &'static str = "usb";
    type Controlador = Box<dyn AnfitrionUsb>;
}

/// Lo que sabe hacer un anfitrión. No cambia mientras viva.
#[derive(Clone, Debug)]
pub struct Capacidades {
    /// Tipo y versión, para mostrar: `xHCI 1.10`, `EHCI 1.00`.
    pub nombre: String,
    /// Versión de la interfaz, en BCD (0x0110).
    pub version: u16,
    /// El chip elige la dirección y manda `SET_ADDRESS` (xHCI).
    pub asigna_direccion: bool,
    /// Bytes de una transferencia como mucho; al menos 64 KiB.
    pub max_transferencia: usize,
    /// Paquetes de una transferencia isócrona como mucho; 0 si no las hace.
    pub max_paquetes: usize,
    /// Corrientes por punto como mucho; 0 si no las hace.
    pub corrientes: u16,
    /// Acepta `Datos::Fijados` (memoria fijada con `AnfitrionUsb::dma`).
    pub fijados: bool,
    /// Cada cuántas microtramas da la vuelta `trama`; potencia de dos.
    pub vuelta_trama: u32,
}

/// Un puerto raíz.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PuertoRaiz {
    /// Desde 1.
    pub numero: u8,
    /// De SuperSpeed. Un conector azul son dos puertos, uno de cada clase.
    pub usb3: bool,
    /// Lo que va enchufado no se puede quitar.
    pub fijo: bool,
    /// Se le puede cortar la corriente.
    pub con_energia: bool,
    /// Admite L1 (LPM de USB 2).
    pub l1: bool,
    /// Admite U1 y U2.
    pub u1u2: bool,
}

/// Cambios de un puerto desde la última vez que se borraron.
pub mod cambio {
    pub const CONEXION: u32 = 1 << 0;
    /// Se deshabilitó solo (un error del bus).
    pub const HABILITADO: u32 = 1 << 1;
    /// Terminó de reanudarse, o cambió el estado del enlace.
    pub const ENLACE: u32 = 1 << 2;
    pub const SOBRECORRIENTE: u32 = 1 << 3;
    pub const REINICIO: u32 = 1 << 4;
    /// Un puerto de SuperSpeed no pudo configurar su enlace.
    pub const CONFIGURACION: u32 = 1 << 5;
    pub const TODOS: u32 = 0x3f;
}

/// El estado del enlace. Los de USB 2 usan `U0`, `U2` (L1), `U3` (suspendido) y
/// `Reanudando`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Enlace {
    U0,
    U1,
    U2,
    U3,
    Deshabilitado,
    /// Sin nadie del otro lado.
    #[default]
    Buscando,
    /// SuperSpeed que falló: pide un reinicio en caliente.
    Inactivo,
    Entrenando,
    /// Modo de cumplimiento: pide un reinicio en caliente.
    Cumplimiento,
    Reanudando,
    Otro,
}

/// Cómo está un puerto.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EstadoPuerto {
    pub conectado: bool,
    pub habilitado: bool,
    pub energia: bool,
    pub sobrecorriente: bool,
    pub enlace: Enlace,
    /// Bits de `cambio`.
    pub cambios: u32,
    /// El registro tal como se leyó, para los mensajes.
    pub bruto: u32,
}

/// La velocidad de un enlace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VelocidadEnlace {
    pub velocidad: Velocidad,
    /// Mbit/s en total; 0 si no se sabe.
    pub mbps: u32,
    /// Carriles por sentido (2 en Gen 1x2 y Gen 2x2).
    pub carriles: u8,
    /// Cómo la llama el controlador (el identificador de velocidad de xHCI); 0
    /// si no la dio él.
    pub identificador: u8,
}

impl VelocidadEnlace {
    pub const fn de(velocidad: Velocidad) -> VelocidadEnlace {
        let mbps = match velocidad {
            Velocidad::Baja => 1,
            Velocidad::Completa => 12,
            Velocidad::Alta => 480,
            Velocidad::Super => 5000,
            Velocidad::SuperPlus => 10000,
        };
        VelocidadEnlace { velocidad, mbps, carriles: 1, identificador: 0 }
    }
}

/// En qué quedó `conectar_puerto`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conexion {
    /// Habilitado, con un aparato que contesta en la dirección 0.
    Lista(VelocidadEnlace),
    /// Ahora es del controlador compañero.
    Cedida,
    /// Ya no hay nada conectado.
    Vacio,
}

/// El concentrador de alta velocidad que traduce para un aparato lento.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tt {
    /// Su ranura.
    pub concentrador: u8,
    /// El puerto **de ese concentrador** por el que cuelga el aparato.
    pub puerto: u8,
    /// Tiene un traductor por puerto y está en ese modo.
    pub multiple: bool,
    /// `TT Think Time` (0..=3: 8, 16, 24 o 32 tiempos de bit de plena velocidad).
    pub pensar: u8,
}

/// Un aparato que se le da al anfitrión.
#[derive(Clone, Copy, Debug)]
pub struct NuevoAparato {
    pub puerto_raiz: u8,
    /// Puertos de los concentradores intermedios, 4 bits por nivel, el primero
    /// abajo (la *route string* de USB 3). 0 si cuelga de un puerto raíz.
    pub ruta: u32,
    /// Concentradores en medio.
    pub nivel: u8,
    pub velocidad: VelocidadEnlace,
    pub tt: Option<Tt>,
}

/// Lo que hay que saber de un concentrador ya configurado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DatosConcentrador {
    pub puertos: u8,
    pub tt_multiple: bool,
    /// Como `Tt::pensar`.
    pub pensar: u8,
}

/// Un punto que se abre.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PuntoNuevo {
    pub punto: Punto,
    /// `wBytesPerInterval`, o `dwBytesPerInterval` del complemento de
    /// SuperSpeedPlus; 0 si no lo trae.
    pub bytes_por_intervalo: u32,
}

/// Lo que mueve una transferencia.
#[derive(Clone, Copy, Debug)]
pub enum Datos<'a> {
    Nada,
    /// Hacia el aparato. El anfitrión los copia antes de volver.
    Salen(&'a [u8]),
    /// Hacia el equipo: hasta tantos bytes, que vuelven en `Terminada::datos`.
    Entran(usize),
    /// Memoria fijada con `AnfitrionUsb::dma`, que el controlador lee o escribe
    /// ahí mismo. Cada tramo empieza en una página y todos menos el último miden
    /// páginas enteras. `Terminada::datos` vuelve vacío. Quien encola la tiene
    /// fijada hasta que termina o se cancela.
    Fijados { tramos: &'a [Tramo], largo: usize, entran: bool },
}

impl Datos<'_> {
    pub fn largo(&self) -> usize {
        match self {
            Datos::Nada => 0,
            Datos::Salen(b) => b.len(),
            Datos::Entran(n) => *n,
            Datos::Fijados { largo, .. } => *largo,
        }
    }

    pub fn entran(&self) -> bool {
        matches!(self, Datos::Entran(_) | Datos::Fijados { entran: true, .. })
    }
}

/// Qué clase de transferencia es.
#[derive(Clone, Copy, Debug)]
pub enum Modo<'a> {
    /// En el punto 0, con los 8 bytes de `SETUP` (su `wLength` es el largo de los
    /// datos y su bit 7 el sentido).
    Control([u8; 8]),
    /// Bulk o interrupción. Con `vacio` y un largo múltiplo del paquete, termina
    /// con un paquete vacío. `corriente` 0 si el punto no las tiene.
    Normal { vacio: bool, corriente: u16 },
    /// Isócrona: el largo de cada paquete, uno por intervalo; los datos van
    /// seguidos. Empieza en la microtrama `trama` o, sin ella, detrás de lo que
    /// ya haya en el punto o lo antes posible.
    Isocrona { paquetes: &'a [u32], trama: Option<u32> },
}

/// Una transferencia que se encola.
#[derive(Clone, Copy, Debug)]
pub struct Pedido<'a> {
    /// La pone el servicio; no se repite.
    pub id: u64,
    /// `bEndpointAddress`; 0 para el de control.
    pub punto: u8,
    pub modo: Modo<'a>,
    pub datos: Datos<'a>,
}

/// Cómo terminó una transferencia.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fin {
    Bien,
    /// Bien, con menos bytes de los pedidos.
    Corta,
    /// `STALL`: el aparato la rechazó.
    Rechazo,
    /// El aparato no contestó o contestó mal tres veces (CRC, plazo, bits).
    Transaccion,
    /// Mandó más de lo que cabía (*babble*).
    Desborde,
    /// Falló la transacción partida en el concentrador.
    Partida,
    /// El controlador no llegó a tiempo a la memoria.
    Bufer,
    /// Isócrona que no se pudo mandar a su hora.
    Perdida,
    /// Otro error del controlador: `Terminada::codigo` lo dice.
    Otro,
}

impl Fin {
    pub fn bien(self) -> bool {
        matches!(self, Fin::Bien | Fin::Corta)
    }

    /// `true` si un punto que no es isócrono queda detenido.
    pub fn detiene(self) -> bool {
        !self.bien()
    }

    pub fn texto(self) -> &'static str {
        match self {
            Fin::Bien => "éxito",
            Fin::Corta => "paquete corto",
            Fin::Rechazo => "el aparato la rechazó (STALL)",
            Fin::Transaccion => "error de transacción: el aparato no contestó o contestó mal",
            Fin::Desborde => "el aparato mandó más de lo que cabía (babble)",
            Fin::Partida => "falló la transacción partida en el concentrador",
            Fin::Bufer => "el controlador no llegó a tiempo a la memoria",
            Fin::Perdida => "el paquete isócrono perdió su turno",
            Fin::Otro => "error del controlador",
        }
    }
}

/// Una transferencia terminada.
#[derive(Debug)]
pub struct Terminada {
    pub ranura: u8,
    pub punto: u8,
    pub id: u64,
    pub fin: Fin,
    /// El código del controlador, para los mensajes.
    pub codigo: u32,
    /// Bytes que se movieron.
    pub largo: usize,
    /// Lo leído con `Datos::Entran`; en una isócrona, con los huecos de los
    /// paquetes cortos (`paquetes` dice dónde está cada uno).
    pub datos: Vec<u8>,
    pub paquetes: Vec<PaqueteIsocrono>,
    /// La microtrama en que empezó una isócrona.
    pub trama: u32,
}

/// Algo que pasó.
#[derive(Debug)]
pub enum Suceso {
    Terminada(Terminada),
    /// Algo cambió en un puerto raíz: el servicio mira su estado.
    Puerto(u8),
    /// Un aparato de USB 3 pidió despertar una de sus funciones.
    Despertar { ranura: u8, interfaz: u8 },
    /// El controlador dejó de servir; con qué. Nada de lo encolado va a
    /// terminar. El servicio puede llamar a `recuperar`.
    Muerto(String),
}

/// Cuándo pasa el enlace de un puerto a un estado de bajo consumo por sí solo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lpm {
    /// Microsegundos sin tráfico hasta U1 (1..=127); 0 = nunca.
    pub u1_us: u8,
    /// Hasta U2, en unidades de 256 µs (1..=254); 0 = nunca.
    pub u2_256us: u8,
    /// L1 en USB 2, con el `BESL` (0..=15) que declara el aparato.
    pub l1: Option<u8>,
    /// El aparato puede despertar desde L1.
    pub despertar: bool,
}

/// Los modos de prueba eléctrica de un puerto (USB 2.0, 7.1.20).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prueba {
    J,
    K,
    Se0Nak,
    Paquete,
    ForzarHabilitado,
}

pub trait AnfitrionUsb: Comun {
    fn capacidades(&self) -> Capacidades;
    fn puertos(&self) -> Vec<PuertoRaiz>;
    /// Con qué dominio se fija la memoria de `Datos::Fijados`.
    fn dma(&self) -> &Dma;

    // --- Sucesos ---

    /// Llegó el aviso `numero` de los suyos: apaga la causa en el chip, vuelve a
    /// habilitar la interrupción y junta lo que haya, que sale por `tomar`.
    fn atender(&mut self, numero: u32, paquete: &Paquete);
    /// Junta lo que haya sin que haya llegado un aviso. Se llama muy seguido
    /// mientras se espera algo: lo normal es mirar solo memoria, y los registros
    /// de vez en cuando (así se nota uno que dejó de responder).
    fn revisar(&mut self);
    /// El siguiente suceso, en el orden en que pasaron.
    fn tomar(&mut self) -> Option<Suceso>;
    /// No tiene interrupciones: hay que llamar a `revisar` cada pocos ms.
    fn sin_interrupciones(&self) -> bool;

    // --- Puertos raíz ---

    fn estado_puerto(&mut self, puerto: u8) -> Result<EstadoPuerto, Fallo>;
    /// Borra esos bits de `cambio`.
    fn borrar_cambios(&mut self, puerto: u8, cambios: u32) -> Result<(), Fallo>;
    /// Reinicia un puerto con algo conectado y lo deja habilitado, con lo que
    /// pida su bus (reinicio en caliente, recuperación, ceder al compañero). Con
    /// `asentar` espera antes a que la conexión deje de rebotar (100 ms).
    /// Espera hasta unos 3 s.
    fn conectar_puerto(&mut self, puerto: u8, asentar: bool) -> Result<Conexion, Fallo>;
    /// Da o corta la corriente (`con_energia`).
    fn energia_puerto(&mut self, _puerto: u8, _encender: bool) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("cortar la corriente de un puerto"))
    }
    /// Lo deshabilita: su aparato deja de ver el bus.
    fn deshabilitar_puerto(&mut self, _puerto: u8) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("deshabilitar un puerto"))
    }
    /// Lo suspende (USB 2) o lo pasa a U3. Con `despertar`, lo que cuelga puede
    /// pedir que lo reanuden, y llega un `Suceso::Puerto`. Los puntos de sus
    /// aparatos ya están detenidos (`detener`). Espera unos ms.
    fn suspender_puerto(&mut self, _puerto: u8, _despertar: bool) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("suspender un puerto"))
    }
    /// Lo devuelve a U0, o termina una reanudación que pidió el aparato. Espera
    /// unos 40 ms.
    fn reanudar_puerto(&mut self, _puerto: u8) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("reanudar un puerto"))
    }
    /// Cuándo ahorra energía el enlace (`l1`, `u1u2`). `ranura`: el aparato que
    /// cuelga directamente del puerto.
    fn ahorro_puerto(&mut self, _puerto: u8, _ranura: u8, _lpm: Lpm) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("el ahorro de energía del enlace"))
    }
    /// Deja el puerto en un modo de prueba. Solo se sale con `recuperar`.
    fn probar_puerto(&mut self, _puerto: u8, _prueba: Prueba) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("los modos de prueba de un puerto"))
    }

    // --- Aparatos ---

    /// Hace lugar para un aparato y abre su punto 0, con el paquete inicial de
    /// su velocidad (8, 64 o 512). `Causa::Lleno` si no caben más.
    fn agregar(&mut self, aparato: &NuevoAparato) -> Result<u8, Fallo>;
    /// Con `asigna_direccion`, hace que el chip le dé una dirección (`direccion`
    /// no se usa); con `solo_abrir`, deja el punto 0 hablando con la 0, para los
    /// aparatos que hay que mirar antes. Sin ella, anota la que el servicio ya le dio.
    fn direccionar(&mut self, ranura: u8, direccion: u8, solo_abrir: bool) -> Result<(), Fallo>;
    /// La dirección que tiene en el bus (0 si todavía ninguna).
    fn direccion(&self, ranura: u8) -> u8;
    /// Los bytes por paquete del punto 0, ya leídos del descriptor.
    fn fijar_paquete_cero(&mut self, ranura: u8, bytes: u16) -> Result<(), Fallo>;
    /// El aparato es un concentrador: a partir de aquí puede colgar algo de él.
    fn fijar_concentrador(&mut self, ranura: u8, datos: &DatosConcentrador) -> Result<(), Fallo>;
    /// Microsegundos que tarda el camino en salir de U1 o U2, para no programar
    /// nada periódico antes de tiempo.
    fn fijar_latencia(&mut self, _ranura: u8, _us: u16) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("la latencia de salida de U1 y U2"))
    }
    /// El puerto del aparato se reinició: vuelve a la dirección 0, con el punto 0
    /// abierto y los demás cerrados. Lo encolado se suelta sin ningún suceso.
    fn reiniciado(&mut self, ranura: u8) -> Result<(), Fallo>;
    /// Olvida el aparato. Con una ranura que no existe no hace nada.
    fn quitar(&mut self, ranura: u8);

    // --- Puntos ---

    /// Cierra unos puntos y abre otros, todo o nada: con un fallo quedan los que
    /// había. Uno que está en las dos listas se vuelve a abrir. Lo encolado en
    /// los que cierra tiene que estar cancelado. `Causa::Lleno` si el ancho de
    /// banda no alcanza.
    fn abrir(&mut self, ranura: u8, cerrar: &[u8], abrir: &[PuntoNuevo]) -> Result<(), Fallo>;
    /// `Causa::Lleno` si no caben más ahora; `Causa::Rechazado` si el punto está
    /// detenido por un error; `Causa::Ausente` si la ranura no existe.
    fn encolar(&mut self, ranura: u8, pedido: &Pedido<'_>) -> Result<(), Fallo>;
    /// Quita todo lo encolado en un punto y lo saca de la detención por error.
    /// Al volver, el controlador ya no toca su memoria. Devuelve los `id` que ya
    /// no van a terminar; lo que alcanzó a terminar sale por `tomar`. No toca la
    /// secuencia de paquetes. Espera unos ms.
    fn cancelar(&mut self, ranura: u8, punto: u8) -> Result<Vec<u64>, Fallo>;
    /// Vuelve a cero la secuencia de un punto vacío (DATA0). Va con el
    /// `CLEAR_FEATURE(ENDPOINT_HALT)` que hace lo mismo en el aparato.
    fn reiniciar_secuencia(&mut self, ranura: u8, punto: u8) -> Result<(), Fallo>;
    /// Detiene un punto sin quitarle lo encolado (antes de suspender el puerto).
    fn detener(&mut self, _ranura: u8, _punto: u8) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("detener un punto sin vaciarlo"))
    }
    /// Sigue con lo encolado en un punto que paró `detener`.
    fn continuar(&mut self, _ranura: u8, _punto: u8) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("continuar un punto detenido"))
    }
    /// Prepara hasta `cuantas` corrientes en puntos bulk vacíos de SuperSpeed;
    /// devuelve cuántas dio (se usan de la 1 a esa). Con 0 los devuelve a normales.
    fn abrir_corrientes(&mut self, _ranura: u8, _puntos: &[u8], _cuantas: u16) -> Result<u16, Fallo> {
        Err(Fallo::no_soportado("las corrientes de bulk"))
    }

    // --- El bus ---

    /// La microtrama de ahora; da la vuelta en `vuelta_trama`.
    fn trama(&self) -> Result<u32, Fallo>;
    /// Cuánto del tiempo periódico está tomado, en milésimas, en el puerto raíz.
    fn ocupacion(&mut self, _puerto: u8) -> Result<u32, Fallo> {
        Err(Fallo::no_soportado("medir el ancho de banda ocupado"))
    }
    /// Reinicia un controlador que avisó `Suceso::Muerto`, o que está en un modo
    /// de prueba. Como un `reanudar` con `retomado`: todas las ranuras se
    /// pierden y los puertos conectados vuelven a salir como `Suceso::Puerto`.
    fn recuperar(&mut self) -> Result<Reanudacion, Fallo>;
}

/// Cuánto ocupa una transacción en el bus (USB 2.0, 5.11.3), para los
/// anfitriones que reparten el tiempo ellos mismos (EHCI, OHCI y UHCI).
pub mod tiempo_bus {
    use super::Velocidad;

    /// Lo periódico, en ns, como mucho: 80 % de una microtrama de alta velocidad…
    pub const MAX_MICROTRAMA_NS: u32 = 100_000;
    /// …y 90 % de una trama de baja y plena.
    pub const MAX_TRAMA_NS: u32 = 900_000;
    /// Lo que tarda un concentrador en preparar un paquete de baja velocidad.
    const PREPARAR_BAJA_NS: u64 = 333;
    /// Lo que tarda el controlador entre dos transacciones.
    const ANFITRION_NS: u64 = 1000;
    const ANFITRION_ALTA_NS: u64 = 5;

    /// Tiempos de bit de `bytes` con el peor relleno (7/6), en milésimas, más los
    /// 3,167 de la fórmula.
    fn bits_milesimas(bytes: u32) -> u64 {
        (3167 + u64::from(bytes) * 8 * 7000 / 6) / 1000 * 1000
    }

    /// Nanosegundos de una transacción de `bytes`. SuperSpeed no se reparte así: 0.
    pub fn transaccion_ns(velocidad: Velocidad, entrada: bool, isocrona: bool, bytes: u32) -> u32 {
        let bits = bits_milesimas(bytes);
        // Los tiempos de bit van en picosegundos.
        let ns = match (velocidad, isocrona) {
            (Velocidad::Baja, _) if entrada => 64_060 + 2 * PREPARAR_BAJA_NS + bits * 676_670 / 1_000_000 + ANFITRION_NS,
            (Velocidad::Baja, _) => 64_107 + 2 * PREPARAR_BAJA_NS + bits * 667_000 / 1_000_000 + ANFITRION_NS,
            (Velocidad::Completa, false) => 9_107 + bits * 83_540 / 1_000_000 + ANFITRION_NS,
            (Velocidad::Completa, true) => (if entrada { 7_268 } else { 6_265 }) + bits * 83_540 / 1_000_000 + ANFITRION_NS,
            (Velocidad::Alta, false) => 55 * 8 * 2_083 / 1000 + bits * 2_083 / 1_000_000 + ANFITRION_ALTA_NS,
            (Velocidad::Alta, true) => 38 * 8 * 2_083 / 1000 + bits * 2_083 / 1_000_000 + ANFITRION_ALTA_NS,
            (Velocidad::Super | Velocidad::SuperPlus, _) => 0,
        };
        u32::try_from(ns).unwrap_or(u32::MAX)
    }
}

/// Los 8 bytes de `SETUP` de una transferencia de control.
pub fn armar_setup(tipo: u8, pedido: u8, valor: u16, indice: u16, largo: u16) -> [u8; 8] {
    let (v, i, l) = (valor.to_le_bytes(), indice.to_le_bytes(), largo.to_le_bytes());
    [tipo, pedido, v[0], v[1], i[0], i[1], l[0], l[1]]
}
