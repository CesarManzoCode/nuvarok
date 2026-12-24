//! Clase RNDIS: la red del celular por USB («conexión compartida por USB»),
//! como la entrega Android (Samsung `04e8:6864`). Hecha contra la
//! especificación MS-RNDIS (Remote NDIS sobre USB) y la de CDC; sin código de
//! otro sistema ([D-011]).
//!
//! # Qué reconoce
//! Una interfaz de control `0xE0/0x01/0x03` (controlador inalámbrico, RNDIS) o
//! `0x02/0x02/0xFF` (CDC ACM con protocolo propio, el RNDIS de Windows) con un
//! endpoint de interrupción de entrada, y su interfaz de datos CDC (la que dice
//! el descriptor funcional «Union» o, si no hay, la siguiente), con un endpoint
//! bulk de entrada y otro de salida (en la configuración alterna 0 o, si ahí no
//! están, en la primera que los traiga). Un reclamo lleva las dos interfaces.
//! La configuración que se usa es la primera donde alguna clase reclama algo
//! (la elige el controlador, `asignar_clases`).
//!
//! # Cómo habla
//! - **Mensajes de control** (`SEND_ENCAPSULATED_COMMAND` y
//!   `GET_ENCAPSULATED_RESPONSE` por el endpoint 0). Cada orden se manda y la
//!   respuesta se pide cuando el aparato avisa con `RESPONSE_AVAILABLE` por el
//!   endpoint de interrupción. El aviso viene en una de dos formas: la de
//!   MS-RNDIS (8 bytes: un 1 de 32 bits y un reservado), que es la que manda
//!   Android, o la de CDC (`0xA1 0x01 …`). Si no llega en 300 ms se pregunta
//!   de todos modos (cada 300 ms, hasta 5 s); un `STALL` a esa pregunta es
//!   «todavía no hay respuesta» (así contesta Android). El manejador nunca
//!   espera una respuesta: avanza por pasos desde `completada` y `tic`.
//! - **Secuencia al arrancar:** `INITIALIZE`, `QUERY` de la MAC (la permanente;
//!   si no la da, la actual), del MTU (`OID_GEN_MAXIMUM_FRAME_SIZE`), del
//!   estado del enlace (`OID_GEN_MEDIA_CONNECT_STATUS`) y de la velocidad
//!   (`OID_GEN_LINK_SPEED`), `SET` del filtro de paquetes (directos,
//!   difusión y toda multidifusión). Lo que el aparato no contesta entre el
//!   MTU, el enlace y la velocidad se anota y se sigue con valores por omisión
//!   (1500, con enlace, velocidad desconocida); sin MAC o sin el filtro la
//!   interfaz no arranca. Si el aparato dice que su tamaño máximo de mensaje no
//!   alcanza para una trama del MTU, el MTU se baja hasta que quepa.
//! - **Mantenimiento:** responde el `KEEPALIVE` del aparato y manda el suyo cada
//!   5 s; tres sin respuesta seguidas, o un `INITIALIZE` sin respuesta, o cinco
//!   errores seguidos de recepción, hacen un `RESET` y se repite la secuencia
//!   (hasta 3 reinicios).
//! - **Rendirse y volver:** si agota los reinicios, o algo que la secuencia
//!   necesita falla, manda `HALT`, deja la interfaz sin enlace con el motivo en
//!   el registro y a los 5 s empieza otra vez desde `INITIALIZE` (hasta 5
//!   veces). Desconectar o cambiar la función del celular siempre empieza de
//!   nuevo: es otro aparato para el controlador.
//! - **Enlace:** `INDICATE_STATUS` (`NDIS_STATUS_MEDIA_CONNECT` o
//!   `…_DISCONNECT`), por el endpoint 0 o por el bulk. Sin enlace se vuelve a
//!   consultar cada 2 s, y si la caída salió de una consulta (no de un aviso),
//!   una trama que llega la da por terminada.
//! - **Errores de transferencia:** un bulk con `STALL` se destraba con
//!   `CLEAR_FEATURE(ENDPOINT_HALT)`.
//! - **Tramas:** cada trama Ethernet sale en un `RNDIS_PACKET_MSG` por el
//!   bulk de salida (si el mensaje es múltiplo del paquete máximo se le agrega
//!   un byte cero, que el mensaje no cuenta, para que el aparato lo dé por
//!   terminado) y llegan por el bulk de entrada, donde una transferencia puede
//!   traer varios mensajes seguidos.
//!
//! # Con el servicio `red`
//! Al terminar la secuencia la interfaz se registra en `red` como interfaz
//! externa (`rndis`, `rndis0`…) con la MAC y el MTU del aparato; el canal de
//! tramas que da `red` se observa en el puerto del servicio (`observar`) y
//! cada trama que `red` quiere sacar se manda por el bulk de salida. El enlace
//! que dice el aparato se informa a `red`. Si el servicio no recibió el canal
//! `red`, la interfaz se anota en el registro (MAC, MTU, enlace) y no se
//! registra. Si `red` rechaza el registro (por ejemplo, la MAC de la interfaz
//! anterior aún no se retira) se reintenta cada 500 ms, hasta 10 veces.
//!
//! # Lo que se puede mirar
//! `detalle` (operación `DETALLE` del servicio) da el paso, lo que dijo el
//! aparato, los contadores y la bitácora de los mensajes RNDIS de ida y vuelta
//! con sus códigos.
//!
//! # Desconexión
//! `desconectado` suelta el canal de tramas: `red` ve el par cerrado y quita la
//! interfaz con su dirección y sus rutas.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use biblioteca::tiempo::{Duracion, Instante};
use biblioteca::Error;
use red::cliente::texto_mac;
use red::trama::Mac;
use red::{Cliente, ErrorRed, InterfazExterna};

use super::{Clase, Completada, ContextoClase, InfoDispositivo, Manejador, Reclamo};
use crate::descriptores::{ConfiguracionUsb, InterfazUsb, SolicitudControl, TipoTransferencia, solicitud, tipo_solicitud};
use crate::error::{ErrorUsb, R};
use crate::xhci::regs::{codigo, nombre_codigo};

// --- Lo que dice la especificación ---------------------------------------------------------------

/// Tipos de mensaje RNDIS.
pub mod mensaje {
    pub const PAQUETE: u32 = 0x0000_0001;
    pub const INICIALIZAR: u32 = 0x0000_0002;
    pub const DETENER: u32 = 0x0000_0003;
    pub const CONSULTA: u32 = 0x0000_0004;
    pub const FIJAR: u32 = 0x0000_0005;
    pub const REINICIO: u32 = 0x0000_0006;
    pub const INDICAR_ESTADO: u32 = 0x0000_0007;
    pub const KEEPALIVE: u32 = 0x0000_0008;
    /// Las respuestas llevan este bit.
    pub const COMPLETADO: u32 = 0x8000_0000;
    pub const INICIALIZAR_COMPLETADO: u32 = INICIALIZAR | COMPLETADO;
    pub const CONSULTA_COMPLETADA: u32 = CONSULTA | COMPLETADO;
    pub const FIJAR_COMPLETADO: u32 = FIJAR | COMPLETADO;
    pub const REINICIO_COMPLETADO: u32 = REINICIO | COMPLETADO;
    pub const KEEPALIVE_COMPLETADO: u32 = KEEPALIVE | COMPLETADO;

    pub fn conocido(tipo: u32) -> bool {
        matches!(
            tipo,
            PAQUETE
                | INICIALIZAR
                | DETENER
                | CONSULTA
                | FIJAR
                | REINICIO
                | INDICAR_ESTADO
                | KEEPALIVE
                | INICIALIZAR_COMPLETADO
                | CONSULTA_COMPLETADA
                | FIJAR_COMPLETADO
                | REINICIO_COMPLETADO
                | KEEPALIVE_COMPLETADO
        )
    }
}

/// Identificadores de objeto (OID) que se usan.
pub mod oid {
    pub const MAXIMO_TRAMA: u32 = 0x0001_0106;
    pub const VELOCIDAD_ENLACE: u32 = 0x0001_0107;
    pub const FILTRO_PAQUETES: u32 = 0x0001_010e;
    pub const ESTADO_ENLACE: u32 = 0x0001_0114;
    pub const MAC_PERMANENTE: u32 = 0x0101_0101;
    pub const MAC_ACTUAL: u32 = 0x0101_0102;
}

/// Estados que trae `INDICATE_STATUS`.
pub mod estado_ndis {
    pub const MEDIO_CONECTADO: u32 = 0x4001_000b;
    pub const MEDIO_DESCONECTADO: u32 = 0x4001_000c;
}

/// Bits del filtro de paquetes (`OID_GEN_CURRENT_PACKET_FILTER`).
pub mod filtro {
    pub const DIRECTOS: u32 = 0x01;
    pub const TODA_MULTIDIFUSION: u32 = 0x04;
    pub const DIFUSION: u32 = 0x08;
}

/// Solicitudes de clase de CDC para los mensajes encapsulados.
mod solicitud_cdc {
    pub const ENVIAR_ORDEN: u8 = 0x00;
    pub const OBTENER_RESPUESTA: u8 = 0x01;
}

/// Notificaciones CDC por el endpoint de interrupción.
mod notificacion {
    pub const CONEXION_DE_RED: u8 = 0x00;
    pub const RESPUESTA_DISPONIBLE: u8 = 0x01;
    pub const CAMBIO_DE_VELOCIDAD: u8 = 0x2a;
}

/// Primer campo del aviso `RESPONSE_AVAILABLE` en la forma de MS-RNDIS.
const AVISO_RNDIS_RESPUESTA: u32 = 1;
/// `bmRequestType` con que empieza una notificación en la forma de CDC.
const AVISO_CDC: u8 = 0xa1;

/// Éxito de una orden RNDIS.
const ESTADO_EXITO: u32 = 0;
/// Tipo de descriptor funcional de CDC y su subtipo «Union».
const DESCRIPTOR_CDC: u8 = 0x24;
const SUBTIPO_UNION: u8 = 0x06;

