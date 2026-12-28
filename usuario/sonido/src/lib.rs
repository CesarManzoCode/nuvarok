//! Servicio de sonido: protocolo, cliente y generador de tonos.
//!
//! El servicio (`main.rs`) usa la familia de controladores `sonido`: carga el
//! módulo de cada controlador de audio y de cada códec, arma sus salidas y
//! entradas, mezcla y reproduce PCM, captura, pasa MIDI y lleva al día la
//! detección de conexión. No conoce el aparato. Esta parte la comparten el
//! servicio y sus clientes.
//!
//! Varios flujos pueden sonar a la vez en una misma salida: el servicio
//! convierte cada uno (bits, canales, frecuencia) al formato del aparato, le
//! aplica su volumen y los suma. Un flujo abierto en `PREDETERMINADA` sigue a
//! la salida preferida: al conectar audífonos pasa a ellos y al quitarlos
//! vuelve.
//!
//! # Protocolo
//! Por un canal con el servicio, con `CanalLlamar`. Cada petición empieza con
//! `Peticion`; cada respuesta con `Respuesta` (`estado` = 0 o `-(Error)`) y,
//! si `texto_largo` no es 0, ese texto UTF-8 (la causa completa de un error o
//! un trozo del informe) justo después de la cabecera.
//!
//! | Operación | Petición | Respuesta |
//! |---|---|---|
//! | `LISTAR` | — | `cantidad` × `Salida` después del texto |
//! | `ABRIR` | `id` = salida o `PREDETERMINADA`, `frecuencia`, `bits`, `canales` | `valor` = flujo, `a` = bytes del búfer, `b` = bytes por escritura que conviene |
//! | `ESCRIBIR` | `id` = flujo, y las muestras tras la cabecera | `valor` = bytes aceptados, `total` = bytes libres |
//! | `VOLUMEN` | `id` = salida, `valor` = 0..=100 | `valor` = volumen aplicado |
//! | `SILENCIO` | `id` = salida, `valor` = 0 o 1 | — |
//! | `POSICION` | `id` = flujo | `a` = bytes reproducidos, `b` = bytes aceptados, `c` = vacíos del búfer, `valor` = `flujo_estado::*` |
//! | `VACIAR` | `id` = flujo | como `POSICION`; arranca el flujo si no corría y lo marca para terminar |
//! | `CERRAR` | `id` = flujo | — |
//! | `INFORME` | `valor` = desde (byte) | `total` = bytes del informe, texto del trozo |
//! | `SUSCRIBIR` | una manija de canal (copia) | —; un `EventoSalida` por mensaje |
//! | `CONECTAR` | una manija de canal (copia); `valor` = 1: solo para tocar; 2: con mando, que puede `PUERTA_GRAFICA` (solo lo da una que lo tenga) | —; ese canal queda como otra conexión; una de solo tocar no graba, no usa MIDI ni cambia volúmenes de las salidas |
//! | `ENERGIA` | — | 40 bytes de `biblioteca::energia::InformeEnergia` tras la cabecera |
//! | `REVISAR` | — | `cantidad` = cambios vistos; vuelve a preguntar a cada pin |
//! | `ENTRADAS` | — | `cantidad` × `Entrada` después del texto |
//! | `ABRIR_CAPTURA` | `id` = entrada, `frecuencia`, `bits`, `canales` | `valor` = flujo, `a` = bytes del búfer |
//! | `LEER` | `id` = flujo, `valor` = bytes como máximo | `valor` = bytes (tras el texto), `a` = bytes entregados en total, `b` = capturados, `c` = perdidos |
//! | `VOLUMEN_FLUJO` | `id` = flujo, `valor` = 0..=100 | `valor` = volumen aplicado |
//! | `VOLUMEN_ENTRADA` | `id` = entrada, `valor` = 0..=100 | `valor` = volumen aplicado; texto con los dB |
//! | `MIDI_PUERTOS` | — | `cantidad` × `PuertoMidiInfo` después del texto |
//! | `MIDI_ABRIR` | `id` = puerto | `valor` = puerto abierto |
//! | `MIDI_ESCRIBIR` | `id` = puerto abierto, y los bytes tras la cabecera | `valor` = bytes aceptados |
//! | `PUERTA_GRAFICA` | una manija de canal de `video` (`PUERTA_SONIDO`); no desde una conexión de solo tocar | —; el audio de las gráficas que lo necesitan va por ese canal |
//! | `MIDI_LEER` | `id` = puerto abierto, `valor` = bytes como máximo | `valor` = bytes (tras el texto) |
//!
//! El flujo queda ligado a la conexión que lo abrió: al cerrarse la conexión,
//! el servicio cierra sus flujos. `CERRAR` sirve para flujos de salida y de
//! captura y para puertos MIDI abiertos (comparten la numeración).

#![no_std]

extern crate alloc;

// Los módulos del servicio nombran a su propio crate como `sonido::…` (los
// usaba `main.rs`, que es otro crate).
extern crate self as sonido;

mod captura;
mod conversion;
pub mod del_equipo;
mod fallo;
mod informe;
mod manejador;
mod mezcla;
mod midi;
mod peticiones;
mod puerta_grafica;
mod reposo;
mod servicio;
mod tarjetas;

pub use controlador::gestor::VecinoPropio;
pub use manejador::servir;
pub use servicio::usa;

