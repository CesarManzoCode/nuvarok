//! Controladores de sonido. Los usa el servicio `sonido`, que pone todo lo que
//! no depende del aparato: el protocolo de sus clientes, la mezcla, la
//! conversión de formatos, cuál es la salida predeterminada y los números que ve
//! un cliente.
//!
//! Un módulo de la familia es una de dos cosas (`Componente`):
//! - **Tarjeta** (`TarjetaSonido`): mueve el audio por DMA o por su bus. El
//!   controlador de HD Audio, un DSP (SOF, ACP), un aparato USB Audio, uno de
//!   Bluetooth, una tarjeta PCI con su conversor dentro. También los puertos MIDI.
//! - **Códec** (`CodecSonido`): pone los conectores y no mueve muestras. Un
//!   códec de HD Audio (`buses::hda::CodecHda`), uno en I²C o SPI con su enlace
//!   I²S a un DSP, uno SoundWire (`AparatoSoundWire`) y los amplificadores sueltos.
//!
//! # Cómo se unen
//! Solo el servicio llama a los dos: un módulo no llama a otro.
//! 1. Tras arrancar una tarjeta pide sus `hijos` (los códecs de su bus). A cada
//!    uno el catálogo le busca módulo por su `Identidad`; si no hay, o falla, se
//!    le pide a la tarjeta el que trae (`codec_incluido`).
//! 2. Un códec que no cuelga de la tarjeta (I²C, SPI) llega del administrador;
//!    la tarjeta dice en qué puerto está cableado (`puerto_para`).
//! 3. Unidos los de su bus (o empezados a cargar sus módulos), el servicio llama
//!    a `unidos`.
//! 4. Los códecs de su bus se sueltan **antes** que su tarjeta: lo que reciben
//!    para hablar con el aparato es código de ella.
//!
//! # Un flujo
//! `preparar` (la ruta del punto) → `abrir_flujo` (el anillo de la tarjeta, sin
//! arrancar) → `conectar` (el códec se engancha a ese flujo) → `escribir`,
//! `iniciar`, y `avanzar` cada pocos milisegundos → `cerrar_flujo` y
//! `desconectar`. Un punto propio de la tarjeta no tiene `conectar`.
//!
//! # Dormir y despertar
//! `suspender`: los códecs y después la tarjeta, que detiene sus flujos. Al
//! despertar, `reanudar` de la tarjeta; si dice `retomado`: `reanudar` de cada
//! códec, `reprogramar` de la tarjeta (sus flujos, sin arrancarlos) y
//! `conectar` otra vez cada flujo abierto. Al final, `continuar` de la tarjeta,
//! que arranca lo que corría.
//!
//! Un solo hilo llama a cada módulo. Lo que tarde se hace con avisos.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::any::Any;

use biblioteca::interfaz::Paquete;

use crate::avisos::Avisos;
use crate::fallo::Fallo;
use crate::familias::Comun;
pub use crate::familias::Reanudacion;
use crate::modulo::{AparatoModulo, Familia};
use crate::reglas::Identidad;

/// La familia, para `modulo!` y para el servicio.
pub struct Sonido;

impl Familia for Sonido {
    const NOMBRE: &'static str = "sonido";
    type Controlador = Componente;
}

/// Lo que devuelve el inicio de un módulo de sonido.
pub enum Componente {
    Tarjeta(Box<dyn TarjetaSonido>),
    Codec(Box<dyn CodecSonido>),
}

impl Componente {
    pub fn comun(&self) -> &dyn Comun {
        match self {
            Componente::Tarjeta(t) => &**t,
            Componente::Codec(c) => &**c,
        }
    }

    pub fn comun_mut(&mut self) -> &mut dyn Comun {
        match self {
            Componente::Tarjeta(t) => &mut **t,
            Componente::Codec(c) => &mut **c,
        }
    }
}

/// Lo que el gestor común hace con un controlador, sea cual sea de los dos.
impl Comun for Componente {
    fn describir(&self) -> String {
        self.comun().describir()
    }

    fn diario(&self) -> Vec<String> {
        self.comun().diario()
    }

    fn ausente(&self) -> bool {
        self.comun().ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        self.comun_mut().suspender()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.comun_mut().reanudar()
    }
}

// --- Formatos -------------------------------------------------------------------------------