/// Interfaz de datos de CDC.
const CLASE_DATOS_CDC: u8 = 0x0a;

// --- Parámetros ----------------------------------------------------------------------------------

/// Lo más grande que se pide por `GET_ENCAPSULATED_RESPONSE` (la especificación
/// exige al menos 1025).
const TAM_CONTROL: usize = 1025;
/// Lo que se le dice al aparato que el anfitrión acepta en un mensaje.
const TAM_MAX_TRANSFERENCIA: u32 = 16384;
/// El búfer de cada transferencia de entrada por el bulk (más que lo anunciado).
const TAM_RECEPCION: usize = 32768;
/// Transferencias de entrada armadas a la vez.
const RECEPCIONES: usize = 4;
/// Cuánto se espera la respuesta de una orden antes de darla por perdida.
const PLAZO_ORDEN: Duracion = Duracion::desde_ms(5000);
/// Cada cuánto se pregunta por una respuesta cuyo aviso no llegó.
const SONDEO: Duracion = Duracion::desde_ms(300);
/// Cada cuánto se manda un `KEEPALIVE`.
const PERIODO_KEEPALIVE: Duracion = Duracion::desde_ms(5000);
/// Intentos de registro en `red`, y su separación.
const MAX_INTENTOS_REGISTRO: u32 = 10;
const ESPERA_REGISTRO: Duracion = Duracion::desde_ms(500);
/// `KEEPALIVE` sin respuesta seguidos tras los que se reinicia.
const MAX_KEEPALIVE_PERDIDOS: u32 = 3;
/// Errores de recepción seguidos tras los que se reinicia.
const MAX_ERRORES_RX_SEGUIDOS: u32 = 5;
/// Reinicios (`RESET`) que se intentan antes de rendirse.
const MAX_REINICIOS: u32 = 3;
/// Transferencias de salida en vuelo a la vez, y tramas esperando turno.
const MAX_EN_VUELO: usize = 8;
const MAX_COLA_TX: usize = 128;
/// Tramas recibidas que esperan lugar en el canal de `red` cuando está lleno, y
/// cada cuánto se vuelve a probar.
const MAX_COLA_RX: usize = 4096;
const ESPERA_RX: Duracion = Duracion::desde_ms(1);
/// Tramas que se leen del canal de `red` por aviso.
const MAX_LECTURAS_POR_AVISO: usize = 64;
/// Lo que un mensaje de paquete agrega a la carga: su cabecera y la de Ethernet.
const SOBRECARGA_TRAMA: usize = 44 + 14;
/// Lo más largo que se acepta de una trama Ethernet (con etiqueta VLAN).
const MAX_TRAMA: usize = 1522;
/// Errores que se anotan antes de callar.
const MAX_ERRORES_ANOTADOS: u32 = 5;
/// Cada cuánto se consulta el enlace mientras no lo hay.
const PERIODO_SIN_ENLACE: Duracion = Duracion::desde_ms(2000);
/// Tras rendirse: cuánto se espera para empezar otra vez, y cuántas veces.
const ESPERA_VUELTA: Duracion = Duracion::desde_ms(5000);
const MAX_VUELTAS: u32 = 5;
/// Líneas de la bitácora: las primeras (el arranque) y las últimas.
const BITACORA_PRIMERAS: usize = 60;
const BITACORA_ULTIMAS: usize = 60;
/// Tramas de cada sentido que se anotan en la bitácora.
const TRAMAS_EN_BITACORA: u64 = 6;
/// Nombre que se pide a `red`.
const NOMBRE_INTERFAZ: &str = "rndis";

// --- Servicio `red` ------------------------------------------------------------------------------

/// La conexión con el servicio `red`, si el mensaje inicial la trajo.
static RED: Mutex<Option<Cliente>> = Mutex::new(None);

/// Deja la conexión con `red` que usan las interfaces RNDIS para registrarse.
pub fn fijar_red(cliente: Cliente) {
    *RED.tomar() = Some(cliente);
}

// --- Mensajes ------------------------------------------------------------------------------------