use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::{Plano, bytes_de, fijar_texto, leer, texto};
use biblioteca as nv;
use nv::canal::Adjunto;
use nv::interfaz::Instante;
use nv::tiempo::Duracion;
use nv::{Canal, Error};

/// Nombre del canal del servicio en el mensaje inicial (`papel::CANAL`).
pub const NOMBRE_CANAL: &str = "sonido";
/// Nombre del canal por el que el servicio habla con el administrador de aparatos.
pub const NOMBRE_CANAL_APARATOS: &str = "aparatos";

/// Operaciones.
pub mod operacion {
    pub const LISTAR: u32 = 1;
    pub const ABRIR: u32 = 2;
    pub const ESCRIBIR: u32 = 3;
    pub const VOLUMEN: u32 = 4;
    pub const SILENCIO: u32 = 5;
    pub const POSICION: u32 = 6;
    pub const VACIAR: u32 = 7;
    pub const CERRAR: u32 = 8;
    pub const INFORME: u32 = 9;
    pub const SUSCRIBIR: u32 = 10;
    pub const CONECTAR: u32 = 11;
    /// Si el servicio oye los eventos de energía y lo que ha hecho con ellos
    /// (`biblioteca::energia::InformeEnergia`, 40 bytes tras la cabecera).
    pub const ENERGIA: u32 = 12;
    pub const REVISAR: u32 = 13;
    pub const ENTRADAS: u32 = 14;
    pub const ABRIR_CAPTURA: u32 = 15;
    pub const LEER: u32 = 16;
    pub const VOLUMEN_FLUJO: u32 = 17;
    pub const VOLUMEN_ENTRADA: u32 = 18;
    pub const MIDI_PUERTOS: u32 = 19;
    pub const MIDI_ABRIR: u32 = 20;
    pub const MIDI_ESCRIBIR: u32 = 21;
    pub const MIDI_LEER: u32 = 22;
    pub const PUERTA_GRAFICA: u32 = 23;
}

/// `Peticion::id` de `ABRIR` para seguir a la salida preferida.
pub const PREDETERMINADA: u32 = u32::MAX;

/// `Entrada::tipo`.
pub mod tipo_entrada {
    pub const MICROFONO: u8 = 1;
    pub const LINEA: u8 = 2;
    pub const DIGITAL: u8 = 3;
    pub const OTRA: u8 = 4;

    pub fn nombre(tipo: u8) -> &'static str {
        match tipo {
            MICROFONO => "micrófono",
            LINEA => "entrada de línea",
            DIGITAL => "entrada digital",
            _ => "otra",
        }
    }
}

/// `Salida::tipo`.
pub mod tipo_salida {
    pub const LINEA: u8 = 1;
    pub const ALTAVOZ: u8 = 2;
    pub const AUDIFONOS: u8 = 3;
    pub const SPDIF: u8 = 4;
    pub const HDMI: u8 = 5;
    pub const DISPLAYPORT: u8 = 6;
    pub const OTRA: u8 = 7;

    pub fn nombre(tipo: u8) -> &'static str {
        match tipo {
            LINEA => "salida de línea",
            ALTAVOZ => "altavoz",
            AUDIFONOS => "audífonos",
            SPDIF => "S/PDIF",
            HDMI => "HDMI",
            DISPLAYPORT => "DisplayPort",
            _ => "otra",
        }
    }
}

/// `Salida::conexion`.
pub mod conexion {
    /// El pin informa que no hay nada conectado.
    pub const DESCONECTADA: u8 = 0;
    /// El pin informa que hay algo conectado (o un monitor con ELD válido).
    pub const CONECTADA: u8 = 1;
    /// Función fija (altavoz interno): siempre conectada.
    pub const FIJA: u8 = 2;
    /// El pin no puede detectar conexión.
    pub const NO_DETECTABLE: u8 = 3;

    pub fn nombre(valor: u8) -> &'static str {
        match valor {
            DESCONECTADA => "desconectada",
            CONECTADA => "conectada",
            FIJA => "fija",
            NO_DETECTABLE => "no detectable",
            _ => "?",
        }
    }
}

/// `Respuesta::valor` de `POSICION` y `VACIAR`.
pub mod flujo_estado {
    /// El DMA del flujo está corriendo.
    pub const CORRIENDO: u32 = 1 << 0;
    /// Se pidió vaciar y todo lo aceptado ya sonó.
    pub const TERMINADO: u32 = 1 << 1;
}

/// Las máscaras de `Salida::frecuencias` y `Salida::profundidades`: el bit n es
/// el n-ésimo valor.
pub use controlador::familias::sonido::{FRECUENCIAS, PROFUNDIDADES};

/// Bytes del campo de texto de una salida y de su aviso.
pub const LARGO_NOMBRE: usize = 48;
pub const LARGO_AVISO: usize = 96;
/// Bytes de informe por respuesta.
pub const MAX_TEXTO_RESPUESTA: usize = 12 * 1024;
/// Bytes de muestras por petición `ESCRIBIR`.
pub const MAX_BYTES_ESCRITURA: usize = 16 * 1024;
/// Bytes de muestras por respuesta de `LEER`.
pub const MAX_BYTES_LECTURA: usize = 12 * 1024;

/// Cabecera de una petición.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Peticion {
    pub operacion: u32,
    /// Salida o flujo según la operación.
    pub id: u32,
    pub frecuencia: u32,
    pub bits: u32,
    pub canales: u32,
    pub valor: u32,
    pub _relleno: u32,
    pub _relleno2: u32,
}

