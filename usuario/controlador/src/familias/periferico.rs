//! Controladores de periféricos sueltos: puertos serie y paralelo, lectores de
//! tarjetas inteligentes y de NFC, llaves FIDO y aparatos sueltos (luces,
//! ventiladores, medidores). Los aloja el servicio `buses`, que da cada función
//! a un programa a la vez por un canal (`buses::periferico`).
//!
//! # Cómo se usa
//! Un controlador ofrece una o varias `Funcion` (`funciones`): un FT4232H son
//! cuatro puertos serie; un ACR122, un lector NFC. Cada función es un objeto
//! que se comparte (`Arc`) y cuyos métodos toman `&self`: los llama el hilo del
//! cliente que la tiene abierta, que puede esperar lo que diga el plazo sin
//! detener a los demás. El módulo se encarga de su propio cerrojo.
//!
//! El controlador mismo (`ControladorPeriferico`) solo lo llama el hilo de la
//! familia: recibe sus avisos (`atender`), sus plazos (`vencer`) y duerme y
//! despierta. Lo que una función espera y llega por un aviso del controlador, el
//! módulo lo pasa de `atender` a la función (cola y señal propias).
//!
//! Soltar el controlador deja quieto al aparato; las funciones que queden en
//! manos de un cliente contestan `Causa::Ausente` desde entonces.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;

use crate::avisos::Avisos;
use crate::fallo::Fallo;
use crate::familias::Comun;
use crate::modulo::Familia;

/// La familia, para `modulo!`.
pub struct Periferico;

impl Familia for Periferico {
    const NOMBRE: &'static str = "periferico";
    type Controlador = Box<dyn ControladorPeriferico>;
}

/// Una función que un controlador ofrece, según su clase.
#[derive(Clone)]
pub enum Funcion {
    Serie(Arc<dyn PuertoSerial>),
    Paralelo(Arc<dyn PuertoParalelo>),
    Tarjetas(Arc<dyn LectorTarjetas>),
    Nfc(Arc<dyn LectorNfc>),
    Fido(Arc<dyn LlaveFido>),
    Otro(Arc<dyn Suelto>),
}

/// La clase de una función, sin el objeto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    Serie,
    Paralelo,
    Tarjetas,
    Nfc,
    Fido,
    Otro,
}

impl Clase {
    pub const TODAS: [Clase; 6] = [Clase::Serie, Clase::Paralelo, Clase::Tarjetas, Clase::Nfc, Clase::Fido, Clase::Otro];

    pub fn nombre(self) -> &'static str {
        match self {
            Clase::Serie => "serie",
            Clase::Paralelo => "paralelo",
            Clase::Tarjetas => "tarjetas",
            Clase::Nfc => "nfc",
            Clase::Fido => "fido",
            Clase::Otro => "otro",
        }
    }

    pub fn de_nombre(n: &str) -> Option<Clase> {
        Clase::TODAS.into_iter().find(|c| c.nombre() == n)
    }
}

impl Funcion {
    pub fn clase(&self) -> Clase {
        match self {
            Funcion::Serie(_) => Clase::Serie,
            Funcion::Paralelo(_) => Clase::Paralelo,
            Funcion::Tarjetas(_) => Clase::Tarjetas,
            Funcion::Nfc(_) => Clase::Nfc,
            Funcion::Fido(_) => Clase::Fido,
            Funcion::Otro(_) => Clase::Otro,
        }
    }
}

/// Una función que apareció o se fue de un controlador ya en marcha.
pub enum CambioPeriferico {
    /// `lugar` es único y estable dentro del controlador (`"0"`, `"B"`).
    Nuevo { lugar: String, que: Funcion },
    Retirado { lugar: String },
}

pub trait ControladorPeriferico: Comun {
    /// Lo que ofrece al arrancar, con su lugar. Se pide una sola vez.
    fn funciones(&mut self) -> Vec<(String, Funcion)>;
    /// Llegó el aviso `numero` de este controlador.
    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<CambioPeriferico> {
        Vec::new()
    }
    /// Cuándo hay que llamar a `vencer` (monotónico, ns).
    fn proximo_plazo(&self) -> i64 {
        i64::MAX
    }
    fn vencer(&mut self) -> Vec<CambioPeriferico> {
        Vec::new()
    }
}