fn leer32(b: &[u8], posicion: usize) -> Option<u32> {
    let s = b.get(posicion..posicion + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn poner32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn con_cabecera(tipo: u32, largo: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(largo);
    poner32(&mut v, tipo);
    poner32(&mut v, largo as u32);
    v
}

/// `REMOTE_NDIS_INITIALIZE_MSG`.
pub fn mensaje_inicializar(id: u32, max_transferencia: u32) -> Vec<u8> {
    let mut v = con_cabecera(mensaje::INICIALIZAR, 24);
    poner32(&mut v, id);
    poner32(&mut v, 1); // versión mayor
    poner32(&mut v, 0); // versión menor
    poner32(&mut v, max_transferencia);
    v
}

/// `REMOTE_NDIS_QUERY_MSG` sin datos de entrada.
pub fn mensaje_consulta(id: u32, oid: u32) -> Vec<u8> {
    let mut v = con_cabecera(mensaje::CONSULTA, 28);
    poner32(&mut v, id);
    poner32(&mut v, oid);
    poner32(&mut v, 0); // largo de los datos
    poner32(&mut v, 20); // dónde empezarían, contado desde el identificador
    poner32(&mut v, 0); // DeviceVcHandle
    v
}

/// `REMOTE_NDIS_SET_MSG`.
pub fn mensaje_fijar(id: u32, oid: u32, valor: &[u8]) -> Vec<u8> {
    let mut v = con_cabecera(mensaje::FIJAR, 28 + valor.len());
    poner32(&mut v, id);
    poner32(&mut v, oid);
    poner32(&mut v, valor.len() as u32);
    poner32(&mut v, 20);
    poner32(&mut v, 0);
    v.extend_from_slice(valor);
    v
}

/// `REMOTE_NDIS_KEEPALIVE_MSG`.
pub fn mensaje_keepalive(id: u32) -> Vec<u8> {
    let mut v = con_cabecera(mensaje::KEEPALIVE, 12);
    poner32(&mut v, id);
    v
}

/// `REMOTE_NDIS_KEEPALIVE_CMPLT`.
pub fn mensaje_keepalive_completado(id: u32) -> Vec<u8> {
    let mut v = con_cabecera(mensaje::KEEPALIVE_COMPLETADO, 16);
    poner32(&mut v, id);
    poner32(&mut v, ESTADO_EXITO);
    v
}

/// `REMOTE_NDIS_HALT_MSG`: el aparato deja de enviar y olvida la sesión.
pub fn mensaje_detener(id: u32) -> Vec<u8> {
    let mut v = con_cabecera(mensaje::DETENER, 12);
    poner32(&mut v, id);
    v
}

/// `REMOTE_NDIS_RESET_MSG`.
pub fn mensaje_reinicio() -> Vec<u8> {
    let mut v = con_cabecera(mensaje::REINICIO, 12);
    poner32(&mut v, 0);
    v
}

/// `REMOTE_NDIS_PACKET_MSG` con una trama Ethernet y sin datos fuera de banda.
/// Si el largo es múltiplo de `paquete_maximo` se agrega un byte cero que el
/// campo de largo no cuenta.
pub fn mensaje_paquete(trama: &[u8], paquete_maximo: usize) -> Vec<u8> {
    let mut v = con_cabecera(mensaje::PAQUETE, 44 + trama.len());
    poner32(&mut v, 36); // la trama empieza 36 bytes después de este campo
    poner32(&mut v, trama.len() as u32);
    for _ in 0..7 {
        poner32(&mut v, 0); // fuera de banda, información por paquete, VC, reservado
    }
    v.extend_from_slice(trama);
    if paquete_maximo > 0 && v.len() % paquete_maximo == 0 {
        v.push(0);
    }
    v
}

/// El tipo y el largo que declara un mensaje, si hay cabecera.
pub fn cabecera_de(b: &[u8]) -> Option<(u32, usize)> {
    Some((leer32(b, 0)?, leer32(b, 4)? as usize))
}

/// Lo que trae `REMOTE_NDIS_INITIALIZE_CMPLT`.
#[derive(Clone, Copy, Debug, Default)]
pub struct RespuestaInicio {
    pub estado: u32,
    pub version_mayor: u32,
    pub version_menor: u32,
    pub banderas: u32,
    pub medio: u32,
    pub max_paquetes: u32,
    pub max_transferencia: u32,
    pub alineacion: u32,
}

pub fn leer_inicio(b: &[u8]) -> Option<RespuestaInicio> {
    Some(RespuestaInicio {
        estado: leer32(b, 12)?,
        version_mayor: leer32(b, 16)?,
        version_menor: leer32(b, 20)?,
        banderas: leer32(b, 24)?,
        medio: leer32(b, 28)?,
        max_paquetes: leer32(b, 32)?,
        max_transferencia: leer32(b, 36)?,
        alineacion: leer32(b, 40)?,
    })
}

/// De `REMOTE_NDIS_QUERY_CMPLT`: el estado y los datos.
pub fn leer_consulta(b: &[u8]) -> Result<(u32, Vec<u8>), String> {
    let estado = leer32(b, 12).ok_or_else(|| String::from("respuesta de consulta con menos de 16 bytes"))?;
    if estado != ESTADO_EXITO {
        return Ok((estado, Vec::new()));
    }
    let largo = leer32(b, 16).ok_or_else(|| String::from("respuesta de consulta sin largo de datos"))? as usize;
    let desde = leer32(b, 20).ok_or_else(|| String::from("respuesta de consulta sin desplazamiento de datos"))? as usize;
    let inicio = 8usize.saturating_add(desde);
    let datos = b
        .get(inicio..inicio.saturating_add(largo))
        .ok_or_else(|| format!("los datos de la consulta ({} bytes desde {}) no caben en el mensaje de {} bytes", largo, inicio, b.len()))?;
    Ok((estado, datos.to_vec()))
}

/// Qué trae un `REMOTE_NDIS_PACKET_MSG`: la trama, si está bien formado.
pub fn leer_paquete(b: &[u8]) -> Result<&[u8], String> {
    let desde = leer32(b, 8).ok_or_else(|| String::from("mensaje de paquete sin desplazamiento"))? as usize;
    let largo = leer32(b, 12).ok_or_else(|| String::from("mensaje de paquete sin largo"))? as usize;
    let inicio = 8usize.saturating_add(desde);
    b.get(inicio..inicio.saturating_add(largo))
        .ok_or_else(|| format!("la trama ({} bytes desde {}) no cabe en el mensaje de {} bytes", largo, inicio, b.len()))
}

/// Nombre de un tipo de mensaje, para la bitácora.
fn nombre_mensaje(tipo: u32) -> &'static str {
    match tipo {
        mensaje::PAQUETE => "PACKET",
        mensaje::INICIALIZAR => "INITIALIZE",
        mensaje::DETENER => "HALT",
        mensaje::CONSULTA => "QUERY",
        mensaje::FIJAR => "SET",
        mensaje::REINICIO => "RESET",
        mensaje::INDICAR_ESTADO => "INDICATE_STATUS",
        mensaje::KEEPALIVE => "KEEPALIVE",
        mensaje::INICIALIZAR_COMPLETADO => "INITIALIZE_CMPLT",
        mensaje::CONSULTA_COMPLETADA => "QUERY_CMPLT",
        mensaje::FIJAR_COMPLETADO => "SET_CMPLT",
        mensaje::REINICIO_COMPLETADO => "RESET_CMPLT",
        mensaje::KEEPALIVE_COMPLETADO => "KEEPALIVE_CMPLT",
        _ => "desconocido",
    }
}

/// Una línea de la bitácora con lo que dice un mensaje de control.
fn describir_mensaje(b: &[u8]) -> String {
    let Some((tipo, largo)) = cabecera_de(b) else { return format!("{} bytes sin cabecera: {:02x?}", b.len(), b) };
    let c = |p| leer32(b, p).unwrap_or(0);
    let extra = match tipo {
        mensaje::INICIALIZAR => format!("id {}, versión {}.{}, acepta {} bytes", c(8), c(12), c(16), c(20)),
        mensaje::CONSULTA => format!("id {}, OID {:#010x}", c(8), c(12)),
        mensaje::FIJAR => format!("id {}, OID {:#010x}, valor {:#x}", c(8), c(12), c(28)),
        mensaje::KEEPALIVE | mensaje::DETENER => format!("id {}", c(8)),
        mensaje::INDICAR_ESTADO => format!("estado {:#010x}", c(8)),
        mensaje::REINICIO_COMPLETADO => format!("estado {:#010x}, direccionamiento reiniciado {}", c(8), c(12)),
        mensaje::CONSULTA_COMPLETADA => {
            let datos = leer_consulta(b).map(|(_, d)| d).unwrap_or_default();
            format!("id {}, estado {:#010x}, {} bytes: {:02x?}", c(8), c(12), datos.len(), &datos[..datos.len().min(16)])
        }
        mensaje::INICIALIZAR_COMPLETADO | mensaje::FIJAR_COMPLETADO | mensaje::KEEPALIVE_COMPLETADO => {
            format!("id {}, estado {:#010x}", c(8), c(12))
        }
        _ => String::new(),
    };
    format!("{} ({:#010x}, {} bytes) {}", nombre_mensaje(tipo), tipo, largo, extra)
}

fn mbps(velocidad_100bps: u32) -> u16 {
    (velocidad_100bps / 10_000).min(u32::from(u16::MAX)) as u16
}

// --- La clase ------------------------------------------------------------------------------------

/// La clase: reconoce la función RNDIS de un aparato.
pub struct ClaseRndis;

fn es_control_rndis(i: &InterfazUsb) -> bool {
    matches!((i.clase, i.subclase, i.protocolo), (0xe0, 0x01, 0x03) | (0x02, 0x02, 0xff))
}

fn endpoints_bulk(i: &InterfazUsb) -> (Option<u8>, Option<u8>) {
    let entrada = i.endpoints.iter().find(|e| e.es_entrada() && e.tipo() == TipoTransferencia::Bulk).map(|e| e.direccion);
    let salida = i.endpoints.iter().find(|e| !e.es_entrada() && e.tipo() == TipoTransferencia::Bulk).map(|e| e.direccion);
    (entrada, salida)
}

/// La interfaz de datos de una función RNDIS: `(número, alterna)`.
fn interfaz_de_datos(configuracion: &ConfiguracionUsb, control: &InterfazUsb) -> Option<(u8, u8)> {
    let mut candidatas: Vec<u8> = Vec::new();
    for extra in &control.extras {
        if extra.len() >= 5 && extra[1] == DESCRIPTOR_CDC && extra[2] == SUBTIPO_UNION {
            candidatas.push(extra[4]);
        }
    }
    candidatas.push(control.numero.wrapping_add(1));
    // Primero la de clase «datos CDC»; si ninguna lo es, la primera que tenga los dos bulk.
    for exigir_clase in [true, false] {
        for &n in &candidatas {
            if n == control.numero {
                continue;
            }
            let mut alternas: Vec<&InterfazUsb> = configuracion.interfaces.iter().filter(|i| i.numero == n).collect();
            alternas.sort_by_key(|i| i.alterna);
            if exigir_clase && alternas.first().is_none_or(|i| i.clase != CLASE_DATOS_CDC) {
                continue;
            }
            for i in alternas {
                if let (Some(_), Some(_)) = endpoints_bulk(i) {
                    return Some((n, i.alterna));
                }
            }
        }
    }
    None
}

impl Clase for ClaseRndis {
    fn nombre(&self) -> &'static str {
        "rndis"
    }

    fn reconocer(&self, _aparato: &InfoDispositivo, configuracion: &ConfiguracionUsb) -> Vec<Reclamo> {
        let mut reclamos = Vec::new();
        for control in configuracion.principales() {
            if !es_control_rndis(control) || control.interrupcion_entrada().is_none() {
                continue;
            }
            if let Some(datos) = interfaz_de_datos(configuracion, control) {
                reclamos.push(Reclamo { interfaces: vec![(control.numero, 0), datos] });
            }
        }
        reclamos
    }

    fn crear(&self, _aparato: &InfoDispositivo, configuracion: &ConfiguracionUsb, reclamo: &Reclamo) -> R<Box<dyn Manejador>> {
        let (&(n_control, a_control), &(n_datos, a_datos)) = match (reclamo.interfaces.first(), reclamo.interfaces.get(1)) {
            (Some(c), Some(d)) => (c, d),
            _ => return Err(ErrorUsb::descriptor("el reclamo RNDIS no trae las dos interfaces")),
        };
        let control = configuracion
            .interfaz(n_control, a_control)
            .ok_or_else(|| ErrorUsb::descriptor(format!("la interfaz de control {} no está en la configuración", n_control)))?;
        let datos = configuracion
            .interfaz(n_datos, a_datos)
            .ok_or_else(|| ErrorUsb::descriptor(format!("la interfaz de datos {} no está en la configuración", n_datos)))?;
        let notificaciones = control
            .interrupcion_entrada()
            .ok_or_else(|| ErrorUsb::descriptor(format!("la interfaz de control RNDIS {} no tiene endpoint de interrupción", n_control)))?;
        let (entrada, salida) = endpoints_bulk(datos);
        let entrada = entrada.ok_or_else(|| ErrorUsb::descriptor(format!("la interfaz de datos {} no tiene bulk de entrada", n_datos)))?;
        let salida = salida.ok_or_else(|| ErrorUsb::descriptor(format!("la interfaz de datos {} no tiene bulk de salida", n_datos)))?;
        let paquete_salida = datos.endpoints.iter().find(|e| e.direccion == salida).map_or(512, |e| usize::from(e.tamano_paquete()));
        Ok(Box::new(Rndis::nuevo(
            n_control,
            n_datos,
            notificaciones.direccion,
            usize::from(notificaciones.tamano_paquete()).max(8),
            entrada,
            salida,
            paquete_salida,
        )))
    }
}

// --- El manejador --------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Paso {
    /// Esperando `INITIALIZE_CMPLT`.
    Inicializando,
    ConsultandoMac,
    ConsultandoMtu,
    ConsultandoEnlace,
    ConsultandoVelocidad,
    /// Esperando `SET_CMPLT` del filtro de paquetes.
    FijandoFiltro,
    /// En marcha.
    Activo,
    /// Esperando `RESET_CMPLT`.
    Reiniciando,
    /// Se rindió; el motivo está en el registro.
    Fallido,
}

/// La orden de control que espera respuesta.
struct Pendiente {
    /// Tipo de la respuesta que se espera.
    esperada: u32,
    /// Identificador de la orden (0 si no lleva, como el `RESET`).
    id: u32,
    desde: Instante,
    sondeo: Instante,
}

/// Contadores de la interfaz.
#[derive(Default)]
struct Cuentas {
    rx_tramas: u64,
    tx_tramas: u64,
    rx_bytes: u64,
    tx_bytes: u64,
    rx_descartadas: u64,
    tx_descartadas: u64,
    rx_errores: u32,
    tx_errores: u32,
    mensajes_malos: u32,
    avisos_rndis: u64,
    avisos_cdc: u64,
    ordenes: u64,
    respuestas: u64,
    /// Preguntas por una respuesta que aún no estaba.
    sin_respuesta: u64,
    keepalives: u64,
    keepalives_del_aparato: u64,
}

pub struct Rndis {
    interfaz_control: u8,
    interfaz_datos: u8,
    ep_notificacion: u8,
    largo_notificacion: usize,
    ep_entrada: u8,
    ep_salida: u8,
    paquete_salida: usize,

    paso: Paso,
    pendiente: Option<Pendiente>,
    siguiente_id: u32,
    activado: bool,
    reinicios: u32,
    probo_mac_actual: bool,

    // Lo que dice el aparato.
    inicio: RespuestaInicio,
    mac: Mac,
    mtu: u16,
    enlace: bool,
    velocidad: u16,

    proximo_keepalive: Instante,
    keepalive_perdidos: u32,

    // Con `red`.
    interfaz_red: Option<InterfazExterna>,
    clave_canal: Option<u64>,
    intentos_registro: u32,
    proximo_registro: Option<Instante>,
    sin_red_anotado: bool,