/// Las frecuencias que se anuncian: el bit `n` de una máscara es la `n`.
pub const FRECUENCIAS: [u32; 12] = [8000, 11025, 16000, 22050, 32000, 44100, 48000, 88200, 96000, 176400, 192000, 384000];
/// Las profundidades que se anuncian, igual.
pub const PROFUNDIDADES: [u32; 5] = [8, 16, 20, 24, 32];
/// Volumen (0..=100) con el que arranca una salida.
pub const VOLUMEN_INICIAL: u32 = 50;

/// El formato de las muestras en memoria: PCM intercalado, el byte bajo primero.
/// 8 bits sin signo en 1 byte; 16 en 2; 20, 24 y 32 en 4, justificados a la
/// izquierda. El aparato que las quiera de otra forma las arregla él.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Formato {
    pub frecuencia: u32,
    pub bits: u32,
    pub canales: u32,
}

impl Formato {
    pub const fn bytes_muestra(&self) -> usize {
        match self.bits {
            8 => 1,
            16 => 2,
            _ => 4,
        }
    }

    /// Bytes de un cuadro (una muestra por canal).
    pub const fn bytes_cuadro(&self) -> usize {
        self.bytes_muestra() * self.canales as usize
    }
}

/// Una combinación que se acepta: con `canales` canales, cualquiera de las
/// frecuencias con cualquiera de las profundidades.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modo {
    pub canales: u32,
    /// Bits de `FRECUENCIAS`.
    pub frecuencias: u32,
    /// Bits de `PROFUNDIDADES`.
    pub profundidades: u32,
}

/// En qué orden van los canales cuando hay más de dos.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OrdenCanales {
    /// FL FR FC LFE BL BR SL SR (`WAVEFORMATEXTENSIBLE`).
    #[default]
    Wave,
    /// El de las ranuras de HDMI y DisplayPort (CEA-861): FL FR LFE FC RL RR …
    Hdmi,
}

// --- Puntos ---------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sentido {
    #[default]
    Salida,
    Entrada,
}

/// Qué es un punto: para el nombre, el orden de preferencia y el cliente.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TipoPunto {
    Linea,
    Altavoz,
    Auriculares,
    Spdif,
    Hdmi,
    DisplayPort,
    Microfono,
    EntradaLinea,
    /// Entrada digital (S/PDIF u otra).
    Digital,
    Bluetooth,
    #[default]
    Otro,
}

/// Lo que se sabe de la clavija o del aparato de un punto.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Presencia {
    #[default]
    Desconectado,
    Conectado,
    /// Va dentro del equipo.
    Fijo,
    /// El conector no lo dice.
    NoDetectable,
}

/// Una salida o una entrada: un conector, un altavoz, un micrófono.
#[derive(Clone, Debug, Default)]
pub struct Punto {
    /// Propio del componente y estable mientras viva; los que se van no se
    /// reutilizan.
    pub id: u32,
    pub sentido: Sentido,
    pub tipo: TipoPunto,
    /// Sin el nombre de la tarjeta, que lo antepone el servicio.
    pub nombre: String,
    pub presencia: Presencia,
    /// Si se puede abrir ahora; si no, `aviso` dice por qué.
    pub utilizable: bool,
    pub aviso: String,
    /// Más líneas para el informe (ruta, ELD…).
    pub detalle: String,
    pub modos: Vec<Modo>,
    pub orden: OrdenCanales,
    /// Las frecuencias hasta esta se piden tal cual; a las mayores se les
    /// prefiere esta. 0: sin tope.
    pub tope_directo: u32,
    /// Dos puntos del mismo componente con el mismo recurso (un conversor
    /// compartido) no suenan a la vez.
    pub recurso: Option<u32>,
    /// De que una muestra sale del búfer a que llega al conector, en µs.
    pub latencia_us: u32,
    /// Con qué volumen (0..=100) arranca; `None`: `VOLUMEN_INICIAL` en una
    /// salida y 100 en una entrada.
    pub volumen_inicial: Option<u32>,
    /// Volumen efectivo por hardware en décimas de decibelio, si ya se fijó.
    pub decimas_db: Option<i32>,
    /// El aparato no tiene volumen propio: el servicio lo aplica al mezclar.
    pub volumen_software: bool,
    /// Dónde está dentro del aparato, para mostrar: códec y nodo.
    pub codec: u8,
    pub nodo: u16,
}