// --- Puerto serie ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Paridad {
    #[default]
    Ninguna,
    Impar,
    Par,
    /// El bit de paridad siempre en 1.
    Marca,
    /// El bit de paridad siempre en 0.
    Espacio,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Paradas {
    #[default]
    Una,
    UnaYMedia,
    Dos,
}

/// Quién frena al que manda.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Flujo {
    #[default]
    Ninguno,
    RtsCts,
    DtrDsr,
    /// Con los caracteres XON (0x11) y XOFF (0x13).
    XonXoff,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModoSerial {
    pub baudios: u32,
    /// 5 a 8.
    pub bits: u8,
    pub paridad: Paridad,
    pub paradas: Paradas,
    pub flujo: Flujo,
}

impl Default for ModoSerial {
    /// 9600 8N1 sin control de flujo.
    fn default() -> ModoSerial {
        ModoSerial { baudios: 9600, bits: 8, paridad: Paridad::Ninguna, paradas: Paradas::Una, flujo: Flujo::Ninguno }
    }
}

/// Las líneas de control que entran.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineasSerie {
    pub cts: bool,
    pub dsr: bool,
    pub ri: bool,
    pub cd: bool,
}

/// Errores de recepción desde que se abrió el puerto.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ErroresSerie {
    pub trama: u64,
    pub paridad: u64,
    /// Bytes que se perdieron por no leerlos a tiempo (del chip o del búfer).
    pub desborde: u64,
    /// Cortes (*break*) recibidos.
    pub cortes: u64,
}

/// El modo de un bus RS-485 de dos hilos.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rs485 {
    /// RTS (o la línea de dirección) en alto mientras se manda.
    pub rts_al_enviar: bool,
    /// Se oye lo que uno mismo manda.
    pub recibir_al_enviar: bool,
    pub antes_ms: u16,
    pub despues_ms: u16,
}

/// Los modos en que los pines dejan de ser un puerto serie (FTDI, AN232B-01 y
/// AN_108). Con `Serie` vuelven a serlo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModoBits {
    #[default]
    Serie,
    /// *Bit-bang* asíncrono.
    Bits,
    /// *Bit-bang* síncrono.
    BitsSincrono,
    /// El motor MPSSE (JTAG, SPI, I²C): las órdenes van como datos.
    Mpsse,
    Mcu,
    Opto,
    /// *Bit-bang* de los pines CBUS.
    Cbus,
    /// FIFO síncrona 245.
    Fifo,
}

/// Lo que es un puerto y lo que sabe hacer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InfoSerie {
    /// Chip y versión (`FT232H`, `16950 rev 3`).
    pub chip: String,
    pub baudios_minimos: u32,
    pub baudios_maximos: u32,
    pub rs485: bool,
    pub modos_bits: bool,
    pub eeprom: bool,
    /// Cuántos pines de propósito general además de los del puerto.
    pub pines: u8,
}

