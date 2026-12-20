//! El protocolo del servicio `red`: lo que viaja por los canales entre el
//! servicio, sus clientes, los programas que le entregan interfaces externas
//! y los sockets UDP. La forma en bytes de todo está aquí; la comparten el
//! servicio y cada cliente (zona protegida de la declaración).
//!
//! # Tres tipos de canal
//! 1. **Conexión con el servicio** (`CanalLlamar`, como el administrador de
//!    aparatos): cada petición empieza con `Peticion` (16 bytes), sigue el
//!    cuerpo de la operación y los bytes que haya (`operacion::*`); cada
//!    respuesta empieza con `Respuesta` (32 bytes) y sigue lo que devuelve la
//!    operación.
//! 2. **Canal de tramas de una interfaz externa** (ver
//!    «Protocolo de tramas»): cada mensaje empieza con `CabeceraTrama`.
//! 3. **Canal de un socket UDP**: cada mensaje empieza con
//!    `CabeceraDatagrama`.
//!
//! # Protocolo de tramas (interfaz externa)
//! Otro programa (por ejemplo el manejador RNDIS del celular, en `usuario/usb`)
//! le entrega al servicio una interfaz de red que él maneja: `REGISTRAR`
//! con un extremo de un canal nuevo. Por ese canal, en cada mensaje:
//!
//! - Cabecera `CabeceraTrama` (8 bytes): `tipo` (u16), `_relleno` (u16) y
//!   `valor` (u32), en el orden del procesador (little endian).
//! - `tipo_trama::TRAMA` (1), en los dos sentidos: sigue **una trama Ethernet
//!   completa** (destino, origen, tipo y carga; sin CRC; de 14 a 1514 bytes
//!   más la cabecera de 8). De la interfaz hacia `red`: lo que llegó por su
//!   medio. De `red` hacia la interfaz: lo que hay que sacar por su medio.
//!   Una trama de `red` ya trae su relleno hasta 60 bytes.
//! - `tipo_trama::ENLACE` (2), solo de la interfaz hacia `red`: `valor` bit 0 = 1
//!   si hay enlace; bits 16..31 = velocidad en Mbit/s (0 si no se sabe); bits
//!   8..9 = dúplex (0 no se sabe, 1 medio, 2 completo). Sin cuerpo. Hasta que
//!   llegue uno, la interfaz cuenta como sin enlace.
//! - Si el proveedor cierra su extremo, la interfaz se quita del servicio (su
//!   dirección y sus rutas desaparecen; sus sockets ligados a ella siguen
//!   abiertos y vuelven a usar otra interfaz). Si `red` cierra el suyo (al
//!   terminar el servicio) el proveedor ve `ParCerrado`.
//! - Una trama que no cabe en la cola del canal se descarta y se cuenta.
//!
//! # Sockets UDP
//! `ABRIR_UDP` devuelve (movido) un extremo de canal. Por él, cada mensaje
//! empieza con `CabeceraDatagrama` (20 bytes) y sigue la carga:
//! - `tipo_datagrama::RECIBIDO` (1), de `red` al cliente: `direccion`/`puerto` =
//!   origen, `local`/`puerto_local` = a quién iba, `interfaz` = por cuál llegó.
//! - `tipo_datagrama::ENVIAR` (1), del cliente a `red`: `direccion`/`puerto` =
//!   destino; `interfaz` = 0 elige la ruta, un id la fuerza. Sin respuesta
//!   si sale bien. Si no se pudo enviar (sin enlace, sin dirección, sin
//!   ruta…) vuelve un `tipo_datagrama::ERROR` (2) con el `motivo` en `valor` y el
//!   destino en `direccion`/`puerto`.
//! La carga de un datagrama mide a lo más `MAX_CARGA_UDP` bytes (cabe en una
//! trama de 1500 sin fragmentar).

use core::mem::size_of;

use administrador::{Plano, fijar_texto, texto};
use biblioteca as nv;
use nv::Error;

use crate::trama::{Ip4, Mac};