/// Cabecera de una respuesta.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Respuesta {
    /// 0 bien; `-(Error as i32)` si no.
    pub estado: i32,
    pub cantidad: u32,
    pub total: u32,
    /// Bytes de texto que siguen a la cabecera.
    pub texto_largo: u32,
    pub valor: u32,
    pub _relleno: u32,
    pub a: u64,
    pub b: u64,
    pub c: u64,
}

/// Una salida de audio de la máquina: un pin de salida con su ruta hasta un
/// conversor.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Salida {
    pub id: u32,
    pub controlador: u8,
    pub codec: u8,
    pub nid: u16,
    /// `tipo_salida::*`.
    pub tipo: u8,
    /// `conexion::*`.
    pub conexion: u8,
    /// 1 si se puede abrir ahora; si no, `aviso` dice por qué.
    pub utilizable: u8,
    pub canales_max: u8,
    /// Bit n = se admite `FRECUENCIAS[n]`.
    pub frecuencias: u32,
    /// Bit n = se admite `PROFUNDIDADES[n]`.
    pub profundidades: u32,
    /// 0..=100.
    pub volumen: u8,
    pub silencio: u8,
    pub en_uso: u8,
    /// 1 si es la salida a la que van los flujos de `PREDETERMINADA`.
    pub predeterminada: u8,
    pub nombre: [u8; LARGO_NOMBRE],
    pub aviso: [u8; LARGO_AVISO],
}

impl Default for Salida {
    fn default() -> Salida {
        Salida {
            id: 0,
            controlador: 0,
            codec: 0,
            nid: 0,
            tipo: 0,
            conexion: 0,
            utilizable: 0,
            canales_max: 0,
            frecuencias: 0,
            profundidades: 0,
            volumen: 0,
            silencio: 0,
            en_uso: 0,
            predeterminada: 0,
            nombre: [0; LARGO_NOMBRE],
            aviso: [0; LARGO_AVISO],
        }
    }
}

impl Salida {
    pub fn nombre(&self) -> &str {
        texto(&self.nombre)
    }

    pub fn aviso(&self) -> &str {
        texto(&self.aviso)
    }

    /// Hay algo conectado, o es una salida fija.
    pub fn conectada(&self) -> bool {
        self.conexion == conexion::CONECTADA || self.conexion == conexion::FIJA
    }

    pub fn admite_frecuencia(&self, hz: u32) -> bool {
        FRECUENCIAS.iter().position(|&f| f == hz).is_some_and(|n| self.frecuencias & (1 << n) != 0)
    }

    pub fn admite_bits(&self, bits: u32) -> bool {
        PROFUNDIDADES.iter().position(|&p| p == bits).is_some_and(|n| self.profundidades & (1 << n) != 0)
    }
}

/// Una entrada de audio de la máquina: un pin de entrada con su ruta hasta
/// un conversor de entrada.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Entrada {
    pub id: u32,
    pub controlador: u8,
    pub codec: u8,
    pub nid: u16,
    /// `tipo_entrada::*`.
    pub tipo: u8,
    /// `conexion::*`.
    pub conexion: u8,
    pub utilizable: u8,
    pub canales_max: u8,
    pub frecuencias: u32,
    pub profundidades: u32,
    /// 0..=100 del amplificador de captura de la ruta.
    pub volumen: u8,
    pub en_uso: u8,
    pub _relleno: u16,
    pub nombre: [u8; LARGO_NOMBRE],
}

impl Default for Entrada {
    fn default() -> Entrada {
        Entrada {
            id: 0,
            controlador: 0,
            codec: 0,
            nid: 0,
            tipo: 0,
            conexion: 0,
            utilizable: 0,
            canales_max: 0,
            frecuencias: 0,
            profundidades: 0,
            volumen: 0,
            en_uso: 0,
            _relleno: 0,
            nombre: [0; LARGO_NOMBRE],
        }
    }
}

impl Entrada {
    pub fn nombre(&self) -> &str {
        texto(&self.nombre)
    }

    /// Hay algo conectado, o es una entrada fija.
    pub fn conectada(&self) -> bool {
        self.conexion == conexion::CONECTADA || self.conexion == conexion::FIJA
    }
}

/// Un aviso a los suscriptores: cambió la conexión de una salida o cuál es la
/// predeterminada.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct EventoSalida {
    pub salida: u32,
    pub conexion_anterior: u8,
    pub conexion: u8,
    /// 1 si desde ahora es la predeterminada.
    pub predeterminada: u16,
    pub nombre: [u8; LARGO_NOMBRE],
}

impl Default for EventoSalida {
    fn default() -> EventoSalida {
        EventoSalida { salida: 0, conexion_anterior: 0, conexion: 0, predeterminada: 0, nombre: [0; LARGO_NOMBRE] }
    }
}

impl EventoSalida {
    pub fn nombre(&self) -> &str {
        texto(&self.nombre)
    }
}

/// Un puerto MIDI de la máquina.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PuertoMidiInfo {
    pub id: u32,
    /// 1 si de él llegan bytes.
    pub entrada: u8,
    /// 1 si a él se le mandan.
    pub salida: u8,
    /// 1 si por él pasan paquetes UMP (MIDI 2.0, palabras de 32 bits con el
    /// byte bajo primero) y no bytes MIDI 1.0.
    pub ump: u8,
    pub _relleno: u8,
    pub nombre: [u8; LARGO_NOMBRE],
}