pub trait PuertoSerial: Send + Sync {
    /// Un programa lo tomó: se enciende, se le pone su modo y se levantan DTR y
    /// RTS. Lo llama el servicio.
    fn abrir(&self) -> Result<(), Fallo>;
    /// Lo soltó: se bajan DTR y RTS y se deja de recibir.
    fn cerrar(&self);
    fn info(&self) -> InfoSerie;
    fn modo(&self) -> ModoSerial;
    /// Cambia el modo tras mandar lo pendiente. Devuelve el que quedó: los
    /// baudios son los más cercanos que el chip puede generar.
    fn fijar_modo(&self, modo: ModoSerial) -> Result<ModoSerial, Fallo>;
    /// Escribe entero; vuelve cuando el chip aceptó todo.
    fn escribir(&self, datos: &[u8], plazo_ms: u32) -> Result<(), Fallo>;
    /// Espera a que haya al menos un byte y devuelve lo que haya; 0 si venció el
    /// plazo sin nada.
    fn leer(&self, destino: &mut [u8], plazo_ms: u32) -> Result<usize, Fallo>;
    /// Espera a que salga el último bit.
    fn drenar(&self, plazo_ms: u32) -> Result<(), Fallo>;
    /// Tira lo recibido (`entrada`) y lo que falte mandar (`salida`).
    fn vaciar(&self, entrada: bool, salida: bool) -> Result<(), Fallo>;
    fn fijar_dtr_rts(&self, dtr: bool, rts: bool) -> Result<(), Fallo>;
    fn lineas(&self) -> Result<LineasSerie, Fallo>;
    /// Sujeta la línea de datos en corte estos milisegundos.
    fn corte(&self, ms: u32) -> Result<(), Fallo>;
    fn errores(&self) -> ErroresSerie;
    /// `None` vuelve a RS-232.
    fn rs485(&self, _modo: Option<Rs485>) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("RS-485 en este puerto"))
    }
    /// Cuánto retiene el chip un paquete a medio llenar, en milisegundos.
    fn latencia(&self, _ms: u8) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("cambiar el temporizador de latencia"))
    }
    /// Pone los pines en otro modo; `salidas` es un bit por pin.
    fn modo_bits(&self, _modo: ModoBits, _salidas: u8) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("usar los pines como bits"))
    }
    /// Lo que hay ahora en los pines del modo de bits.
    fn leer_pines(&self) -> Result<u32, Fallo> {
        Err(Fallo::no_soportado("leer los pines"))
    }
    /// Pines de propósito general: cambia los de `mascara` a `valores`.
    fn escribir_pines(&self, _mascara: u32, _valores: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("escribir los pines"))
    }
    /// La EEPROM de configuración del adaptador, entera.
    fn eeprom_leer(&self) -> Result<Vec<u8>, Fallo> {
        Err(Fallo::no_soportado("leer la EEPROM"))
    }
    /// Graba la EEPROM entera. Con un tamaño distinto del de `eeprom_leer`, no
    /// escribe nada.
    fn eeprom_escribir(&self, _datos: &[u8]) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("escribir la EEPROM"))
    }
}

// --- Puerto paralelo ------------------------------------------------------------------------

/// Los modos de IEEE 1284.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModoParalelo {
    /// SPP: un byte por vez con STROBE, BUSY y ACK.
    #[default]
    Compatible,
    /// Lectura de a 4 bits por las líneas de estado.
    Nibble,
    /// Lectura de a 8 bits con los datos en entrada.
    Byte,
    Epp,
    Ecp,
}

/// Las líneas de estado de una impresora.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EstadoParalelo {
    pub ocupado: bool,
    pub ack: bool,
    pub sin_papel: bool,
    pub seleccionado: bool,
    pub error: bool,
    /// El registro de estado tal cual.
    pub crudo: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InfoParalelo {
    pub chip: String,
    pub modos: Vec<ModoParalelo>,
    /// Bytes de la FIFO del modo ECP; 0 si no tiene.
    pub fifo: u16,
}

pub trait PuertoParalelo: Send + Sync {
    /// Un programa lo tomó. Lo llama el servicio.
    fn abrir(&self) -> Result<(), Fallo> {
        Ok(())
    }
    /// Lo soltó: el puerto queda en modo compatible y en reposo.
    fn cerrar(&self) {}
    fn info(&self) -> InfoParalelo;
    fn estado(&self) -> Result<EstadoParalelo, Fallo>;
    fn modo(&self) -> ModoParalelo;
    /// Lo negocia con el otro lado (IEEE 1284); con `Compatible` termina la
    /// negociación que hubiera.
    fn fijar_modo(&self, modo: ModoParalelo) -> Result<(), Fallo>;
    /// La identificación de IEEE 1284 (`MFG:…;MDL:…;`).
    fn identificacion(&self, plazo_ms: u32) -> Result<String, Fallo>;
    /// Cuántos bytes aceptó el otro lado antes de que venciera el plazo.
    fn escribir(&self, datos: &[u8], plazo_ms: u32) -> Result<usize, Fallo>;
    /// Del otro lado, en el modo que se fijó; 0 si no tiene nada.
    fn leer(&self, destino: &mut [u8], plazo_ms: u32) -> Result<usize, Fallo>;
    /// Un ciclo de dirección de EPP o el canal de ECP.
    fn direccion(&self, _valor: u8, _plazo_ms: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("direcciones de EPP o canales de ECP"))
    }
    /// El pulso de nINIT que reinicia la impresora.
    fn reiniciar(&self) -> Result<(), Fallo>;
}

