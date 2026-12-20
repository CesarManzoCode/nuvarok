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
//!   endpoint de interrupción; si el aviso no llega en 300 ms se pregunta de
//!   todos modos (cada 300 ms, hasta 5 s). El manejador nunca espera una
//!   respuesta: avanza por pasos desde `completada` y `tic`.
//! - **Secuencia al arrancar:** `INITIALIZE`, `QUERY` de la MAC (la permanente;
//!   si no la da, la actual), del MTU (`OID_GEN_MAXIMUM_FRAME_SIZE`), del
//!   estado del enlace (`OID_GEN_MEDIA_CONNECT_STATUS`) y de la velocidad
//!   (`OID_GEN_LINK_SPEED`), `SET` del filtro de paquetes (directos,
//!   difusión y toda multidifusión). Lo que el aparato no contesta entre el
//!   MTU, el enlace y la velocidad se anota y se sigue con valores por omisión
//!   (1500, con enlace, velocidad desconocida); sin MAC o sin el filtro la
//!   interfaz no arranca.
//! - **Mantenimiento:** responde el `KEEPALIVE` del aparato y manda el suyo cada
//!   5 s; tres sin respuesta seguidas, o un `INITIALIZE` sin respuesta, o cinco
//!   errores seguidos de recepción, hacen un `RESET` y se repite la secuencia
//!   (hasta 3 reinicios; después la interfaz queda sin enlace y el motivo en
//!   el registro).
//! - **Enlace:** `INDICATE_STATUS` (`NDIS_STATUS_MEDIA_CONNECT` o
//!   `…_DISCONNECT`), por el endpoint 0 o por el bulk.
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
use crate::descriptores::{ConfiguracionUsb, InterfazUsb, SolicitudControl, TipoTransferencia, tipo_solicitud};
use crate::error::{ErrorUsb, R};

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
/// Tramas que se leen del canal de `red` por aviso.
const MAX_LECTURAS_POR_AVISO: usize = 64;
/// Lo más largo que se acepta de una trama Ethernet (con etiqueta VLAN).
const MAX_TRAMA: usize = 1522;
/// Errores que se anotan antes de callar.
const MAX_ERRORES_ANOTADOS: u32 = 5;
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
    en_vuelo: usize,
    siguiente_id_tx: u64,
    errores_rx_seguidos: u32,
    rx_armado: bool,
    cuentas: Cuentas,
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
            en_vuelo: 0,
            siguiente_id_tx: 1,
            errores_rx_seguidos: 0,
            rx_armado: false,
            cuentas: Cuentas::default(),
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
        self.enviar_control(ctx, &mensaje)?;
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
            Ok(_) => {} // «no hay respuesta»: un byte en cero
            Err(e) => {
                if !e.es_desconexion() {
                    Rndis::nota(ctx, format!("GET_ENCAPSULATED_RESPONSE falló: {}", e));
                }
            }
        }
    }

    /// Un mensaje que llegó por el endpoint 0 (o por el bulk).
    fn mensaje_de_control(&mut self, ctx: &mut dyn ContextoClase, b: &[u8]) {
        let Some((tipo, largo)) = cabecera_de(b) else { return };
        let b = &b[..largo.max(8).min(b.len())];
        match tipo {
            mensaje::INICIALIZAR_COMPLETADO
            | mensaje::CONSULTA_COMPLETADA
            | mensaje::FIJAR_COMPLETADO
            | mensaje::REINICIO_COMPLETADO
            | mensaje::KEEPALIVE_COMPLETADO => self.respuesta_de_orden(ctx, tipo, b),
            mensaje::INDICAR_ESTADO => self.indicacion(ctx, b),
            mensaje::KEEPALIVE => {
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
        self.proximo_keepalive = Instante::ahora().mas(PERIODO_KEEPALIVE);
        self.activado = true;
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
            match ctx.armar_periodica(self.ep_entrada, TAM_RECEPCION) {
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
        self.proximo_registro = None;
    }

    // --- Enlace y recuperación -------------------------------------------------------------------

    fn indicacion(&mut self, ctx: &mut dyn ContextoClase, b: &[u8]) {
        let estado = leer32(b, 8).unwrap_or(0);
        match estado {
            estado_ndis::MEDIO_CONECTADO => self.cambio_de_enlace(ctx, true),
            estado_ndis::MEDIO_DESCONECTADO => self.cambio_de_enlace(ctx, false),
            otro => Rndis::nota(ctx, format!("INDICATE_STATUS {:#010x} ({} bytes), se ignora", otro, b.len())),
        }
    }

    fn cambio_de_enlace(&mut self, ctx: &mut dyn ContextoClase, arriba: bool) {
        if self.enlace != arriba {
            Rndis::nota(ctx, format!("INDICATE_STATUS: el enlace {}", if arriba { "subió" } else { "cayó" }));
        }
        self.enlace = arriba;
        if !arriba {
            self.cuentas.tx_descartadas += self.cola_tx.len() as u64;
            self.cola_tx.clear();
        }
        if self.activado {
            self.informar_enlace(ctx);
        }
    }

    /// Se rinde: la interfaz queda sin enlace y el motivo, completo.
    fn fallo(&mut self, ctx: &mut dyn ContextoClase, motivo: String) {
        let p = Rndis::prefijo(ctx);
        crate::error!("{}: {} (paso {:?}); la interfaz queda sin enlace", p, motivo, self.paso);
        self.paso = Paso::Fallido;
        self.pendiente = None;
        self.enlace = false;
        self.cola_tx.clear();
        if self.activado {
            self.informar_enlace(ctx);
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
        self.enlace = false;
        self.cuentas.tx_descartadas += self.cola_tx.len() as u64;
        self.cola_tx.clear();
        self.en_vuelo = 0;
        self.errores_rx_seguidos = 0;
        if self.activado {
            self.informar_enlace(ctx);
        }
        if self.rx_armado {
            let _ = ctx.cancelar(self.ep_entrada);
            self.rx_armado = false;
        }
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
        let sin_respuesta = format!("sin respuesta en {} s a la orden con respuesta {:#010x}", PLAZO_ORDEN.como_s(), p.esperada);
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
                // Solo el KEEPALIVE queda pendiente en marcha.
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
                self.cuentas.rx_bytes += trama.len() as u64;
                match &self.interfaz_red {
                    Some(i) => match i.entregar_trama(trama) {
                        Ok(()) => self.cuentas.rx_tramas += 1,
                        Err(_) => self.cuentas.rx_descartadas += 1,
                    },
                    None => self.cuentas.rx_descartadas += 1,
                }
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
                Rndis::nota(ctx, format!("la notificación terminó con el código {} ({})", c.codigo, crate::xhci::regs::nombre_codigo(c.codigo)));
            }
            return;
        }
        if c.datos.len() < 8 {
            return;
        }
        match c.datos[1] {
            notificacion::RESPUESTA_DISPONIBLE => self.pedir_respuesta(ctx),
            notificacion::CONEXION_DE_RED | notificacion::CAMBIO_DE_VELOCIDAD => {}
            otra => Rndis::nota(ctx, format!("notificación CDC {:#04x} que no se usa", otra)),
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
        self.enviar_inicializar(ctx).map_err(|e| e.en("INITIALIZE del RNDIS"))
    }

    fn completada(&mut self, ctx: &mut dyn ContextoClase, c: Completada) {
        if c.endpoint == self.ep_notificacion {
            self.notificacion(ctx, &c);
        } else if c.endpoint == self.ep_entrada {
            if !c.bien() {
                self.cuentas.rx_errores += 1;
                self.errores_rx_seguidos += 1;
                if self.cuentas.rx_errores <= MAX_ERRORES_ANOTADOS {
                    Rndis::nota(ctx, format!("recepción con el código {} ({})", c.codigo, crate::xhci::regs::nombre_codigo(c.codigo)));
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
                    Rndis::nota(ctx, format!("envío con el código {} ({})", c.codigo, crate::xhci::regs::nombre_codigo(c.codigo)));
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
        if let (Some(t), Paso::Activo) = (self.proximo_registro, self.paso) {
            menor(t);
        }
        plazo
    }

    fn tic(&mut self, ctx: &mut dyn ContextoClase, ahora: Instante) {
        if let Some(p) = &self.pendiente {
            if p.desde.mas(PLAZO_ORDEN) <= ahora {
                self.orden_vencida(ctx);
            } else if p.sondeo.mas(SONDEO) <= ahora {
                if let Some(p) = &mut self.pendiente {
                    p.sondeo = ahora;
                }
                self.pedir_respuesta(ctx);
            }
        } else if self.paso == Paso::Activo && self.proximo_keepalive <= ahora {
            self.proximo_keepalive = ahora.mas(PERIODO_KEEPALIVE);
            let id = self.nuevo_id();
            if let Err(e) = self.orden(ctx, mensaje_keepalive(id), mensaje::KEEPALIVE_COMPLETADO, id) {
                Rndis::nota(ctx, format!("no se pudo mandar el KEEPALIVE: {}", e));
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
        self.enlace = false;
        self.paso = Paso::Fallido;
    }
}