impl Default for PuertoMidiInfo {
    fn default() -> PuertoMidiInfo {
        PuertoMidiInfo { id: 0, entrada: 0, salida: 0, ump: 0, _relleno: 0, nombre: [0; LARGO_NOMBRE] }
    }
}

impl PuertoMidiInfo {
    pub fn nombre(&self) -> &str {
        texto(&self.nombre)
    }
}

const _: () = {
    assert!(size_of::<PuertoMidiInfo>() == 8 + LARGO_NOMBRE);
    assert!(size_of::<Peticion>() == 32);
    assert!(size_of::<Respuesta>() == 48);
    assert!(size_of::<Salida>() == 24 + LARGO_NOMBRE + LARGO_AVISO);
    assert!(size_of::<EventoSalida>() == 8 + LARGO_NOMBRE);
    assert!(size_of::<Entrada>() == 24 + LARGO_NOMBRE);
};

// SEGURIDAD: todas son `repr(C)`, solo tienen enteros y arreglos de enteros y no tienen relleno implícito.
unsafe impl Plano for Peticion {}
unsafe impl Plano for Respuesta {}
unsafe impl Plano for Salida {}
unsafe impl Plano for EventoSalida {}
// SEGURIDAD: igual que las de arriba.
unsafe impl Plano for Entrada {}
// SEGURIDAD: igual que las de arriba.
unsafe impl Plano for PuertoMidiInfo {}

/// Un error del servicio: el error del núcleo o del aparato y la causa completa.
#[derive(Debug)]
pub struct ErrorSonido {
    pub error: Error,
    pub texto: String,
}

impl core::fmt::Display for ErrorSonido {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if self.texto.is_empty() {
            write!(f, "{:?} ({})", self.error, self.error.nombre())
        } else {
            write!(f, "{} [{:?} ({})]", self.texto, self.error, self.error.nombre())
        }
    }
}

impl From<Error> for ErrorSonido {
    fn from(error: Error) -> ErrorSonido {
        ErrorSonido { error, texto: String::new() }
    }
}

/// Formato PCM de un flujo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormatoPcm {
    pub frecuencia: u32,
    /// 8, 16, 20, 24 o 32 bits por muestra.
    pub bits: u32,
    pub canales: u32,
}

impl FormatoPcm {
    /// Bytes de una muestra en memoria: 20, 24 y 32 bits viajan en 4 bytes,
    /// justificados a la izquierda.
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

/// Una conexión con el servicio.
#[derive(Debug)]
pub struct Cliente {
    canal: Canal,
    /// Cuánto se espera cada respuesta.
    pub espera: Duracion,
}

/// Una suscripción: el canal por el que llegan los `EventoSalida`.
#[derive(Debug)]
pub struct Suscripcion {
    canal: Canal,
}

impl Suscripcion {
    pub fn esperar(&self, plazo: Instante) -> Result<EventoSalida, Error> {
        let mensaje = self.canal.esperar_mensaje(plazo)?;
        leer::<EventoSalida>(&mensaje.datos)
    }

    pub fn canal(&self) -> &Canal {
        &self.canal
    }
}

/// Posición de un flujo.
#[derive(Clone, Copy, Debug, Default)]
pub struct PosicionFlujo {
    /// Bytes que ya salieron por el DMA (con los vacíos que se insertaron).
    pub reproducidos: u64,
    /// Bytes que el servicio aceptó.
    pub aceptados: u64,
    /// Veces que el DMA se quedó sin datos mientras el flujo corría.
    pub vacios: u64,
    /// `flujo_estado::*`.
    pub estado: u32,
    /// Bytes libres en el búfer.
    pub libres: u32,
}

impl PosicionFlujo {
    pub fn corriendo(&self) -> bool {
        self.estado & flujo_estado::CORRIENDO != 0
    }