    // Tramas.
    cola_tx: VecDeque<Vec<u8>>,
    /// Lo que no cupo en el canal de `red`, en orden, y cuándo se reintenta
    /// (`Some` mientras haya algo).
    cola_rx: VecDeque<Vec<u8>>,
    reintento_rx: Option<Instante>,
    en_vuelo: usize,
    siguiente_id_tx: u64,
    errores_rx_seguidos: u32,
    rx_armado: bool,
    cuentas: Cuentas,

    /// La caída del enlace la dijo un aviso del aparato (no una consulta).
    caida_avisada: bool,
    /// Tras rendirse: cuándo empezar otra vez y cuántas veces ya se hizo.
    proxima_vuelta: Option<Instante>,
    vueltas: u32,
    ultimo_fallo: Option<String>,

    nacimiento: Instante,
    primeras: Vec<String>,
    ultimas: VecDeque<String>,
}

impl Rndis {
    fn nuevo(
        interfaz_control: u8,
        interfaz_datos: u8,
        ep_notificacion: u8,
        largo_notificacion: usize,
        ep_entrada: u8,
        ep_salida: u8,
        paquete_salida: usize,
    ) -> Rndis {
        Rndis {
            interfaz_control,
            interfaz_datos,
            ep_notificacion,
            largo_notificacion,
            ep_entrada,
            ep_salida,
            paquete_salida,
            paso: Paso::Inicializando,
            pendiente: None,
            siguiente_id: 1,
            activado: false,
            reinicios: 0,
            probo_mac_actual: false,
            inicio: RespuestaInicio::default(),
            mac: [0; 6],
            mtu: 1500,
            enlace: false,
            velocidad: 0,
            proximo_keepalive: Instante::INFINITO,
            keepalive_perdidos: 0,
            interfaz_red: None,
            clave_canal: None,
            intentos_registro: 0,
            proximo_registro: None,
            sin_red_anotado: false,
            cola_tx: VecDeque::new(),
            cola_rx: VecDeque::new(),
            reintento_rx: None,
            en_vuelo: 0,
            siguiente_id_tx: 1,
            errores_rx_seguidos: 0,
            rx_armado: false,
            cuentas: Cuentas::default(),
            caida_avisada: false,
            proxima_vuelta: None,
            vueltas: 0,
            ultimo_fallo: None,
            nacimiento: Instante::ahora(),
            primeras: Vec::new(),
            ultimas: VecDeque::new(),
        }
    }

    fn nuevo_id(&mut self) -> u32 {
        let id = self.siguiente_id;
        self.siguiente_id = if id == u32::MAX { 1 } else { id + 1 };
        id
    }

    fn prefijo(ctx: &dyn ContextoClase) -> String {
        let a = ctx.aparato();
        format!("rndis {:04x}:{:04x}", a.fabricante, a.producto)
    }

    fn nota(ctx: &mut dyn ContextoClase, texto: String) {
        let p = Rndis::prefijo(ctx);
        ctx.anotar(format!("{}: {}", p, texto));
    }

    /// Agrega una línea a la bitácora, con el tiempo desde que apareció el aparato.
    fn bitacora(&mut self, texto: String) {
        let ms = Instante::ahora().como_ns().saturating_sub(self.nacimiento.como_ns()) / 1_000_000;
        let linea = format!("+{}.{:03} s {}", ms / 1000, ms % 1000, texto);
        if self.primeras.len() < BITACORA_PRIMERAS {
            self.primeras.push(linea);
            return;
        }
        if self.ultimas.len() >= BITACORA_ULTIMAS {
            self.ultimas.pop_front();
        }
        self.ultimas.push_back(linea);
    }

    /// Los mensajes de mantenimiento se cuentan; en la bitácora van solo los dos primeros.
    fn es_rutina(&self, tipo: u32) -> bool {
        matches!(tipo, mensaje::KEEPALIVE | mensaje::KEEPALIVE_COMPLETADO) && self.cuentas.keepalives > 2
    }

    // --- Control ---------------------------------------------------------------------------------

    /// `SEND_ENCAPSULATED_COMMAND`.
    fn enviar_control(&self, ctx: &mut dyn ContextoClase, mensaje: &[u8]) -> R<()> {
        let s = SolicitudControl::nueva(
            tipo_solicitud::SALIDA | tipo_solicitud::CLASE | tipo_solicitud::INTERFAZ,
            solicitud_cdc::ENVIAR_ORDEN,
            0,
            u16::from(self.interfaz_control),
        );
        ctx.control(s, mensaje, 0).map(|_| ()).map_err(|e| e.en(&format!("SEND_ENCAPSULATED_COMMAND (mensaje {:#010x})", cabecera_de(mensaje).map_or(0, |c| c.0))))
    }

    /// Manda una orden y deja anotado que se espera su respuesta.
    fn orden(&mut self, ctx: &mut dyn ContextoClase, mensaje: Vec<u8>, esperada: u32, id: u32) -> R<()> {
        self.cuentas.ordenes += 1;
        if !self.es_rutina(cabecera_de(&mensaje).map_or(0, |c| c.0)) {
            self.bitacora(format!("→ {}", describir_mensaje(&mensaje)));
        }
        if let Err(e) = self.enviar_control(ctx, &mensaje) {
            self.bitacora(format!("no salió: {}", e));
            return Err(e);
        }
        let ahora = Instante::ahora();
        self.pendiente = Some(Pendiente { esperada, id, desde: ahora, sondeo: ahora });
        Ok(())
    }

    /// `GET_ENCAPSULATED_RESPONSE`: lo que el aparato tenga listo, si algo.
    fn pedir_respuesta(&mut self, ctx: &mut dyn ContextoClase) {
        let s = SolicitudControl::nueva(
            tipo_solicitud::ENTRADA | tipo_solicitud::CLASE | tipo_solicitud::INTERFAZ,
            solicitud_cdc::OBTENER_RESPUESTA,
            0,
            u16::from(self.interfaz_control),
        );
        match ctx.control(s, &[], TAM_CONTROL) {
            Ok(bytes) if bytes.len() >= 8 => self.mensaje_de_control(ctx, &bytes),
            // «No hay respuesta»: un byte en cero (la especificación) o un STALL (Android).
            Ok(_) => self.cuentas.sin_respuesta += 1,
            Err(e) if e.codigo_xhci() == Some(codigo::STALL) => self.cuentas.sin_respuesta += 1,
            Err(e) => {
                if !e.es_desconexion() {
                    self.bitacora(format!("GET_ENCAPSULATED_RESPONSE falló: {}", e));
                    Rndis::nota(ctx, format!("GET_ENCAPSULATED_RESPONSE falló: {}", e));
                }
            }
        }
    }

    /// Un mensaje que llegó por el endpoint 0 (o por el bulk).
    fn mensaje_de_control(&mut self, ctx: &mut dyn ContextoClase, b: &[u8]) {
        let Some((tipo, largo)) = cabecera_de(b) else { return };
        let b = &b[..largo.max(8).min(b.len())];
        self.cuentas.respuestas += 1;
        if !self.es_rutina(tipo) {
            self.bitacora(format!("← {}", describir_mensaje(b)));
        }
        match tipo {
            mensaje::INICIALIZAR_COMPLETADO
            | mensaje::CONSULTA_COMPLETADA
            | mensaje::FIJAR_COMPLETADO
            | mensaje::REINICIO_COMPLETADO
            | mensaje::KEEPALIVE_COMPLETADO => self.respuesta_de_orden(ctx, tipo, b),
            mensaje::INDICAR_ESTADO => self.indicacion(ctx, b),
            mensaje::KEEPALIVE => {
                self.cuentas.keepalives_del_aparato += 1;
                let id = leer32(b, 8).unwrap_or(0);
                if let Err(e) = self.enviar_control(ctx, &mensaje_keepalive_completado(id)) {
                    Rndis::nota(ctx, format!("no se pudo contestar el KEEPALIVE del aparato: {}", e));
                }
            }
            otro => Rndis::nota(ctx, format!("mensaje RNDIS {:#010x} ({} bytes) que no se esperaba", otro, b.len())),
        }
    }

    fn respuesta_de_orden(&mut self, ctx: &mut dyn ContextoClase, tipo: u32, b: &[u8]) {
        let id = if tipo == mensaje::REINICIO_COMPLETADO { 0 } else { leer32(b, 8).unwrap_or(0) };
        let coincide = self.pendiente.as_ref().is_some_and(|p| p.esperada == tipo && p.id == id);
        if !coincide {
            let esperaba = match &self.pendiente {
                Some(p) => format!("esperaba {:#010x} con id {}", p.esperada, p.id),
                None => String::from("no esperaba ninguna"),
            };
            Rndis::nota(ctx, format!("respuesta {:#010x} con id {} que no corresponde ({})", tipo, id, esperaba));
            return;
        }
        self.pendiente = None;
        match (self.paso, tipo) {
            (Paso::Inicializando, mensaje::INICIALIZAR_COMPLETADO) => self.inicializado(ctx, b),
            (Paso::Reiniciando, mensaje::REINICIO_COMPLETADO) => {
                Rndis::nota(
                    ctx,
                    format!("RESET completado (estado {:#x}, direccionamiento reiniciado {})", leer32(b, 8).unwrap_or(0), leer32(b, 12).unwrap_or(0)),
                );
                self.volver_a_inicializar(ctx);
            }
            (_, mensaje::KEEPALIVE_COMPLETADO) => self.keepalive_perdidos = 0,
            // En marcha, la consulta del enlace que se repite mientras no lo hay.
            (Paso::Activo, mensaje::CONSULTA_COMPLETADA) => {
                self.keepalive_perdidos = 0;
                if let Ok((ESTADO_EXITO, d)) = leer_consulta(b) {
                    if leer32(&d, 0) == Some(0) {
                        self.cambio_de_enlace(ctx, true);
                    }
                }
            }
            (Paso::ConsultandoMac | Paso::ConsultandoMtu | Paso::ConsultandoEnlace | Paso::ConsultandoVelocidad, mensaje::CONSULTA_COMPLETADA) => {
                let r = match leer_consulta(b) {
                    Ok((ESTADO_EXITO, datos)) => Ok(datos),
                    Ok((estado, _)) => Err(format!("el aparato contestó el estado {:#010x}", estado)),
                    Err(m) => Err(m),
                };
                self.resultado_de_consulta(ctx, r);
            }
            (Paso::FijandoFiltro, mensaje::FIJAR_COMPLETADO) => {
                let estado = leer32(b, 12).unwrap_or(u32::MAX);
                if estado == ESTADO_EXITO {
                    self.activar(ctx);
                } else {
                    self.fallo(ctx, format!("el aparato rechazó el filtro de paquetes (SET_CMPLT con estado {:#010x})", estado));
                }
            }
            (paso, tipo) => Rndis::nota(ctx, format!("respuesta {:#010x} en el paso {:?} que no se esperaba", tipo, paso)),
        }
    }