/// Nombre del canal del servicio en el mensaje inicial (`papel::CANAL`).
pub const NOMBRE_CANAL: &str = "red";
/// Nombre con el que el servicio recibe su conexión con el administrador de
/// aparatos (`papel::CANAL`).
pub const NOMBRE_CANAL_ADMINISTRADOR: &str = "administrador";

/// Carga UDP más larga: 1500 − 20 (IPv4) − 8 (UDP).
pub const MAX_CARGA_UDP: usize = 1472;
/// Interfaces como mucho (integradas y externas).
pub const MAX_INTERFACES: usize = 16;
/// Largo del nombre de una interfaz.
pub const LARGO_NOMBRE: usize = 16;
/// Entradas de `INTERFACES` como mucho por respuesta.
pub const MAX_ENTRADAS_RESPUESTA: usize = 64;

/// Operaciones de la conexión con el servicio.
pub mod operacion {
    /// `valor` = primera entrada. Respuesta: `total`, `cantidad` y
    /// `cantidad` × `InfoInterfaz`.
    pub const INTERFACES: u32 = 1;
    /// Cuerpo `CuerpoRegistrar` y una manija de canal (copia): el extremo del
    /// servicio del canal de tramas. Respuesta: `a` = id de la interfaz.
    pub const REGISTRAR: u32 = 2;
    /// `interfaz` = 0 o la interfaz a la que se liga, `valor` = puerto (0 =
    /// uno libre). Respuesta: `a` = id del socket, `b` = puerto; una manija
    /// de canal (movida): el canal del socket.
    pub const ABRIR_UDP: u32 = 3;
    /// `socket` y cuerpo `CuerpoEnviar` seguido de la carga.
    pub const ENVIAR_UDP: u32 = 4;
    /// `socket`.
    pub const CERRAR_UDP: u32 = 5;
    /// Cuerpo `CuerpoPing`. La respuesta sale cuando llega el eco o vence el
    /// plazo: `a` = tiempo de ida y vuelta en ns, `b` = TTL de la respuesta |
    /// bytes de carga << 16.
    pub const PING: u32 = 6;
    /// Una manija de canal (copia): queda como otra conexión.
    pub const CONECTAR: u32 = 7;
    /// `interfaz`: descarta la dirección y vuelve a pedirla por DHCP.
    pub const DHCP: u32 = 8;
    /// `interfaz` y cuerpo `CuerpoFijar`: dirección fija (deja el DHCP). Con
    /// todo en 0, quita la dirección fija y vuelve a pedirla por DHCP.
    pub const FIJAR: u32 = 9;
    /// Respuesta: `total`, `cantidad` y `cantidad` × `EntradaRuta`.
    pub const RUTAS: u32 = 10;
    /// Respuesta: `cantidad` × `EntradaDns` en el orden en que se consultan.
    pub const DNS: u32 = 11;
    /// Una manija de canal (copia): desde entonces recibe un `EventoRed` por
    /// mensaje.
    pub const SUSCRIBIR: u32 = 12;
    /// `interfaz`. Respuesta: texto (UTF-8) con todo lo que se sabe de la
    /// interfaz: chip, versión, registros, anillos, interrupción, contadores y
    /// el diario de su arranque.
    pub const DETALLE: u32 = 13;
    /// Si el servicio oye los eventos de energía y lo que ha hecho con ellos.
    /// Respuesta: los 40 bytes de `biblioteca::energia::InformeEnergia` tras la
    /// `Respuesta`.
    pub const ENERGIA: u32 = 14;
}