    pub fn terminado(&self) -> bool {
        self.estado & flujo_estado::TERMINADO != 0
    }
}

fn estado_a_resultado(estado: i32) -> Result<(), Error> {
    if estado == 0 {
        return Ok(());
    }
    match nv::interfaz::resultado(i64::from(estado)) {
        Ok(_) => Err(Error::FormatoInvalido),
        Err(e) => Err(e),
    }
}

/// Lo que devuelve una llamada al servicio: la cabecera, el texto y el resto.
struct Contestado {
    respuesta: Respuesta,
    texto: String,
    resto: Vec<u8>,
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal, espera: Duracion::desde_s(5) }
    }

    /// El canal (para entregarlo a otro programa).
    pub fn en_canal(self) -> Canal {
        self.canal
    }

    fn llamar(&self, peticion: &Peticion, extra: &[u8], adjunta: Option<&Canal>) -> Result<Contestado, ErrorSonido> {
        let plazo = nv::tiempo::plazo_en(self.espera);
        let mut bytes = Vec::with_capacity(size_of::<Peticion>() + extra.len());
        bytes.extend_from_slice(bytes_de(peticion));
        bytes.extend_from_slice(extra);
        let mensaje = match adjunta {
            Some(c) => self.canal.llamar_con_manijas(&bytes, &[Adjunto::igual(c)], plazo)?,
            None => self.canal.llamar(&bytes, plazo)?,
        };
        let respuesta = leer::<Respuesta>(&mensaje.datos)?;
        let cuerpo = &mensaje.datos[size_of::<Respuesta>()..];
        let largo = (respuesta.texto_largo as usize).min(cuerpo.len());
        let texto = String::from_utf8_lossy(&cuerpo[..largo]).into_owned();
        if let Err(error) = estado_a_resultado(respuesta.estado) {
            return Err(ErrorSonido { error, texto });
        }
        Ok(Contestado { respuesta, texto, resto: cuerpo[largo..].to_vec() })
    }

    /// Le entrega el canal que `video` abrió para el audio de sus gráficas.
    pub fn puerta_grafica(&self, canal: &Canal) -> Result<(), ErrorSonido> {
        self.llamar(&Peticion { operacion: operacion::PUERTA_GRAFICA, ..Peticion::default() }, &[], Some(canal))?;
        Ok(())
    }

    /// Las salidas de audio de la máquina.
    pub fn salidas(&self) -> Result<Vec<Salida>, ErrorSonido> {
        let c = self.llamar(&Peticion { operacion: operacion::LISTAR, ..Peticion::default() }, &[], None)?;
        let mut lista = Vec::new();
        for k in 0..c.respuesta.cantidad as usize {
            lista.push(leer::<Salida>(&c.resto[(k * size_of::<Salida>()).min(c.resto.len())..])?);
        }
        Ok(lista)
    }

    /// El informe completo de controladores, códecs, widgets y pines.
    pub fn informe(&self) -> Result<String, ErrorSonido> {
        let mut texto = String::new();
        loop {
            let peticion = Peticion { operacion: operacion::INFORME, valor: texto.len() as u32, ..Peticion::default() };
            let c = self.llamar(&peticion, &[], None)?;
            if c.texto.is_empty() {
                break;
            }
            texto.push_str(&c.texto);
            if texto.len() >= c.respuesta.total as usize {
                break;
            }
        }
        Ok(texto)
    }

    /// Fija el volumen (0..=100) de una salida; devuelve el aplicado.
    pub fn volumen(&self, salida: u32, volumen: u32) -> Result<u32, ErrorSonido> {
        let peticion = Peticion { operacion: operacion::VOLUMEN, id: salida, valor: volumen, ..Peticion::default() };
        Ok(self.llamar(&peticion, &[], None)?.respuesta.valor)
    }

    /// Silencia o deja de silenciar una salida.
    pub fn silencio(&self, salida: u32, silenciar: bool) -> Result<(), ErrorSonido> {
        let peticion =
            Peticion { operacion: operacion::SILENCIO, id: salida, valor: u32::from(silenciar), ..Peticion::default() };
        self.llamar(&peticion, &[], None)?;
        Ok(())
    }

    /// Vuelve a preguntar a cada pin si hay algo conectado; devuelve cuántos
    /// cambios vio.
    pub fn revisar(&self) -> Result<u32, ErrorSonido> {
        let c = self.llamar(&Peticion { operacion: operacion::REVISAR, ..Peticion::default() }, &[], None)?;
        Ok(c.respuesta.cantidad)
    }

    /// Las entradas de audio de la máquina.
    pub fn entradas(&self) -> Result<Vec<Entrada>, ErrorSonido> {
        let c = self.llamar(&Peticion { operacion: operacion::ENTRADAS, ..Peticion::default() }, &[], None)?;
        let mut lista = Vec::new();
        for k in 0..c.respuesta.cantidad as usize {
            lista.push(leer::<Entrada>(&c.resto[(k * size_of::<Entrada>()).min(c.resto.len())..])?);
        }
        Ok(lista)
    }

    /// Fija el volumen (0..=100) de captura de una entrada.
    pub fn volumen_entrada(&self, entrada: u32, volumen: u32) -> Result<u32, ErrorSonido> {
        let peticion = Peticion { operacion: operacion::VOLUMEN_ENTRADA, id: entrada, valor: volumen, ..Peticion::default() };
        Ok(self.llamar(&peticion, &[], None)?.respuesta.valor)
    }

    /// Abre un flujo de captura de una entrada con el formato dado.
    pub fn abrir_captura(&self, entrada: u32, formato: FormatoPcm) -> Result<Captura<'_>, ErrorSonido> {
        let peticion = Peticion {
            operacion: operacion::ABRIR_CAPTURA,
            id: entrada,
            frecuencia: formato.frecuencia,
            bits: formato.bits,
            canales: formato.canales,
            ..Peticion::default()
        };
        let c = self.llamar(&peticion, &[], None)?;
        Ok(Captura { cliente: self, id: c.respuesta.valor, formato, bytes_bufer: c.respuesta.a, cerrado: false })
    }

    /// Abre un flujo de salida con el formato dado.
    pub fn abrir(&self, salida: u32, formato: FormatoPcm) -> Result<Flujo<'_>, ErrorSonido> {
        let peticion = Peticion {
            operacion: operacion::ABRIR,
            id: salida,
            frecuencia: formato.frecuencia,
            bits: formato.bits,
            canales: formato.canales,
            ..Peticion::default()
        };
        let c = self.llamar(&peticion, &[], None)?;
        Ok(Flujo { cliente: self, id: c.respuesta.valor, formato, bytes_bufer: c.respuesta.a, bytes_fragmento: c.respuesta.b, cerrado: false })
    }

    /// Se suscribe a los cambios de conexión.
    pub fn suscribir(&self) -> Result<Suscripcion, ErrorSonido> {
        let (nuestro, suyo) = Canal::crear()?;
        self.llamar(&Peticion { operacion: operacion::SUSCRIBIR, ..Peticion::default() }, &[], Some(&suyo))?;
        Ok(Suscripcion { canal: nuestro })
    }

    /// Si el servicio oye los eventos de energía (`suscrito`) y cuántas veces
    /// los recibió y volvió a tomar sus controladores.
    pub fn energia(&self) -> Result<nv::energia::InformeEnergia, ErrorSonido> {
        let c = self.llamar(&Peticion { operacion: operacion::ENERGIA, ..Peticion::default() }, &[], None)?;
        nv::energia::InformeEnergia::desde_bytes(&c.resto)
            .ok_or_else(|| ErrorSonido { error: Error::FormatoInvalido, texto: String::from("la respuesta de ENERGIA es más corta que el informe") })
    }

    /// Los puertos MIDI de la máquina.
    pub fn puertos_midi(&self) -> Result<Vec<PuertoMidiInfo>, ErrorSonido> {
        let c = self.llamar(&Peticion { operacion: operacion::MIDI_PUERTOS, ..Peticion::default() }, &[], None)?;
        let mut lista = Vec::new();
        for k in 0..c.respuesta.cantidad as usize {
            lista.push(leer::<PuertoMidiInfo>(&c.resto[(k * size_of::<PuertoMidiInfo>()).min(c.resto.len())..])?);
        }
        Ok(lista)
    }

    /// Abre un puerto MIDI; devuelve el número con que usarlo. Se cierra con
    /// `cerrar_midi` o al cerrarse la conexión.
    pub fn abrir_midi(&self, puerto: u32) -> Result<u32, ErrorSonido> {
        let peticion = Peticion { operacion: operacion::MIDI_ABRIR, id: puerto, ..Peticion::default() };
        Ok(self.llamar(&peticion, &[], None)?.respuesta.valor)
    }

    /// Devuelve cuántos bytes aceptó el aparato.
    pub fn escribir_midi(&self, abierto: u32, datos: &[u8]) -> Result<usize, ErrorSonido> {
        let peticion = Peticion { operacion: operacion::MIDI_ESCRIBIR, id: abierto, ..Peticion::default() };
        let largo = datos.len().min(MAX_BYTES_ESCRITURA);
        Ok(self.llamar(&peticion, &datos[..largo], None)?.respuesta.valor as usize)
    }

    /// Manda todo: el aparato toma a su paso (un puerto serie va a 31250
    /// baudios), así que reintenta mientras acepte menos. Falla si en dos
    /// segundos seguidos no acepta nada.
    pub fn escribir_midi_todo(&self, abierto: u32, mut datos: &[u8]) -> Result<(), ErrorSonido> {
        let mut limite = nv::tiempo::Instante::ahora().mas(Duracion::desde_s(2));
        while !datos.is_empty() {
            let n = self.escribir_midi(abierto, datos)?.min(datos.len());
            if n > 0 {
                datos = &datos[n..];
                limite = nv::tiempo::Instante::ahora().mas(Duracion::desde_s(2));
            } else if limite.vencido() {
                return Err(ErrorSonido { error: Error::PlazoVencido, texto: String::from("el aparato MIDI no toma más bytes") });
            } else {
                nv::hilo::dormir(Duracion::desde_ms(1));
            }
        }
        Ok(())
    }

    /// Lo que haya llegado hasta ahora (puede venir vacío).
    pub fn leer_midi(&self, abierto: u32) -> Result<Vec<u8>, ErrorSonido> {
        let peticion = Peticion { operacion: operacion::MIDI_LEER, id: abierto, valor: MAX_BYTES_LECTURA as u32, ..Peticion::default() };
        let c = self.llamar(&peticion, &[], None)?;
        let largo = (c.respuesta.valor as usize).min(c.resto.len());
        Ok(c.resto[..largo].to_vec())
    }

    pub fn cerrar_midi(&self, abierto: u32) -> Result<(), ErrorSonido> {
        let peticion = Peticion { operacion: operacion::CERRAR, id: abierto, ..Peticion::default() };
        self.llamar(&peticion, &[], None)?;
        Ok(())
    }

    /// Otra conexión que solo sirve para tocar: la de un programa cualquiera.
    pub fn conectar_para_tocar(&self) -> Result<Cliente, ErrorSonido> {
        let (nuestro, suyo) = Canal::crear()?;
        self.llamar(&Peticion { operacion: operacion::CONECTAR, valor: 1, ..Peticion::default() }, &[], Some(&suyo))?;
        Ok(Cliente::nuevo(nuestro))
    }

    /// Otra conexión con mando: es la de `sistema`.
    pub fn conectar_con_mando(&self) -> Result<Cliente, ErrorSonido> {
        let (nuestro, suyo) = Canal::crear()?;
        self.llamar(&Peticion { operacion: operacion::CONECTAR, valor: 2, ..Peticion::default() }, &[], Some(&suyo))?;
        Ok(Cliente::nuevo(nuestro))
    }

    /// Abre otra conexión con el servicio.
    pub fn conectar(&self) -> Result<Cliente, ErrorSonido> {
        let (nuestro, suyo) = Canal::crear()?;
        self.llamar(&Peticion { operacion: operacion::CONECTAR, ..Peticion::default() }, &[], Some(&suyo))?;
        Ok(Cliente::nuevo(nuestro))
    }
}