    // --- Secuencia de arranque -------------------------------------------------------------------

    fn enviar_inicializar(&mut self, ctx: &mut dyn ContextoClase) -> R<()> {
        let id = self.nuevo_id();
        self.paso = Paso::Inicializando;
        self.orden(ctx, mensaje_inicializar(id, TAM_MAX_TRANSFERENCIA), mensaje::INICIALIZAR_COMPLETADO, id)
    }

    fn inicializado(&mut self, ctx: &mut dyn ContextoClase, b: &[u8]) {
        let Some(r) = leer_inicio(b) else {
            self.fallo(ctx, format!("INITIALIZE_CMPLT de {} bytes (se necesitan 44)", b.len()));
            return;
        };
        Rndis::nota(
            ctx,
            format!(
                "INITIALIZE_CMPLT: estado {:#010x}, versión {}.{}, banderas {:#x}, medio {}, hasta {} paquetes por mensaje, mensaje de hasta {} bytes, alineación 2^{}",
                r.estado, r.version_mayor, r.version_menor, r.banderas, r.medio, r.max_paquetes, r.max_transferencia, r.alineacion
            ),
        );
        if r.estado != ESTADO_EXITO {
            self.fallo(ctx, format!("el aparato rechazó INITIALIZE con el estado {:#010x}", r.estado));
            return;
        }
        self.inicio = r;
        // La versión de una vuelta anterior no vale: el aparato empieza de cero.
        self.probo_mac_actual = false;
        self.empezar(ctx, Paso::ConsultandoMac);
    }

    fn consultar(&mut self, ctx: &mut dyn ContextoClase, oid: u32, paso: Paso) {
        let id = self.nuevo_id();
        self.paso = paso;
        if let Err(e) = self.orden(ctx, mensaje_consulta(id, oid), mensaje::CONSULTA_COMPLETADA, id) {
            self.resultado_de_consulta(ctx, Err(format!("{}", e)));
        }
    }

    fn empezar(&mut self, ctx: &mut dyn ContextoClase, paso: Paso) {
        match paso {
            Paso::ConsultandoMac => {
                let oid = if self.probo_mac_actual { oid::MAC_ACTUAL } else { oid::MAC_PERMANENTE };
                self.consultar(ctx, oid, paso);
            }
            Paso::ConsultandoMtu => self.consultar(ctx, oid::MAXIMO_TRAMA, paso),
            Paso::ConsultandoEnlace => self.consultar(ctx, oid::ESTADO_ENLACE, paso),
            Paso::ConsultandoVelocidad => self.consultar(ctx, oid::VELOCIDAD_ENLACE, paso),
            Paso::FijandoFiltro => {
                let id = self.nuevo_id();
                self.paso = paso;
                let valor = (filtro::DIRECTOS | filtro::DIFUSION | filtro::TODA_MULTIDIFUSION).to_le_bytes();
                if let Err(e) = self.orden(ctx, mensaje_fijar(id, oid::FILTRO_PAQUETES, &valor), mensaje::FIJAR_COMPLETADO, id) {
                    self.fallo(ctx, format!("no se pudo fijar el filtro de paquetes: {}", e));
                }
            }
            Paso::Activo => self.activar(ctx),
            Paso::Inicializando | Paso::Reiniciando | Paso::Fallido => {}
        }
    }

    /// Lo que contestó el aparato a una consulta (o por qué no hubo respuesta).
    fn resultado_de_consulta(&mut self, ctx: &mut dyn ContextoClase, resultado: Result<Vec<u8>, String>) {
        match self.paso {
            Paso::ConsultandoMac => match resultado {
                Ok(d) if d.len() >= 6 => {
                    let mut mac = [0u8; 6];
                    mac.copy_from_slice(&d[..6]);
                    if mac == [0; 6] || mac[0] & 1 != 0 {
                        self.fallo(ctx, format!("el aparato dio la MAC {} (cero o de grupo), que no sirve de dirección de una interfaz", texto_mac(&mac)));
                        return;
                    }
                    self.mac = mac;
                    Rndis::nota(ctx, format!("MAC del aparato {}", texto_mac(&mac)));
                    self.empezar(ctx, Paso::ConsultandoMtu);
                }
                Ok(d) => self.fallo(ctx, format!("la consulta de la MAC dio {} bytes (se necesitan 6)", d.len())),
                Err(motivo) if !self.probo_mac_actual => {
                    Rndis::nota(ctx, format!("la MAC permanente no se pudo leer ({}); se pide la actual", motivo));
                    self.probo_mac_actual = true;
                    self.empezar(ctx, Paso::ConsultandoMac);
                }
                Err(motivo) => self.fallo(ctx, format!("no se pudo leer la MAC del aparato: {}", motivo)),
            },
            Paso::ConsultandoMtu => {
                match resultado {
                    Ok(d) if d.len() >= 4 => {
                        let mtu = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
                        self.mtu = mtu.min(1500) as u16;
                        if mtu < 576 {
                            Rndis::nota(ctx, format!("el aparato dice MTU {} (menos de 576): se usa 1500", mtu));
                            self.mtu = 1500;
                        } else if mtu > 1500 {
                            Rndis::nota(ctx, format!("el aparato dice MTU {}: se usa 1500, el máximo de una interfaz externa", mtu));
                        }
                    }
                    Ok(d) => Rndis::nota(ctx, format!("la consulta del MTU dio {} bytes (se necesitan 4): se usa 1500", d.len())),
                    Err(m) => Rndis::nota(ctx, format!("no se pudo leer el MTU ({}): se usa 1500", m)),
                }
                // El mensaje de una trama entera (cabecera de 44 bytes y 14 de Ethernet) debe caber en lo que
                // el aparato acepta de una vez.
                let cabe = (self.inicio.max_transferencia as usize).saturating_sub(SOBRECARGA_TRAMA);
                if self.inicio.max_transferencia != 0 && cabe < usize::from(self.mtu) {
                    if cabe < 576 {
                        self.fallo(ctx, format!("el aparato solo acepta mensajes de {} bytes: no cabe una trama de MTU 576", self.inicio.max_transferencia));
                        return;
                    }
                    Rndis::nota(ctx, format!("el aparato acepta mensajes de {} bytes: el MTU baja a {}", self.inicio.max_transferencia, cabe));
                    self.mtu = cabe as u16;
                }
                self.empezar(ctx, Paso::ConsultandoEnlace);
            }
            Paso::ConsultandoEnlace => {
                match resultado {
                    Ok(d) if d.len() >= 4 => {
                        // NdisMediaStateConnected = 0, NdisMediaStateDisconnected = 1.
                        self.enlace = u32::from_le_bytes([d[0], d[1], d[2], d[3]]) == 0;
                    }
                    Ok(d) => {
                        Rndis::nota(ctx, format!("la consulta del enlace dio {} bytes (se necesitan 4): se supone con enlace", d.len()));
                        self.enlace = true;
                    }
                    Err(m) => {
                        Rndis::nota(ctx, format!("no se pudo leer el estado del enlace ({}): se supone con enlace", m));
                        self.enlace = true;
                    }
                }
                self.empezar(ctx, Paso::ConsultandoVelocidad);
            }
            Paso::ConsultandoVelocidad => {
                match resultado {
                    Ok(d) if d.len() >= 4 => self.velocidad = mbps(u32::from_le_bytes([d[0], d[1], d[2], d[3]])),
                    Ok(_) => {}
                    Err(m) => Rndis::nota(ctx, format!("no se pudo leer la velocidad del enlace ({}): queda desconocida", m)),
                }
                self.empezar(ctx, Paso::FijandoFiltro);
            }
            _ => {}
        }
    }

    /// La secuencia terminó: se registra la interfaz en `red` y se arma la
    /// recepción.
    fn activar(&mut self, ctx: &mut dyn ContextoClase) {
        self.paso = Paso::Activo;
        self.pendiente = None;
        self.keepalive_perdidos = 0;
        self.proximo_keepalive = Instante::ahora().mas(if self.enlace { PERIODO_KEEPALIVE } else { PERIODO_SIN_ENLACE });
        self.activado = true;
        self.bitacora(format!("interfaz lista, enlace {}", if self.enlace { "sí" } else { "no" }));
        Rndis::nota(
            ctx,
            format!(
                "interfaz lista: MAC {}, MTU {}, enlace {}, velocidad {}",
                texto_mac(&self.mac),
                self.mtu,
                if self.enlace { "sí" } else { "no" },
                if self.velocidad == 0 { String::from("desconocida") } else { format!("{} Mbit/s", self.velocidad) }
            ),
        );
        // La recepción se arma antes de decirle a `red` que hay enlace: lo
        // primero que sale es un DHCP, y su respuesta no debe perderse.
        if !self.rx_armado {
            match ctx.armar_periodicas(self.ep_entrada, TAM_RECEPCION, RECEPCIONES) {
                Ok(()) => self.rx_armado = true,
                Err(e) => {
                    self.fallo(ctx, format!("no se pudo armar la recepción por el bulk {:#04x}: {}", self.ep_entrada, e));
                    return;
                }
            }
        }
        if self.interfaz_red.is_none() && self.proximo_registro.is_none() {
            self.registrar(ctx);
        }
        self.informar_enlace(ctx);
    }