// --- Enlaces y flujos -----------------------------------------------------------------------

/// Con qué enlace digital se une un códec a una tarjeta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoEnlace {
    Hda,
    I2s,
    SoundWire,
}

/// La forma de las muestras en un enlace I²S o TDM.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FormatoI2s {
    #[default]
    I2s,
    JustificadoIzquierda,
    /// PCM/TDM con el primer bit un reloj después del pulso de trama (DSP A).
    DspA,
    /// PCM/TDM con el primer bit en el pulso de trama (DSP B).
    DspB,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EnlaceI2s {
    pub formato: FormatoI2s,
    pub bits_ranura: u8,
    pub ranuras: u8,
    /// Las ranuras que lleva este flujo.
    pub mascara: u32,
    pub reloj_bit_hz: u32,
    /// Reloj maestro que la tarjeta da al códec; 0 si no lo da.
    pub reloj_maestro_hz: u32,
    /// Los relojes de bit y de trama los pone el códec.
    pub codec_amo: bool,
}

/// Cómo debe programar su puerto de datos un aparato SoundWire: los parámetros
/// de puerto y de transporte que calculó el maestro del bus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PuertoSoundWire {
    pub puerto: u8,
    /// Los canales del puerto que lleva este flujo.
    pub canales: u8,
    pub bits: u8,
    pub intervalo_muestra: u16,
    pub desplazamiento1: u8,
    pub desplazamiento2: u8,
    pub hinicio: u8,
    pub hfin: u8,
    /// 0: un bloque por puerto; 1: un bloque por canal.
    pub modo_bloque: u8,
    pub grupo_bloque: u8,
}

/// Cómo entrega la tarjeta un flujo al códec.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EnlaceDigital {
    /// Punto propio de la tarjeta.
    #[default]
    Interno,
    /// La etiqueta de flujo de HD Audio (1..=15) que se pone en el conversor.
    Hda { etiqueta: u8 },
    I2s(EnlaceI2s),
    SoundWire(PuertoSoundWire),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Enlace {
    /// El de las muestras en el enlace.
    pub formato: Formato,
    pub digital: EnlaceDigital,
}

/// Hacia dónde va un flujo que se abre.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destino {
    /// Un punto propio de la tarjeta.
    Punto(u32),
    /// El códec de ese puerto (`Hijo::puerto` o `puerto_para`).
    Codec(u32),
}

#[derive(Clone, Copy, Debug)]
pub struct PedidoFlujo {
    pub sentido: Sentido,
    /// Uno de los modos del punto y de `modos_enlace`.
    pub formato: Formato,
    pub destino: Destino,
}

/// Un flujo armado y detenido.
#[derive(Clone, Copy, Debug, Default)]
pub struct FlujoAbierto {
    /// Con qué lo nombra la tarjeta.
    pub flujo: u32,
    pub enlace: Enlace,
    /// Cuánto conviene que la mezcla vaya por delante; 0: lo que decida el
    /// servicio.
    pub adelanto_us: u32,
    /// Latencia que agrega este camino a la del punto.
    pub latencia_us: u32,
}

/// Cómo va un flujo. Los contadores son bytes desde que se abrió y no vuelven
/// atrás, aunque se vuelva a programar tras dormir.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Posicion {
    /// Los que ya pasaron por el aparato (en captura, los que trajo).
    pub reproducidos: u64,
    /// En salida, hasta dónde se escribió (con el silencio que se haya puesto).
    pub escritos: u64,
    /// Los que caben ahora en el anillo, en cuadros enteros.
    pub libres: usize,
    pub corriendo: bool,
    /// Detenido por dormir o por un reinicio: no escribir ni darlo por parado.
    pub en_espera: bool,
    /// Veces que el aparato alcanzó a la escritura.
    pub vacios: u64,
}

// --- Novedades ------------------------------------------------------------------------------

/// Lo que un componente cuenta al atender un aviso.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Novedad {
    /// Cambió algún punto (presencia, utilidad, modos, puntos nuevos o idos):
    /// el servicio vuelve a leer `puntos`.
    Puntos,
    /// Cambiaron los `hijos`.
    Hijos,
    /// Algo pasó en ese flujo: conviene avanzarlo ya.
    Flujo(u32),
    /// Llegó algo a ese puerto MIDI.
    Midi(u32),
    /// Algo que mostrar.
    Fallo(String),
}