/// Un flujo de salida que es dueño de su conexión, para quien lo guarda. Al
/// soltarlo se cierran los dos.
#[derive(Debug)]
pub struct FlujoPropio {
    cliente: Cliente,
    id: u32,
    formato: FormatoPcm,
    bytes_bufer: u64,
    bytes_fragmento: u64,
}

impl FlujoPropio {
    pub fn abrir(cliente: Cliente, salida: u32, formato: FormatoPcm) -> Result<FlujoPropio, ErrorSonido> {
        let (id, bytes_bufer, bytes_fragmento) = {
            let mut f = cliente.abrir(salida, formato)?;
            f.cerrado = true;
            (f.id, f.bytes_bufer, f.bytes_fragmento)
        };
        Ok(FlujoPropio { cliente, id, formato, bytes_bufer, bytes_fragmento })
    }

    /// El flujo, para usarlo; soltar esta vista no lo cierra.
    pub fn flujo(&self) -> Flujo<'_> {
        Flujo {
            cliente: &self.cliente,
            id: self.id,
            formato: self.formato,
            bytes_bufer: self.bytes_bufer,
            bytes_fragmento: self.bytes_fragmento,
            cerrado: true,
        }
    }
}

impl Drop for FlujoPropio {
    fn drop(&mut self) {
        let peticion = Peticion { operacion: operacion::CERRAR, id: self.id, ..Peticion::default() };
        let _ = self.cliente.llamar(&peticion, &[], None);
    }
}