    // --- Con `red` -------------------------------------------------------------------------------

    /// Registra la interfaz en `red`. Si no se puede, programa otro intento.
    fn registrar(&mut self, ctx: &mut dyn ContextoClase) {
        if self.interfaz_red.is_some() {
            return;
        }
        let resultado = {
            let guarda = RED.tomar();
            let r = guarda.as_ref().map(|cliente| cliente.registrar_externa(NOMBRE_INTERFAZ, self.mac, self.mtu));
            r
        };
        match resultado {
            None => {
                if !self.sin_red_anotado {
                    self.sin_red_anotado = true;
                    Rndis::nota(
                        ctx,
                        format!(
                            "no hay conexión con el servicio red: la interfaz (MAC {}, MTU {}, enlace {}) se lista pero no se registra",
                            texto_mac(&self.mac),
                            self.mtu,
                            if self.enlace { "sí" } else { "no" }
                        ),
                    );
                }
            }
            Some(Ok(interfaz)) => {
                let id = interfaz.id();
                match ctx.observar(interfaz.canal()) {
                    Ok(clave) => {
                        self.clave_canal = Some(clave);
                        self.interfaz_red = Some(interfaz);
                        self.proximo_registro = None;
                        self.bitacora(format!("registrada en red con id {}", id));
                        Rndis::nota(ctx, format!("registrada en red como interfaz externa con id {}", id));
                    }
                    Err(e) => {
                        // Sin poder leer el canal no sirve de nada: al soltarla, red la quita.
                        drop(interfaz);
                        let p = Rndis::prefijo(ctx);
                        crate::error!("{}: registrada en red (id {}) pero no se pudo observar su canal de tramas: {}; se retira", p, id, e);
                        self.proximo_registro = None;
                    }
                }
            }
            Some(Err(e)) => {
                self.intentos_registro += 1;
                let p = Rndis::prefijo(ctx);
                if self.intentos_registro >= MAX_INTENTOS_REGISTRO {
                    crate::error!("{}: red no registró la interfaz tras {} intentos; último error: {}", p, self.intentos_registro, e);
                    self.proximo_registro = None;
                } else {
                    self.bitacora(format!("red no registró la interfaz: {}", e));
                    Rndis::nota(ctx, format!("red no registró la interfaz (intento {} de {}): {}", self.intentos_registro, MAX_INTENTOS_REGISTRO, e));
                    self.proximo_registro = Some(Instante::ahora().mas(ESPERA_REGISTRO));
                }
            }
        }
    }

    /// Dice a `red` cómo está el enlace.
    fn informar_enlace(&mut self, ctx: &mut dyn ContextoClase) {
        let Some(interfaz) = &self.interfaz_red else { return };
        // El USB tiene un canal por sentido: se informa como dúplex completo.
        if let Err(e) = interfaz.informar_enlace(self.enlace, if self.enlace { self.velocidad } else { 0 }, 2) {
            let texto = format!("no se pudo informar el enlace a red: {}", e);
            Rndis::nota(ctx, texto);
        }
    }

    /// Suelta la interfaz de `red` (esta la quita al ver el canal cerrado).
    fn soltar_red(&mut self, ctx: &mut dyn ContextoClase, motivo: &str) {
        if let Some(clave) = self.clave_canal.take() {
            ctx.dejar_de_observar(clave);
        }
        if self.interfaz_red.take().is_some() {
            Rndis::nota(ctx, format!("se suelta la interfaz de red: {}", motivo));
        }
        self.cuentas.rx_descartadas += self.cola_rx.len() as u64;
        self.cola_rx.clear();
        self.reintento_rx = None;
        self.proximo_registro = None;
    }

    // --- Enlace y recuperación -------------------------------------------------------------------

    fn indicacion(&mut self, ctx: &mut dyn ContextoClase, b: &[u8]) {
        let estado = leer32(b, 8).unwrap_or(0);
        match estado {
            estado_ndis::MEDIO_CONECTADO => self.cambio_de_enlace(ctx, true),
            estado_ndis::MEDIO_DESCONECTADO => {
                self.caida_avisada = true;
                self.cambio_de_enlace(ctx, false);
            }
            otro => Rndis::nota(ctx, format!("INDICATE_STATUS {:#010x} ({} bytes), se ignora", otro, b.len())),
        }
    }

    fn cambio_de_enlace(&mut self, ctx: &mut dyn ContextoClase, arriba: bool) {
        if self.enlace != arriba {
            self.bitacora(format!("el enlace {}", if arriba { "subió" } else { "cayó" }));
            Rndis::nota(ctx, format!("el enlace {}", if arriba { "subió" } else { "cayó" }));
        }
        self.enlace = arriba;
        if arriba {
            self.caida_avisada = false;
        } else {
            self.cuentas.tx_descartadas += self.cola_tx.len() as u64;
            self.cola_tx.clear();
        }
        if self.activado {
            self.informar_enlace(ctx);
        }
    }

    /// Se rinde: manda `HALT`, la interfaz queda sin enlace y el motivo,
    /// completo; si quedan vueltas, más tarde empieza otra vez.
    fn fallo(&mut self, ctx: &mut dyn ContextoClase, motivo: String) {
        let p = Rndis::prefijo(ctx);
        let vuelve = self.vueltas < MAX_VUELTAS;
        crate::error!(
            "{}: {} (paso {:?}); la interfaz queda sin enlace{}",
            p,
            motivo,
            self.paso,
            if vuelve { " y se vuelve a intentar en 5 s" } else { "; no se intenta más hasta que el aparato se reconecte" }
        );
        self.bitacora(format!("fallo en el paso {:?}: {}", self.paso, motivo));
        self.ultimo_fallo = Some(motivo);
        self.paso = Paso::Fallido;
        self.pendiente = None;
        self.enlace = false;
        self.soltar_transferencias(ctx);
        // Mejor esfuerzo: si el aparato no la recibe, el `INITIALIZE` de la vuelta lo reemplaza.
        let id = self.nuevo_id();
        if let Err(e) = self.enviar_control(ctx, &mensaje_detener(id)) {
            self.bitacora(format!("HALT no salió: {}", e));
        }
        self.proxima_vuelta = vuelve.then(|| Instante::ahora().mas(ESPERA_VUELTA));
        if self.activado {
            self.informar_enlace(ctx);
        }
    }

    /// Vacía la cola y quita lo armado en los dos bulk.
    fn soltar_transferencias(&mut self, ctx: &mut dyn ContextoClase) {
        self.cuentas.tx_descartadas += self.cola_tx.len() as u64;
        self.cola_tx.clear();
        if self.rx_armado {
            if let Err(e) = ctx.cancelar(self.ep_entrada) {
                self.bitacora(format!("no se pudo cancelar la recepción: {}", e));
            }
            self.rx_armado = false;
        }
        if self.en_vuelo > 0 {
            if let Err(e) = ctx.cancelar(self.ep_salida) {
                self.bitacora(format!("no se pudo cancelar los envíos: {}", e));
            }
            self.en_vuelo = 0;
        }
    }

    /// Otra vuelta entera tras haberse rendido.
    fn volver_a_empezar(&mut self, ctx: &mut dyn ContextoClase) {
        self.proxima_vuelta = None;
        self.vueltas += 1;
        self.reinicios = 0;
        self.keepalive_perdidos = 0;
        self.errores_rx_seguidos = 0;
        self.caida_avisada = false;
        Rndis::nota(ctx, format!("se empieza otra vez (vuelta {} de {})", self.vueltas, MAX_VUELTAS));
        self.bitacora(format!("vuelta {} de {}", self.vueltas, MAX_VUELTAS));
        // La lectura de avisos pudo quedar abandonada por sus errores: se arma de nuevo.
        let armada = ctx.cancelar(self.ep_notificacion).and_then(|()| ctx.armar_periodica(self.ep_notificacion, self.largo_notificacion));
        if let Err(e) = armada {
            self.bitacora(format!("no se pudo volver a armar la notificación: {}", e));
        }
        if let Err(e) = self.enviar_inicializar(ctx) {
            self.fallo(ctx, format!("no se pudo mandar INITIALIZE: {}", e));
        }
    }

    /// `RESET` y vuelta a empezar, hasta `MAX_REINICIOS` veces.
    fn reiniciar(&mut self, ctx: &mut dyn ContextoClase, motivo: String) {
        if self.reinicios >= MAX_REINICIOS {
            self.fallo(ctx, format!("{}; ya se reinició {} veces", motivo, self.reinicios));
            return;
        }
        self.reinicios += 1;
        Rndis::nota(ctx, format!("{}; RESET {} de {}", motivo, self.reinicios, MAX_REINICIOS));
        self.bitacora(format!("{}; RESET {} de {}", motivo, self.reinicios, MAX_REINICIOS));
        self.enlace = false;
        self.errores_rx_seguidos = 0;
        if self.activado {
            self.informar_enlace(ctx);
        }
        self.soltar_transferencias(ctx);
        self.pendiente = None;
        self.paso = Paso::Reiniciando;
        match self.orden(ctx, mensaje_reinicio(), mensaje::REINICIO_COMPLETADO, 0) {
            Ok(()) => {}
            Err(e) => self.fallo(ctx, format!("no se pudo mandar el RESET: {}", e)),
        }
    }

    /// Tras el `RESET` (o si no contestó): `INITIALIZE` otra vez.
    fn volver_a_inicializar(&mut self, ctx: &mut dyn ContextoClase) {
        if let Err(e) = self.enviar_inicializar(ctx) {
            self.fallo(ctx, format!("no se pudo mandar INITIALIZE tras el RESET: {}", e));
        }
    }