/// Un códec que cuelga del bus de la tarjeta.
pub struct Hijo {
    /// Con qué lo conoce la tarjeta (en HD Audio, la dirección en el enlace).
    pub puerto: u32,
    /// Con qué lo elige el catálogo.
    pub identidad: Identidad,
    /// Lo que se le da a su módulo.
    pub aparato: AparatoModulo,
}

// --- MIDI -----------------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct PuertoMidi {
    pub id: u32,
    pub nombre: String,
    pub entrada: bool,
    pub salida: bool,
    /// Por él no pasan bytes MIDI 1.0 sino paquetes UMP (MIDI 2.0): palabras de
    /// 32 bits, el byte bajo primero.
    pub ump: bool,
}

// --- SoundWire ------------------------------------------------------------------------------

/// Un periférico de un bus SoundWire, como lo ve su controlador. Su identidad es
/// `Identidad::otro("soundwire", ["FFFF:PPPP"])`, con el fabricante MIPI y la
/// pieza en hexadecimal: `Regla::otro("soundwire", "025d:0711")`.
pub trait AparatoSoundWire: Send {
    fn fabricante(&self) -> u16;
    fn pieza(&self) -> u16;
    fn clase(&self) -> u8;
    /// Distingue a dos iguales del mismo bus.
    fn unico(&self) -> u8;
    /// Lee un registro (dirección de 32 bits, paginada por el maestro).
    fn leer(&self, registro: u32) -> Result<u8, Fallo>;
    fn escribir(&self, registro: u32, valor: u8) -> Result<(), Fallo>;
    /// Sus alertas llegan como el aviso `aviso`.
    fn avisar_alertas(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo>;
}

/// El nombre de bus con el que se entrega un periférico SoundWire.
pub const BUS_SOUNDWIRE: &str = "soundwire";

/// Lo que una tarjeta pone en el `Hijo` de un periférico SoundWire.
pub fn hijo_soundwire(aparato: Box<dyn AparatoSoundWire>) -> AparatoModulo {
    let conexion: Box<dyn Any + Send> = Box::new(aparato);
    AparatoModulo::Otro { bus: String::from(BUS_SOUNDWIRE), conexion }
}

/// El periférico que recibió un módulo de códec SoundWire.
pub fn soundwire(aparato: AparatoModulo) -> Result<Box<dyn AparatoSoundWire>, Fallo> {
    match aparato {
        AparatoModulo::Otro { bus, conexion } if bus == BUS_SOUNDWIRE => conexion
            .downcast::<Box<dyn AparatoSoundWire>>()
            .map(|c| *c)
            .map_err(|_| Fallo::protocolo("lo entregado en el bus soundwire no es un periférico SoundWire")),
        otro => Err(Fallo::protocolo(alloc::format!("se esperaba un periférico SoundWire y llegó uno de {}", otro.bus()))),
    }
}

// --- Los traits -----------------------------------------------------------------------------

/// Una tarjeta de sonido.
///
/// **Lo mínimo**: `abrir_flujo`, `avanzar`, `cerrar_flujo`, `atender`,
/// `continuar` y, según lo que tenga, `escribir`/`iniciar`/`detener`, `leer`,
/// sus `puntos` o sus `hijos`, o sus puertos MIDI. Lo demás tiene cuerpo por
/// omisión.
pub trait TarjetaSonido: Comun {
    /// Los códecs de su bus. Se puede llamar otra vez: entrega conexiones nuevas.
    fn hijos(&mut self) -> Vec<Hijo> {
        Vec::new()
    }

    /// El códec que la tarjeta trae para un hijo sin módulo propio.
    fn codec_incluido(&mut self, hijo: Hijo, avisos: Avisos) -> Result<Box<dyn CodecSonido>, Fallo> {
        let _ = (hijo, avisos);
        Err(Fallo::no_soportado("esta tarjeta no trae un códec para lo que cuelga de su bus"))
    }

    /// El servicio ya tiene los códecs de su bus (o carga sus módulos): puede
    /// dejar entrar sus interrupciones.
    fn unidos(&mut self) {}

    /// En qué puerto está cableado un códec que no cuelga de su bus (I²C, SPI).
    fn puerto_para(&self, identidad: &Identidad) -> Option<u32> {
        let _ = identidad;
        None
    }