/// Un flujo de salida abierto. Al soltarlo se cierra.
#[derive(Debug)]
pub struct Flujo<'a> {
    cliente: &'a Cliente,
    pub id: u32,
    pub formato: FormatoPcm,
    /// Bytes del búfer circular del DMA.
    pub bytes_bufer: u64,
    pub bytes_fragmento: u64,
    cerrado: bool,
}

impl Flujo<'_> {
    /// El tamaño de su búfer en el servicio.
    pub fn bytes_bufer(&self) -> u64 {
        self.bytes_bufer
    }

    /// Escribe cuantas muestras quepan ahora (cuadros enteros); devuelve los
    /// bytes aceptados, que pueden ser 0 si el búfer está lleno.
    pub fn escribir(&self, muestras: &[u8]) -> Result<usize, ErrorSonido> {
        let cuadro = self.formato.bytes_cuadro();
        let largo = (muestras.len().min(MAX_BYTES_ESCRITURA) / cuadro) * cuadro;
        if largo == 0 {
            return Ok(0);
        }
        let peticion = Peticion { operacion: operacion::ESCRIBIR, id: self.id, ..Peticion::default() };
        let c = self.cliente.llamar(&peticion, &muestras[..largo], None)?;
        Ok(c.respuesta.valor as usize)
    }

    /// Escribe todo, esperando a que haya lugar, hasta el plazo.
    pub fn escribir_todo(&self, muestras: &[u8], plazo: Duracion) -> Result<(), ErrorSonido> {
        let limite = nv::tiempo::Instante::ahora().mas(plazo);
        let mut hecho = 0;
        while hecho < muestras.len() {
            let n = self.escribir(&muestras[hecho..])?;
            hecho += n;
            if n == 0 {
                if limite.vencido() {
                    return Err(ErrorSonido {
                        error: Error::PlazoVencido,
                        texto: alloc::format!("el búfer no se vació en {}: se escribieron {} de {} bytes", plazo, hecho, muestras.len()),
                    });
                }
                nv::hilo::dormir(Duracion::desde_ms(4));
            }
        }
        Ok(())
    }

    /// Fija el volumen propio del flujo (0..=100; 100 no atenúa).
    pub fn volumen(&self, volumen: u32) -> Result<u32, ErrorSonido> {
        let peticion = Peticion { operacion: operacion::VOLUMEN_FLUJO, id: self.id, valor: volumen, ..Peticion::default() };
        Ok(self.cliente.llamar(&peticion, &[], None)?.respuesta.valor)
    }

    /// Dónde va el flujo.
    pub fn posicion(&self) -> Result<PosicionFlujo, ErrorSonido> {
        let peticion = Peticion { operacion: operacion::POSICION, id: self.id, ..Peticion::default() };
        Ok(posicion_de(&self.cliente.llamar(&peticion, &[], None)?.respuesta))
    }

    /// Pide que el flujo suene hasta el final de lo aceptado, sin esperar.
    pub fn pedir_vaciado(&self) -> Result<PosicionFlujo, ErrorSonido> {
        let peticion = Peticion { operacion: operacion::VACIAR, id: self.id, ..Peticion::default() };
        Ok(posicion_de(&self.cliente.llamar(&peticion, &[], None)?.respuesta))
    }

    /// Pide que el flujo suene hasta el final de lo aceptado y espera a que
    /// termine (hasta el plazo).
    pub fn vaciar(&self, plazo: Duracion) -> Result<PosicionFlujo, ErrorSonido> {
        let limite = nv::tiempo::Instante::ahora().mas(plazo);
        let peticion = Peticion { operacion: operacion::VACIAR, id: self.id, ..Peticion::default() };
        loop {
            let p = posicion_de(&self.cliente.llamar(&peticion, &[], None)?.respuesta);
            if p.terminado() {
                return Ok(p);
            }
            if limite.vencido() {
                return Err(ErrorSonido {
                    error: Error::PlazoVencido,
                    texto: alloc::format!(
                        "el flujo no terminó en {}: reproducidos {} de {} bytes aceptados, estado {:#x}",
                        plazo,
                        p.reproducidos,
                        p.aceptados,
                        p.estado
                    ),
                });
            }
            nv::hilo::dormir(Duracion::desde_ms(5));
        }
    }

    /// Cierra el flujo y devuelve el error si lo hubo.
    pub fn cerrar(mut self) -> Result<(), ErrorSonido> {
        self.cerrado = true;
        let peticion = Peticion { operacion: operacion::CERRAR, id: self.id, ..Peticion::default() };
        self.cliente.llamar(&peticion, &[], None)?;
        Ok(())
    }
}