    /// Venció el plazo de la orden pendiente.
    fn orden_vencida(&mut self, ctx: &mut dyn ContextoClase) {
        let Some(p) = self.pendiente.take() else { return };
        let sin_respuesta = format!("sin respuesta en {} s a la orden que espera {}", PLAZO_ORDEN.como_s(), nombre_mensaje(p.esperada));
        self.bitacora(sin_respuesta.clone());
        match self.paso {
            Paso::Inicializando => self.reiniciar(ctx, sin_respuesta),
            Paso::Reiniciando => {
                Rndis::nota(ctx, format!("{}; se intenta INITIALIZE de todos modos", sin_respuesta));
                self.volver_a_inicializar(ctx);
            }
            Paso::ConsultandoMac | Paso::ConsultandoMtu | Paso::ConsultandoEnlace | Paso::ConsultandoVelocidad => {
                self.resultado_de_consulta(ctx, Err(sin_respuesta));
            }
            Paso::FijandoFiltro => self.fallo(ctx, sin_respuesta),
            Paso::Activo => {
                // En marcha solo quedan pendientes el KEEPALIVE y la consulta del enlace.
                self.keepalive_perdidos += 1;
                self.proximo_keepalive = Instante::ahora().mas(PERIODO_KEEPALIVE);
                Rndis::nota(ctx, format!("KEEPALIVE sin respuesta ({} seguidos)", self.keepalive_perdidos));
                if self.keepalive_perdidos >= MAX_KEEPALIVE_PERDIDOS {
                    self.keepalive_perdidos = 0;
                    self.reiniciar(ctx, format!("{} KEEPALIVE seguidos sin respuesta", MAX_KEEPALIVE_PERDIDOS));
                }
            }
            Paso::Fallido => {}
        }
    }

    // --- Tramas ----------------------------------------------------------------------------------

    /// Lo que llegó por el bulk de entrada: uno o varios mensajes seguidos.
    fn recibidos(&mut self, ctx: &mut dyn ContextoClase, datos: &[u8]) {
        let alineacion = 1usize << self.inicio.alineacion.min(12);
        let mut pos = 0usize;
        while pos + 8 <= datos.len() {
            let Some((tipo, largo)) = cabecera_de(&datos[pos..]) else { break };
            if largo < 8 || pos + largo > datos.len() || !mensaje::conocido(tipo) {
                self.cuentas.mensajes_malos += 1;
                if self.cuentas.mensajes_malos <= MAX_ERRORES_ANOTADOS {
                    Rndis::nota(
                        ctx,
                        format!(
                            "mensaje malo por el bulk en el byte {} de {}: tipo {:#010x}, largo {}",
                            pos,
                            datos.len(),
                            tipo,
                            largo
                        ),
                    );
                }
                break;
            }
            let mensaje_b = &datos[pos..pos + largo];
            match tipo {
                mensaje::PAQUETE => self.paquete_recibido(ctx, mensaje_b),
                mensaje::INDICAR_ESTADO | mensaje::KEEPALIVE => self.mensaje_de_control(ctx, mensaje_b),
                otro => Rndis::nota(ctx, format!("mensaje {:#010x} por el bulk que no se esperaba", otro)),
            }
            pos += largo;
            // Si el aparato alinea los mensajes y el siguiente no empieza justo aquí, empieza en el próximo límite.
            let siguiente_valido = |p: usize| {
                datos.get(p..).and_then(cabecera_de).is_some_and(|(t, l)| mensaje::conocido(t) && l >= 8 && p + l <= datos.len())
            };
            if pos < datos.len() && !siguiente_valido(pos) {
                let alineado = (pos + alineacion - 1) & !(alineacion - 1);
                if alineado != pos && siguiente_valido(alineado) {
                    pos = alineado;
                }
            }
        }
    }

    fn paquete_recibido(&mut self, ctx: &mut dyn ContextoClase, b: &[u8]) {
        match leer_paquete(b) {
            Ok(trama) if trama.len() >= 14 && trama.len() <= MAX_TRAMA => {
                if self.cuentas.rx_tramas + self.cuentas.rx_descartadas < TRAMAS_EN_BITACORA {
                    self.bitacora(format!("← trama de {} bytes, tipo {:#06x}", trama.len(), u16::from_be_bytes([trama[12], trama[13]])));
                }
                if !self.enlace && !self.caida_avisada && self.paso == Paso::Activo {
                    self.cambio_de_enlace(ctx, true);
                }
                self.cuentas.rx_bytes += trama.len() as u64;
                self.entregar(trama);
            }
            Ok(trama) => {
                self.cuentas.rx_descartadas += 1;
                if self.cuentas.rx_descartadas <= u64::from(MAX_ERRORES_ANOTADOS) {
                    Rndis::nota(ctx, format!("trama de {} bytes descartada (se aceptan de 14 a {})", trama.len(), MAX_TRAMA));
                }
            }
            Err(m) => {
                self.cuentas.mensajes_malos += 1;
                if self.cuentas.mensajes_malos <= MAX_ERRORES_ANOTADOS {
                    Rndis::nota(ctx, format!("mensaje de paquete malo: {}", m));
                }
            }
        }
    }

    /// Da una trama a `red`; si su canal está lleno, espera en `cola_rx`.
    fn entregar(&mut self, trama: &[u8]) {
        let Some(i) = &self.interfaz_red else {
            self.cuentas.rx_descartadas += 1;
            return;
        };
        if self.cola_rx.is_empty() {
            match i.entregar_trama(trama) {
                Ok(()) => {
                    self.cuentas.rx_tramas += 1;
                    return;
                }
                Err(ErrorRed::Sistema(Error::DebeEsperar)) => self.reintento_rx = Some(Instante::ahora().mas(ESPERA_RX)),
                Err(_) => {
                    self.cuentas.rx_descartadas += 1;
                    return;
                }
            }
        }
        if self.cola_rx.len() < MAX_COLA_RX {
            self.cola_rx.push_back(trama.to_vec());
        } else {
            self.cuentas.rx_descartadas += 1;
        }
    }

    /// Da a `red` lo que esperaba lugar en su canal, hasta donde quepa.
    fn vaciar_cola_rx(&mut self) {
        self.reintento_rx = None;
        let Some(i) = &self.interfaz_red else { return };
        while let Some(trama) = self.cola_rx.front() {
            match i.entregar_trama(trama) {
                Ok(()) => self.cuentas.rx_tramas += 1,
                Err(ErrorRed::Sistema(Error::DebeEsperar)) => {
                    self.reintento_rx = Some(Instante::ahora().mas(ESPERA_RX));
                    return;
                }
                Err(_) => self.cuentas.rx_descartadas += 1,
            }
            self.cola_rx.pop_front();
        }
    }

    /// Lee del canal de `red` las tramas que quiere sacar.
    fn leer_de_red(&mut self, ctx: &mut dyn ContextoClase) {
        for _ in 0..MAX_LECTURAS_POR_AVISO {
            let Some(interfaz) = &self.interfaz_red else { return };
            match interfaz.leer_trama() {
                Ok(trama) => {
                    if self.paso == Paso::Activo && self.enlace && self.cola_tx.len() < MAX_COLA_TX {
                        self.cola_tx.push_back(trama);
                    } else {
                        self.cuentas.tx_descartadas += 1;
                    }
                }
                Err(ErrorRed::Sistema(Error::DebeEsperar)) => break,
                Err(ErrorRed::Sistema(Error::ParCerrado)) => {
                    self.soltar_red(ctx, "red cerró el canal de tramas");
                    return;
                }
                Err(ErrorRed::Formato) => self.cuentas.mensajes_malos += 1,
                Err(e) => {
                    let motivo = format!("falló la lectura del canal de tramas: {}", e);
                    self.soltar_red(ctx, &motivo);
                    return;
                }
            }
        }
        self.vaciar_cola(ctx);
    }

    /// Manda por el bulk de salida las tramas que esperan turno.
    fn vaciar_cola(&mut self, ctx: &mut dyn ContextoClase) {
        while self.en_vuelo < MAX_EN_VUELO {
            let Some(trama) = self.cola_tx.pop_front() else { break };
            let mensaje_b = mensaje_paquete(&trama, self.paquete_salida);
            let id = self.siguiente_id_tx;
            self.siguiente_id_tx += 1;
            if self.cuentas.tx_tramas < TRAMAS_EN_BITACORA && trama.len() >= 14 {
                self.bitacora(format!("→ trama de {} bytes, tipo {:#06x}", trama.len(), u16::from_be_bytes([trama[12], trama[13]])));
            }
            match ctx.enviar(self.ep_salida, &mensaje_b, id) {
                Ok(()) => {
                    self.en_vuelo += 1;
                    self.cuentas.tx_tramas += 1;
                    self.cuentas.tx_bytes += trama.len() as u64;
                }
                Err(e) => {
                    self.cuentas.tx_errores += 1;
                    if self.cuentas.tx_errores <= MAX_ERRORES_ANOTADOS {
                        Rndis::nota(ctx, format!("no se pudo armar el envío de una trama de {} bytes: {}", trama.len(), e));
                    }
                }
            }
        }
    }

    fn notificacion(&mut self, ctx: &mut dyn ContextoClase, c: &Completada) {
        if !c.bien() {
            self.cuentas.rx_errores += 1;
            if self.cuentas.rx_errores <= MAX_ERRORES_ANOTADOS {
                Rndis::nota(ctx, format!("la notificación terminó con el código {} ({})", c.codigo, nombre_codigo(c.codigo)));
            }
            return;
        }
        let d = &c.datos;
        if d.first() == Some(&AVISO_CDC) && d.len() >= 8 {
            match d[1] {
                notificacion::RESPUESTA_DISPONIBLE => {
                    self.cuentas.avisos_cdc += 1;
                    self.pedir_respuesta(ctx);
                }
                notificacion::CONEXION_DE_RED | notificacion::CAMBIO_DE_VELOCIDAD => {}
                otra => Rndis::nota(ctx, format!("notificación CDC {:#04x} que no se usa", otra)),
            }
        } else if leer32(d, 0) == Some(AVISO_RNDIS_RESPUESTA) {
            self.cuentas.avisos_rndis += 1;
            self.pedir_respuesta(ctx);
        } else {
            self.bitacora(format!("aviso de {} bytes que no se entiende: {:02x?}", d.len(), &d[..d.len().min(16)]));
        }
    }