/// Motivos del servicio (`Respuesta::motivo`): dicen más que el `Error` del
/// núcleo con el que se acompañan.
pub mod motivo {
    pub const NINGUNO: u32 = 0;
    /// La interfaz no tiene enlace.
    pub const SIN_ENLACE: u32 = 1;
    /// La interfaz no tiene dirección IPv4.
    pub const SIN_DIRECCION: u32 = 2;
    /// Ninguna ruta lleva al destino.
    pub const SIN_RUTA: u32 = 3;
    /// El destino no contestó a ARP.
    pub const ARP_SIN_RESPUESTA: u32 = 4;
    /// Venció el plazo sin respuesta (ping).
    pub const SIN_RESPUESTA: u32 = 5;
    /// Ya hay un socket en ese puerto.
    pub const PUERTO_OCUPADO: u32 = 6;
    /// El socket no existe o es de otra conexión.
    pub const SOCKET_INEXISTENTE: u32 = 7;
    /// La interfaz no existe.
    pub const INTERFAZ_INEXISTENTE: u32 = 8;
    /// La carga no cabe en un datagrama sin fragmentar.
    pub const DATAGRAMA_GRANDE: u32 = 9;
    /// Un router dijo que el destino no se alcanza (ICMP tipo 3).
    pub const INALCANZABLE: u32 = 10;
    /// La cola de la interfaz o del canal está llena.
    pub const COLA_LLENA: u32 = 11;
    /// El medio de la interfaz falló al enviar.
    pub const FALLO_DE_ENVIO: u32 = 12;
    /// Demasiadas interfaces, sockets o pings pendientes.
    pub const LIMITE: u32 = 13;
}

/// Tipos de `CabeceraTrama::tipo`.
pub mod tipo_trama {
    pub const TRAMA: u16 = 1;
    pub const ENLACE: u16 = 2;
}

/// Tipos de `CabeceraDatagrama::tipo`.
pub mod tipo_datagrama {
    pub const RECIBIDO: u16 = 1;
    pub const ENVIAR: u16 = 1;
    pub const ERROR: u16 = 2;
}

/// Tipos de interfaz (`InfoInterfaz::tipo`).
pub mod tipo_interfaz {
    /// Ethernet integrada, manejada por el propio servicio.
    pub const INTEGRADA: u32 = 1;
    /// Entregada por otro programa por un canal de tramas.
    pub const EXTERNA: u32 = 2;
}

/// Cómo tiene su dirección la interfaz (`InfoInterfaz::configuracion`).
pub mod configuracion {
    pub const NINGUNA: u8 = 0;
    pub const DHCP: u8 = 1;
    pub const FIJA: u8 = 2;
}

/// Estado del cliente DHCP de la interfaz (`InfoInterfaz::estado_dhcp`).
pub mod estado_dhcp {
    /// Sin DHCP (dirección fija).
    pub const NINGUNO: u8 = 0;
    /// Esperando enlace.
    pub const SIN_ENLACE: u8 = 1;
    /// Mandó DISCOVER y espera una oferta.
    pub const BUSCANDO: u8 = 2;
    /// Mandó REQUEST a la oferta y espera el ACK.
    pub const PIDIENDO: u8 = 3;
    /// Tiene dirección con arrendamiento vigente.
    pub const ASIGNADA: u8 = 4;
    /// Renovando con el servidor que la dio (T1).
    pub const RENOVANDO: u8 = 5;
    /// Renovando con cualquier servidor (T2).
    pub const REENLAZANDO: u8 = 6;
}

/// Tipos de `EventoRed::tipo`.
pub mod evento {
    /// Una interfaz nueva (`valor` = tipo de interfaz).
    pub const INTERFAZ_NUEVA: u32 = 1;
    /// Una interfaz se quitó.
    pub const INTERFAZ_QUITADA: u32 = 2;
    /// Cambió el enlace (`valor` = 1 con enlace, 0 sin enlace).
    pub const ENLACE: u32 = 3;
    /// Cambió la dirección (`valor` = nueva dirección IPv4 en orden de red
    /// como u32; 0 si se quedó sin dirección).
    pub const DIRECCION: u32 = 4;
}

/// Cabecera de una petición a la conexión con el servicio.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Peticion {
    /// `operacion::*`.
    pub operacion: u32,
    /// Id de interfaz, según la operación.
    pub interfaz: u32,
    /// Id de socket, según la operación.
    pub socket: u32,
    /// Valor según la operación.
    pub valor: u32,
}

/// Cabecera de una respuesta.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Respuesta {
    /// 0 bien; `-(Error as i32)` si no.
    pub estado: i32,
    /// `motivo::*` (0 si no hay más que decir que `estado`).
    pub motivo: u32,
    pub total: u32,
    pub cantidad: u32,
    pub a: u64,
    pub b: u64,
}