impl Drop for Flujo<'_> {
    fn drop(&mut self) {
        if !self.cerrado {
            let peticion = Peticion { operacion: operacion::CERRAR, id: self.id, ..Peticion::default() };
            let _ = self.cliente.llamar(&peticion, &[], None);
        }
    }
}

/// Un flujo de captura abierto. Al soltarlo se cierra.
#[derive(Debug)]
pub struct Captura<'a> {
    cliente: &'a Cliente,
    pub id: u32,
    pub formato: FormatoPcm,
    /// Bytes que el servicio guarda como máximo sin leer.
    pub bytes_bufer: u64,
    cerrado: bool,
}

/// Lo que trajo una lectura.
#[derive(Clone, Debug, Default)]
pub struct Lectura {
    pub muestras: Vec<u8>,
    /// Bytes capturados desde que se abrió.
    pub capturados: u64,
    /// Bytes que se perdieron porque no se leyeron a tiempo.
    pub perdidos: u64,
}

impl Captura<'_> {
    /// Lo que haya capturado hasta ahora (puede venir vacío).
    pub fn leer(&self) -> Result<Lectura, ErrorSonido> {
        let peticion = Peticion { operacion: operacion::LEER, id: self.id, valor: MAX_BYTES_LECTURA as u32, ..Peticion::default() };
        let c = self.cliente.llamar(&peticion, &[], None)?;
        let largo = (c.respuesta.valor as usize).min(c.resto.len());
        Ok(Lectura { muestras: c.resto[..largo].to_vec(), capturados: c.respuesta.b, perdidos: c.respuesta.c })
    }

    /// Cierra el flujo y devuelve el error si lo hubo.
    pub fn cerrar(mut self) -> Result<(), ErrorSonido> {
        self.cerrado = true;
        let peticion = Peticion { operacion: operacion::CERRAR, id: self.id, ..Peticion::default() };
        self.cliente.llamar(&peticion, &[], None)?;
        Ok(())
    }
}

impl Drop for Captura<'_> {
    fn drop(&mut self) {
        if !self.cerrado {
            let peticion = Peticion { operacion: operacion::CERRAR, id: self.id, ..Peticion::default() };
            let _ = self.cliente.llamar(&peticion, &[], None);
        }
    }
}

fn posicion_de(r: &Respuesta) -> PosicionFlujo {
    PosicionFlujo { reproducidos: r.a, aceptados: r.b, vacios: r.c, estado: r.valor, libres: r.total }
}

// --- Tonos ----------------------------------------------------------------------------------

/// Seno de 0 a 360 grados (en décimas de grado: 0..3600), de -1000 a 1000,
/// por la aproximación de Bhaskara I.
fn seno_milesimas(decimas: u32) -> i32 {
    let d = decimas % 3600;
    let (x, signo) = if d < 1800 { (d as i64, 1) } else { ((d - 1800) as i64, -1) };
    let p = x * (1800 - x);
    // sin(x) ≈ 4 x (180 - x) / (40500 - x (180 - x)) con x en grados; aquí en décimas.
    let valor = 4 * p * 1000 / (4_050_000 - p);
    (valor * signo) as i32
}

/// Genera `cuadros` cuadros de un tono senoidal, con la amplitud dada en
/// milésimas de la escala completa, en el formato indicado.
pub fn tono(formato: FormatoPcm, hz: u32, cuadros: usize, amplitud_milesimas: u32) -> Vec<u8> {
    let mut datos = Vec::with_capacity(cuadros * formato.bytes_cuadro());
    // Fase en décimas de grado con 16 bits fraccionarios, para que la frecuencia no se desvíe.
    let paso = (u64::from(hz) * 3600 << 16) / u64::from(formato.frecuencia.max(1));
    let mut fase: u64 = 0;
    for _ in 0..cuadros {
        let s = i64::from(seno_milesimas(((fase >> 16) % 3600) as u32)) * i64::from(amplitud_milesimas) / 1000;
        for _ in 0..formato.canales {
            match formato.bits {
                8 => datos.push((s * 127 / 1000 + 128) as u8),
                16 => datos.extend_from_slice(&((s * 32767 / 1000) as i16).to_le_bytes()),
                _ => datos.extend_from_slice(&((s * 2_147_483_647 / 1000) as i32).to_le_bytes()),
            }
        }
        fase += paso;
    }
    datos
}

/// Copia `texto` en un campo fijo (reexportado para el servicio).
pub fn poner_texto(campo: &mut [u8], texto: &str) {
    fijar_texto(campo, texto);
}