    /// Lo que admite el enlace de ese puerto, si limita lo que dice el códec.
    fn modos_enlace(&self, puerto: u32, sentido: Sentido) -> Vec<Modo> {
        let _ = (puerto, sentido);
        Vec::new()
    }

    /// Sus puntos propios.
    fn puntos(&self) -> Vec<Punto> {
        Vec::new()
    }

    /// Vuelve a preguntar qué hay conectado y qué apareció.
    fn revisar(&mut self) -> Result<Vec<Novedad>, Fallo> {
        Ok(Vec::new())
    }

    /// Lo que no salió bien desde la última vez que se preguntó, para
    /// mostrarlo como fallo.
    fn tomar_fallos(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// Si no ve el códec de sonido de una gráfica que debería tener: con ella
    /// ya alimentándolo, `enumerar_de_nuevo` puede encontrarlo.
    fn falta_codec_grafica(&self) -> bool {
        false
    }

    /// Reinicia su enlace y vuelve a ver qué códecs hay; solo sin flujos
    /// abiertos. Después el servicio repone los códecs que ya tenía, como al
    /// despertar (`reprogramar` y `continuar`).
    fn enumerar_de_nuevo(&mut self) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("volver a enumerar los códecs sin reiniciar la tarjeta"))
    }

    /// El reloj de la gráfica en kHz, de la que sale el reloj del enlace en
    /// algunos controladores.
    fn fijar_reloj_grafica(&mut self, _khz: u32) {}

    /// Enciende la ruta de un punto propio con ese volumen. Devuelve las décimas
    /// de decibelio que quedaron, si tiene volumen por hardware.
    fn preparar(&mut self, punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        self.fijar_volumen(punto, volumen, silencio)
    }

    /// Volumen (0..=100) y silencio de un punto propio. Nunca pasa de 0 dB en
    /// una salida.
    fn fijar_volumen(&mut self, punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        let _ = (punto, volumen, silencio);
        Ok(None)
    }

    /// El servicio dice si recibe `SUSPENDIENDO` y `REANUDADO`: quien pueda
    /// notar que perdió su configuración sabe así si lo van a despertar o si
    /// tiene que darlo por avería.
    fn oir_energia(&mut self, oye: bool) {
        let _ = oye;
    }

    /// Arma un flujo detenido: su anillo, su formato y su enlace.
    fn abrir_flujo(&mut self, pedido: &PedidoFlujo) -> Result<FlujoAbierto, Fallo>;

    /// Copia al anillo cuadros enteros; devuelve los bytes copiados.
    fn escribir(&mut self, flujo: u32, datos: &[u8]) -> usize {
        let _ = (flujo, datos);
        0
    }

    /// En captura, agrega a `destino` lo que llegó desde la última vez, en
    /// cuadros enteros. Devuelve los bytes que ya se habían pisado.
    fn leer(&mut self, flujo: u32, destino: &mut Vec<u8>) -> u64 {
        let _ = (flujo, destino);
        0
    }

    /// Echa a andar un flujo; si ya corre, nada.
    fn iniciar(&mut self, flujo: u32) -> Result<(), Fallo>;

    /// Lo para sin cerrarlo.
    fn detener(&mut self, flujo: u32);

    /// Lee la posición y hace lo de cada vuelta (contar vacíos, limpiar lo
    /// sonado). Un `Err` es una avería: el flujo quedó parado y no sirve más.
    fn avanzar(&mut self, flujo: u32) -> Result<Posicion, Fallo>;

    /// Lo para y suelta su memoria y lo que ocupaba del aparato.
    fn cerrar_flujo(&mut self, flujo: u32);

    /// Una línea para el informe.
    fn describir_flujo(&self, flujo: u32) -> String {
        let _ = flujo;
        String::new()
    }

    /// Un aviso suyo (`Avisos`): una interrupción, una transferencia, un temporizador.
    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<Novedad>;

    /// `true` si no tiene interrupción y hay que llamar a `sondear` a menudo.
    fn necesita_sondeo(&self) -> bool {
        false
    }

    fn sondear(&mut self) -> Vec<Novedad> {
        Vec::new()
    }