// --- Tarjetas inteligentes ------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EstadoRanura {
    #[default]
    Vacia,
    /// Hay una tarjeta sin encender.
    Presente,
    Activa,
}

/// El protocolo de transmisión de una tarjeta (ISO/IEC 7816-3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProtocoloTarjeta {
    #[default]
    T0,
    T1,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InfoLector {
    pub nombre: String,
    pub ranuras: u8,
    /// Verifica y cambia el PIN en su propio teclado.
    pub pin_verificar: bool,
    pub pin_modificar: bool,
    pub apdu_extendida: bool,
}

/// Cómo se pide un PIN en el teclado del lector: la tarjeta lo recibe sin que
/// pase por el equipo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PedidoPin {
    /// La APDU de VERIFY o CHANGE REFERENCE DATA con el hueco del PIN relleno.
    pub plantilla: Vec<u8>,
    /// Dígitos como mínimo y como máximo.
    pub minimo: u8,
    pub maximo: u8,
    /// Posición del PIN en los datos, en bytes.
    pub posicion: u8,
    /// `true`: dígitos en BCD; `false`: en ASCII.
    pub bcd: bool,
    /// Para cambiarlo: dónde va el nuevo en los datos.
    pub posicion_nuevo: u8,
    pub segundos: u8,
}

pub trait LectorTarjetas: Send + Sync {
    fn info(&self) -> InfoLector;
    fn estado(&self, ranura: u8) -> Result<EstadoRanura, Fallo>;
    /// Enciende la tarjeta (o la reinicia) y devuelve su ATR.
    fn encender(&self, ranura: u8) -> Result<Vec<u8>, Fallo>;
    fn apagar(&self, ranura: u8) -> Result<(), Fallo>;
    fn protocolo(&self, ranura: u8) -> Result<ProtocoloTarjeta, Fallo>;
    /// Una APDU entera (corta o extendida) y su respuesta con SW1 SW2. El
    /// encadenamiento de T=0 y de T=1 lo hace el controlador.
    fn transmitir(&self, ranura: u8, apdu: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo>;
    /// Espera a que entre o salga una tarjeta; `false` si venció el plazo.
    fn esperar_cambio(&self, plazo_ms: u32) -> Result<bool, Fallo>;
    fn verificar_pin(&self, _ranura: u8, _pedido: &PedidoPin) -> Result<Vec<u8>, Fallo> {
        Err(Fallo::no_soportado("pedir el PIN en el lector"))
    }
    fn modificar_pin(&self, _ranura: u8, _pedido: &PedidoPin) -> Result<Vec<u8>, Fallo> {
        Err(Fallo::no_soportado("cambiar el PIN en el lector"))
    }
    /// Una orden propia del lector (`PC_to_RDR_Escape`).
    fn orden_propia(&self, _datos: &[u8], _plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        Err(Fallo::no_soportado("órdenes propias del lector"))
    }
}

// --- NFC ------------------------------------------------------------------------------------

/// Los tipos de etiqueta del NFC Forum.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TipoEtiqueta {
    /// Topaz (ISO 14443A, órdenes propias).
    Tipo1,
    /// MIFARE Ultralight y NTAG.
    Tipo2,
    /// FeliCa.
    Tipo3,
    /// ISO-DEP (ISO 14443-4) sobre A o B.
    Tipo4A,
    Tipo4B,
    /// ISO 15693.
    Tipo5,
    /// Detectada pero de ningún tipo del NFC Forum (MIFARE Classic…).
    #[default]
    Otra,
}

/// Una etiqueta que respondió y quedó activada.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Etiqueta {
    pub tipo: TipoEtiqueta,
    /// UID, NFCID1, PUPI, IDm o UID de ISO 15693, como lo entrega la etiqueta
    /// (el de ISO 15693, con el byte menos significativo primero).
    pub uid: Vec<u8>,
    /// ATQA (2) o ATQB según el tipo; vacío si no aplica.
    pub atq: Vec<u8>,
    /// SAK; en Tipo 3, el código de sistema (2 bytes).
    pub sak: Vec<u8>,
    /// ATS o la respuesta de activación de ISO-DEP.
    pub ats: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InfoNfc {
    pub chip: String,
    /// Los tipos que este lector sabe activar.
    pub tipos: Vec<TipoEtiqueta>,
    pub emula: bool,
}