/// Cuerpo de `REGISTRAR`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CuerpoRegistrar {
    pub mac: Mac,
    /// Carga más larga de una trama que acepta el medio (1500 si es Ethernet).
    pub mtu: u16,
    /// Nombre de la interfaz, terminado en 0 o lleno. Si ya existe uno igual,
    /// el servicio le agrega un número.
    pub nombre: [u8; LARGO_NOMBRE],
}

/// Cuerpo de `ENVIAR_UDP`; sigue la carga.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CuerpoEnviar {
    pub direccion: Ip4,
    pub puerto: u16,
    pub _relleno: u16,
}

/// Cuerpo de `PING`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CuerpoPing {
    pub direccion: Ip4,
    /// Cuánto espera el eco, en milisegundos.
    pub plazo_ms: u32,
    pub identificador: u16,
    pub secuencia: u16,
    /// Bytes de carga del eco.
    pub largo: u16,
    pub _relleno: u16,
}

/// Cuerpo de `FIJAR`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CuerpoFijar {
    pub direccion: Ip4,
    pub mascara: Ip4,
    /// `0.0.0.0` si no hay puerta de enlace.
    pub puerta: Ip4,
    /// Servidores DNS; los `0.0.0.0` no cuentan.
    pub dns: [Ip4; 3],
}

/// Una interfaz de la lista del servicio.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoInterfaz {
    pub id: u32,
    /// `tipo_interfaz::*`.
    pub tipo: u32,
    pub nombre: [u8; LARGO_NOMBRE],
    pub mac: Mac,
    pub mtu: u16,
    /// 1 si hay enlace.
    pub enlace: u8,
    /// 0 no se sabe, 1 medio, 2 completo.
    pub duplex: u8,
    /// Mbit/s (0 si no se sabe o no hay enlace).
    pub velocidad: u16,
    /// `configuracion::*`.
    pub configuracion: u8,
    /// `estado_dhcp::*`.
    pub estado_dhcp: u8,
    pub _relleno: u16,
    /// `0.0.0.0` si no tiene.
    pub direccion: Ip4,
    pub mascara: Ip4,
    pub puerta: Ip4,
    pub dns: [Ip4; 3],
    /// Servidor que dio la dirección por DHCP.
    pub servidor_dhcp: Ip4,
    /// Segundos que le quedan al arrendamiento (0 si no hay o es fija).
    pub arrendamiento_s: u32,
    /// Cuántas veces cambió el enlace desde que existe la interfaz.
    pub cambios_enlace: u32,
    pub _relleno2: u32,
    pub tramas_rx: u64,
    pub tramas_tx: u64,
    pub bytes_rx: u64,
    pub bytes_tx: u64,
    /// Tramas con error de la interfaz (CRC, fallo de enlace, desborde…).
    pub errores_rx: u32,
    /// Tramas que el medio no pudo enviar.
    pub errores_tx: u32,
    /// Tramas descartadas por la pila (mal formadas, de otro destino, sin
    /// socket…).
    pub descartadas: u32,
    pub _relleno3: u32,
    /// Nombre del manejador (`rtl8168`, `externa`).
    pub controlador: [u8; 16],
    /// Chip o medio, en texto (`RTL8168h/8111h (XID 0x541)`).
    pub chip: [u8; 32],
}

impl InfoInterfaz {
    pub fn nombre(&self) -> &str {
        texto(&self.nombre)
    }

    pub fn controlador(&self) -> &str {
        texto(&self.controlador)
    }

    pub fn chip(&self) -> &str {
        texto(&self.chip)
    }

    pub fn con_enlace(&self) -> bool {
        self.enlace != 0
    }

    pub fn tiene_direccion(&self) -> bool {
        self.direccion != [0; 4]
    }
}

/// Una ruta de la tabla.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EntradaRuta {
    /// Red de destino (`0.0.0.0` en la ruta por defecto).
    pub destino: Ip4,
    pub mascara: Ip4,
    /// `0.0.0.0` si la red está conectada directamente.
    pub puerta: Ip4,
    pub interfaz: u32,
    /// Menor es mejor.
    pub metrica: u32,
    pub _relleno: u32,
}