    /// Solo si `reanudar` dijo `retomado`, después de sus códecs y antes de
    /// conectarlos: vuelve a programar sus flujos, sin arrancarlos, y deja
    /// entrar sus interrupciones. Devuelve lo que no se pudo; el flujo que
    /// falla queda averiado.
    fn reprogramar(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// Al final del despertar: arranca lo que corría al dormir. Devuelve lo que
    /// hizo.
    fn continuar(&mut self) -> Vec<String>;

    /// Ahorrar energía mientras no hay flujos, o dejar de hacerlo antes de
    /// abrir uno. Que no sepa hacerlo no es un fallo para el servicio.
    fn fijar_ahorro(&mut self, activo: bool) -> Result<(), Fallo> {
        let _ = activo;
        Err(Fallo::no_soportado("ahorro de energía"))
    }

    /// Sus puertos MIDI. Por ellos pasan los bytes del protocolo MIDI tal cual
    /// (o UMP, si el puerto lo dice).
    fn puertos_midi(&self) -> Vec<PuertoMidi> {
        Vec::new()
    }

    fn abrir_midi(&mut self, puerto: u32) -> Result<(), Fallo> {
        let _ = puerto;
        Err(Fallo::no_soportado("MIDI"))
    }

    /// Encola bytes hacia el aparato; devuelve cuántos aceptó.
    fn enviar_midi(&mut self, puerto: u32, datos: &[u8]) -> Result<usize, Fallo> {
        let _ = (puerto, datos);
        Err(Fallo::no_soportado("MIDI"))
    }

    /// Agrega a `destino` lo que haya llegado.
    fn recibir_midi(&mut self, puerto: u32, destino: &mut Vec<u8>) -> Result<(), Fallo> {
        let _ = (puerto, destino);
        Err(Fallo::no_soportado("MIDI"))
    }

    fn cerrar_midi(&mut self, puerto: u32) {
        let _ = puerto;
    }
}

/// Un códec: los conectores de una tarjeta.
///
/// Al armarse ya sabe qué puntos tiene y qué hay conectado. Recuerda lo que se
/// le pidió (rutas, volúmenes) para reponerlo en `reanudar`; los flujos
/// abiertos los vuelve a conectar el servicio con `conectar`.
///
/// **Lo mínimo**: `enlace`, `puntos`, `preparar`, `conectar`, `desconectar`,
/// `fijar_volumen` y `atender`.
pub trait CodecSonido: Comun {
    fn enlace(&self) -> TipoEnlace;

    /// `true` si es un amplificador suelto: no tiene puntos propios y sigue a los
    /// altavoces de la tarjeta a la que está cableado.
    fn es_amplificador(&self) -> bool {
        false
    }

    fn puntos(&self) -> Vec<Punto>;

    /// Vuelve a preguntar qué hay conectado y qué apareció.
    fn revisar(&mut self) -> Result<Vec<Novedad>, Fallo> {
        Ok(Vec::new())
    }

    /// Lo que no salió bien desde la última vez que se preguntó.
    fn tomar_fallos(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// Enciende la ruta analógica de un punto, antes de abrir su flujo. Devuelve
    /// las décimas de decibelio que quedaron, si las hay.
    fn preparar(&mut self, punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo>;

    /// El flujo ya está armado en la tarjeta: engancha el punto a él.
    fn conectar(&mut self, punto: u32, enlace: &Enlace) -> Result<(), Fallo>;

    /// Suelta el enlace del punto.
    fn desconectar(&mut self, punto: u32) -> Result<(), Fallo>;

    /// Volumen (0..=100) y silencio. Nunca pasa de 0 dB en una salida. En una
    /// entrada, el recorrido entero de su amplificador.
    fn fijar_volumen(&mut self, punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo>;

    /// Una avería de un flujo de este punto, completada con lo que el códec
    /// sabe (estado del conversor, del conector, de qué depende).
    fn explicar_averia(&mut self, punto: u32, averia: Fallo) -> Fallo {
        let _ = punto;
        averia
    }

    /// Un aviso suyo (`Avisos`).
    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<Novedad>;

    /// Ahorrar energía en lo que no está conectado a ningún flujo, o dejar de
    /// hacerlo antes de usarlo. Solo si el aparato declara que puede; que no
    /// sepa o no pueda (`no_soportado`) no es un fallo para el servicio.
    fn fijar_ahorro(&mut self, activo: bool) -> Result<(), Fallo> {
        let _ = activo;
        Err(Fallo::no_soportado("ahorro de energía"))
    }
}