/// Un lector NFC con una etiqueta activada a la vez.
///
/// `intercambiar` lleva la orden de cada tipo sin preámbulo ni CRC: en Tipo 1,
/// 2 y 5, la orden de la etiqueta; en Tipo 3, la trama FeliCa desde su byte de
/// largo; en Tipo 4, una APDU (ISO-DEP lo hace el controlador).
pub trait LectorNfc: Send + Sync {
    fn info(&self) -> InfoNfc;
    /// Enciende el campo y busca una etiqueta; `None` si no apareció en el plazo.
    fn buscar(&self, plazo_ms: u32) -> Result<Option<Etiqueta>, Fallo>;
    fn intercambiar(&self, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo>;
    /// Desactiva la etiqueta y apaga el campo.
    fn soltar(&self) -> Result<(), Fallo>;
    /// Se presenta como una etiqueta Tipo 4 con ese mensaje NDEF y contesta a
    /// quien la lea, hasta que se vaya o venza el plazo. `true` si la leyeron.
    fn emular(&self, _ndef: &[u8], _plazo_ms: u32) -> Result<bool, Fallo> {
        Err(Fallo::no_soportado("emular una etiqueta"))
    }
}

// --- FIDO -----------------------------------------------------------------------------------

/// Estado que una llave avisa mientras trabaja (CTAPHID_KEEPALIVE).
pub mod estado_fido {
    pub const PROCESANDO: u8 = 1;
    /// Espera que la toquen.
    pub const ESPERA_TOQUE: u8 = 2;
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InfoFido {
    pub nombre: String,
    /// Versión de CTAPHID y del aparato, tal como las contesta a INIT.
    pub protocolo: u8,
    pub version: (u8, u8, u8),
    /// Sabe CBOR (CTAP2), MSG (CTAP1/U2F) y WINK.
    pub cbor: bool,
    pub msg: bool,
    pub wink: bool,
    /// Bytes de un mensaje como mucho.
    pub mensaje_maximo: u16,
}

pub trait LlaveFido: Send + Sync {
    fn info(&self) -> InfoFido;
    /// Un mensaje de CTAPHID (`orden` = CTAPHID_MSG, CBOR, PING, WINK o una
    /// propia del fabricante) y su respuesta. El transporte es del controlador;
    /// lo que va dentro, de quien llama (`fido2`).
    fn intercambiar(&self, orden: u8, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo>;
    /// Manda CTAPHID_CANCEL al intercambio en curso. Desde cualquier hilo.
    fn cancelar(&self) -> Result<(), Fallo>;
    /// Cada KEEPALIVE llega como el aviso `numero`, con `estado_fido` en `datos[0]`.
    fn avisar_estado(&self, avisos: &Avisos, numero: u32) -> Result<(), Fallo>;
}

// --- Otros ----------------------------------------------------------------------------------

/// Un valor de un aparato suelto.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValorSuelto {
    Logico(bool),
    Numero(i64),
    Texto(String),
    Bytes(Vec<u8>),
}

/// Algo que un aparato suelto mide o deja cambiar (`luz/1/color`, `ventilador/2/rpm`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Propiedad {
    pub nombre: String,
    /// `rpm`, `mV`, `mW`…; vacío si no tiene.
    pub unidad: String,
    /// Lo que se le puede poner, si admite cambios.
    pub escribible: bool,
    /// Entre qué valores, si es un número escribible.
    pub minimo: i64,
    pub maximo: i64,
}

pub trait Suelto: Send + Sync {
    fn nombre(&self) -> String;
    fn propiedades(&self) -> Vec<Propiedad>;
    fn leer(&self, propiedad: &str) -> Result<ValorSuelto, Fallo>;
    fn escribir(&self, _propiedad: &str, _valor: &ValorSuelto) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("cambiar esa propiedad"))
    }
}