/// Un servidor DNS.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EntradaDns {
    pub direccion: Ip4,
    /// De qué interfaz viene.
    pub interfaz: u32,
}

/// Un aviso del servicio a sus suscriptores.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EventoRed {
    /// `evento::*`.
    pub tipo: u32,
    pub interfaz: u32,
    pub valor: u64,
}

/// Cabecera de cada mensaje de un canal de tramas.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CabeceraTrama {
    /// `tipo_trama::*`.
    pub tipo: u16,
    pub _relleno: u16,
    pub valor: u32,
}

/// Cabecera de cada mensaje del canal de un socket UDP.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CabeceraDatagrama {
    /// `tipo_datagrama::*`.
    pub tipo: u16,
    /// Puerto del otro extremo (origen si se recibe, destino si se envía).
    pub puerto: u16,
    /// Dirección del otro extremo.
    pub direccion: Ip4,
    /// Dirección propia a la que iba (solo al recibir).
    pub local: Ip4,
    /// Puerto propio.
    pub puerto_local: u16,
    /// Interfaz por la que llegó o por la que se pide enviar (0 = por ruta).
    pub interfaz: u16,
    /// En `ERROR`: el `motivo`.
    pub valor: u32,
}

const _: () = {
    assert!(size_of::<Peticion>() == 16);
    assert!(size_of::<Respuesta>() == 32);
    assert!(size_of::<CuerpoRegistrar>() == 24);
    assert!(size_of::<CuerpoEnviar>() == 8);
    assert!(size_of::<CuerpoPing>() == 16);
    assert!(size_of::<CuerpoFijar>() == 24);
    assert!(size_of::<InfoInterfaz>() == 176);
    assert!(size_of::<EntradaRuta>() == 24);
    assert!(size_of::<EntradaDns>() == 8);
    assert!(size_of::<EventoRed>() == 16);
    assert!(size_of::<CabeceraTrama>() == 8);
    assert!(size_of::<CabeceraDatagrama>() == 20);
};

// SEGURIDAD: todos son `repr(C)`, solo tienen enteros y arreglos de enteros,
// no tienen relleno implícito (lo declaran con campos `_relleno`, y el tamaño
// de cada uno está comprobado arriba) y cualquier patrón de bits es válido.
unsafe impl Plano for Peticion {}
unsafe impl Plano for Respuesta {}
unsafe impl Plano for CuerpoRegistrar {}
unsafe impl Plano for CuerpoEnviar {}
unsafe impl Plano for CuerpoPing {}
unsafe impl Plano for CuerpoFijar {}
unsafe impl Plano for InfoInterfaz {}
unsafe impl Plano for EntradaRuta {}
unsafe impl Plano for EntradaDns {}
unsafe impl Plano for EventoRed {}
unsafe impl Plano for CabeceraTrama {}
unsafe impl Plano for CabeceraDatagrama {}

/// Copia `nombre` en un campo de largo fijo.
pub fn poner_texto(campo: &mut [u8], nombre: &str) {
    fijar_texto(campo, nombre);
}

/// El `Error` del núcleo con que el servicio acompaña a cada motivo.
pub fn error_de_motivo(m: u32) -> Error {
    match m {
        motivo::SIN_ENLACE | motivo::SIN_DIRECCION => Error::EstadoIncorrecto,
        motivo::SIN_RUTA | motivo::SOCKET_INEXISTENTE | motivo::INTERFAZ_INEXISTENTE | motivo::INALCANZABLE => {
            Error::NoEncontrado
        }
        motivo::ARP_SIN_RESPUESTA | motivo::SIN_RESPUESTA => Error::PlazoVencido,
        motivo::PUERTO_OCUPADO => Error::Ocupado,
        motivo::DATAGRAMA_GRANDE => Error::FueraDeRango,
        motivo::COLA_LLENA => Error::DebeEsperar,
        motivo::FALLO_DE_ENVIO => Error::Hardware,
        motivo::LIMITE => Error::SinRecursos,
        _ => Error::Interno,
    }
}