    /// `CLEAR_FEATURE(ENDPOINT_HALT)`: el aparato destraba un endpoint que contestó `STALL`
    /// (el controlador ya reinició su lado).
    fn destrabar(&mut self, ctx: &mut dyn ContextoClase, endpoint: u8) {
        let s = SolicitudControl::nueva(
            tipo_solicitud::SALIDA | tipo_solicitud::ESTANDAR | tipo_solicitud::ENDPOINT,
            solicitud::BORRAR_CARACTERISTICA,
            0,
            u16::from(endpoint),
        );
        if let Err(e) = ctx.control(s, &[], 0) {
            self.bitacora(format!("no se pudo destrabar el endpoint {:#04x}: {}", endpoint, e));
        }
    }
}

impl Manejador for Rndis {
    fn nombre(&self) -> String {
        String::from("rndis")
    }

    fn iniciar(&mut self, ctx: &mut dyn ContextoClase) -> R<()> {
        let p = Rndis::prefijo(ctx);
        ctx.anotar(format!(
            "{}: interfaz de control {}, de datos {}; notificación {:#04x}, bulk de entrada {:#04x}, bulk de salida {:#04x} (paquete de {} bytes)",
            p, self.interfaz_control, self.interfaz_datos, self.ep_notificacion, self.ep_entrada, self.ep_salida, self.paquete_salida
        ));
        ctx.armar_periodica(self.ep_notificacion, self.largo_notificacion)
            .map_err(|e| e.en("armar la notificación del RNDIS"))?;
        match self.enviar_inicializar(ctx) {
            Ok(()) => Ok(()),
            Err(e) if e.es_desconexion() => Err(e.en("INITIALIZE del RNDIS")),
            // Un aparato que todavía no atiende no se descarta: se vuelve a intentar.
            Err(e) => {
                self.fallo(ctx, format!("no se pudo mandar INITIALIZE: {}", e));
                Ok(())
            }
        }
    }

    fn completada(&mut self, ctx: &mut dyn ContextoClase, c: Completada) {
        if c.endpoint == self.ep_notificacion {
            self.notificacion(ctx, &c);
        } else if c.endpoint == self.ep_entrada {
            if !c.bien() {
                self.cuentas.rx_errores += 1;
                self.errores_rx_seguidos += 1;
                if self.cuentas.rx_errores <= MAX_ERRORES_ANOTADOS {
                    let texto = format!("recepción con el código {} ({})", c.codigo, nombre_codigo(c.codigo));
                    self.bitacora(texto.clone());
                    Rndis::nota(ctx, texto);
                }
                if c.codigo == codigo::STALL {
                    self.destrabar(ctx, self.ep_entrada);
                }
                if self.errores_rx_seguidos >= MAX_ERRORES_RX_SEGUIDOS && self.paso == Paso::Activo {
                    self.reiniciar(ctx, format!("{} errores de recepción seguidos", self.errores_rx_seguidos));
                }
                return;
            }
            self.errores_rx_seguidos = 0;
            self.recibidos(ctx, &c.datos);
        } else if c.endpoint == self.ep_salida {
            self.en_vuelo = self.en_vuelo.saturating_sub(1);
            if !c.bien() {
                self.cuentas.tx_errores += 1;
                if self.cuentas.tx_errores <= MAX_ERRORES_ANOTADOS {
                    let texto = format!("envío con el código {} ({})", c.codigo, nombre_codigo(c.codigo));
                    self.bitacora(texto.clone());
                    Rndis::nota(ctx, texto);
                }
                // Al recuperar el endpoint el controlador descarta todo lo que había en él, sin avisar de
                // cada envío: ya no queda ninguno en vuelo (E-168).
                self.en_vuelo = 0;
                if c.codigo == codigo::STALL {
                    self.destrabar(ctx, self.ep_salida);
                }
            }
            self.vaciar_cola(ctx);
        }
    }

    fn plazo(&self) -> Option<Instante> {
        let mut plazo: Option<Instante> = None;
        let mut menor = |t: Instante| plazo = Some(plazo.map_or(t, |p| p.min(t)));
        if let Some(p) = &self.pendiente {
            menor(p.sondeo.mas(SONDEO));
            menor(p.desde.mas(PLAZO_ORDEN));
        } else if self.paso == Paso::Activo {
            menor(self.proximo_keepalive);
        }
        if let Some(t) = self.reintento_rx {
            menor(t);
        }
        if let (Some(t), Paso::Activo) = (self.proximo_registro, self.paso) {
            menor(t);
        }
        if let (Some(t), Paso::Fallido) = (self.proxima_vuelta, self.paso) {
            menor(t);
        }
        plazo
    }

    fn tic(&mut self, ctx: &mut dyn ContextoClase, ahora: Instante) {
        if self.reintento_rx.is_some_and(|t| t <= ahora) {
            self.vaciar_cola_rx();
        }
        if self.paso == Paso::Fallido && self.proxima_vuelta.is_some_and(|t| t <= ahora) {
            self.volver_a_empezar(ctx);
        } else if let Some(p) = &self.pendiente {
            if p.desde.mas(PLAZO_ORDEN) <= ahora {
                self.orden_vencida(ctx);
            } else if p.sondeo.mas(SONDEO) <= ahora {
                if let Some(p) = &mut self.pendiente {
                    p.sondeo = ahora;
                }
                self.pedir_respuesta(ctx);
            }
        } else if self.paso == Paso::Activo && self.proximo_keepalive <= ahora {
            self.proximo_keepalive = ahora.mas(if self.enlace { PERIODO_KEEPALIVE } else { PERIODO_SIN_ENLACE });
            let id = self.nuevo_id();
            // Sin enlace, lo que se manda es la pregunta por él (que además prueba que el aparato contesta).
            let resultado = if self.enlace {
                self.cuentas.keepalives += 1;
                self.orden(ctx, mensaje_keepalive(id), mensaje::KEEPALIVE_COMPLETADO, id)
            } else {
                self.orden(ctx, mensaje_consulta(id, oid::ESTADO_ENLACE), mensaje::CONSULTA_COMPLETADA, id)
            };
            if let Err(e) = resultado {
                Rndis::nota(ctx, format!("no se pudo mandar el mantenimiento: {}", e));
            }
        }
        if self.proximo_registro.is_some_and(|t| t <= ahora) && self.paso == Paso::Activo {
            self.proximo_registro = None;
            self.registrar(ctx);
            self.informar_enlace(ctx);
        }
    }

    fn senal(&mut self, ctx: &mut dyn ContextoClase, clave: u64) {
        if self.clave_canal == Some(clave) {
            self.leer_de_red(ctx);
        }
    }

    fn detalle(&self) -> Option<String> {
        let c = &self.cuentas;
        let i = &self.inicio;
        let mut t = format!(
            "rndis: paso {:?}, enlace {}, {} en red{}; reinicios {}, vueltas {}\n",
            self.paso,
            if self.enlace { "sí" } else { "no" },
            match &self.interfaz_red {
                Some(r) => format!("registrada con id {}", r.id()),
                None => String::from("sin registrar"),
            },
            match &self.ultimo_fallo {
                Some(f) => format!("; último fallo: {}", f),
                None => String::new(),
            },
            self.reinicios,
            self.vueltas
        );
        t.push_str(&format!(
            "interfaces {} (control) y {} (datos); notificación {:#04x}, bulk {:#04x} y {:#04x} (paquete {} bytes)\n",
            self.interfaz_control, self.interfaz_datos, self.ep_notificacion, self.ep_entrada, self.ep_salida, self.paquete_salida
        ));
        t.push_str(&format!(
            "aparato: versión {}.{}, medio {}, hasta {} paquetes por mensaje de {} bytes, alineación 2^{}; MAC {}, MTU {}, {} Mbit/s\n",
            i.version_mayor,
            i.version_menor,
            i.medio,
            i.max_paquetes,
            i.max_transferencia,
            i.alineacion,
            texto_mac(&self.mac),
            self.mtu,
            self.velocidad
        ));
        t.push_str(&format!(
            "tramas: recibidas {} ({} bytes), enviadas {} ({} bytes), descartadas al recibir {} y al enviar {}; errores de recepción {} y de envío {}; mensajes malos {}; en vuelo {}, en cola {}\n",
            c.rx_tramas,
            c.rx_bytes,
            c.tx_tramas,
            c.tx_bytes,
            c.rx_descartadas,
            c.tx_descartadas,
            c.rx_errores,
            c.tx_errores,
            c.mensajes_malos,
            self.en_vuelo,
            self.cola_tx.len()
        ));
        t.push_str(&format!(
            "control: {} órdenes, {} mensajes recibidos, avisos de respuesta {} (MS-RNDIS) y {} (CDC), {} preguntas sin respuesta todavía, {} KEEPALIVE propios y {} del aparato\n",
            c.ordenes, c.respuestas, c.avisos_rndis, c.avisos_cdc, c.sin_respuesta, c.keepalives, c.keepalives_del_aparato
        ));
        t.push_str("bitácora (→ al aparato, ← del aparato):\n");
        for l in &self.primeras {
            t.push_str(l);
            t.push('\n');
        }
        if !self.ultimas.is_empty() {
            t.push_str("… (lo más reciente)\n");
            for l in &self.ultimas {
                t.push_str(l);
                t.push('\n');
            }
        }
        Some(t)
    }

    fn desconectado(&mut self, ctx: &mut dyn ContextoClase) {
        let c = &self.cuentas;
        Rndis::nota(
            ctx,
            format!(
                "desconectado: tramas recibidas {} ({} bytes), enviadas {} ({} bytes), descartadas al recibir {} y al enviar {}, errores de recepción {} y de envío {}, mensajes malos {}",
                c.rx_tramas, c.rx_bytes, c.tx_tramas, c.tx_bytes, c.rx_descartadas, c.tx_descartadas, c.rx_errores, c.tx_errores, c.mensajes_malos
            ),
        );
        self.soltar_red(ctx, "el aparato se desconectó");
        self.cola_tx.clear();
        self.pendiente = None;
        self.proximo_registro = None;
        self.proxima_vuelta = None;
        self.enlace = false;
        self.paso = Paso::Fallido;
    }
}
