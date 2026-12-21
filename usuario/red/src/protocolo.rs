//! El protocolo del servicio `red`: lo que viaja por los canales entre el
//! servicio, sus clientes, los programas que le entregan interfaces externas
//! y los sockets UDP. La forma en bytes de todo está aquí; la comparten el
//! servicio y cada cliente (zona protegida de la declaración).
//!
//! # Cuatro tipos de canal
//! 1. **Conexión con el servicio** (`CanalLlamar`, como el administrador de
//!    aparatos): cada petición empieza con `Peticion` (16 bytes), sigue el
//!    cuerpo de la operación y los bytes que haya (`operacion::*`); cada
//!    respuesta empieza con `Respuesta` (32 bytes) y sigue lo que devuelve la
//!    operación.
//! 2. **Canal de tramas de una interfaz externa** (ver
//!    «Protocolo de tramas»): cada mensaje empieza con `CabeceraTrama`.
//! 3. **Canal de un socket UDP**: cada mensaje empieza con
//!    `CabeceraDatagrama`.
//! 4. **Canal de un socket TCP** (de una conexión o de un puerto que escucha):
//!    cada mensaje empieza con `CabeceraTcp` (ver «Sockets TCP»).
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
//! La carga de un datagrama sin fragmentar mide a lo más `MAX_CARGA_UDP` bytes
//! (cabe en una trama de 1500); hasta `MAX_CARGA_UDP_FRAGMENTADA` el servicio lo
//! fragmenta al enviar y lo reensambla al recibir.
//!
//! # Sockets TCP
//! - `ESCUCHAR_TCP` abre un puerto que escucha y devuelve (movido) el canal del
//!   que escucha; `ACEPTAR_TCP` espera (sin bloquear al servicio: la respuesta
//!   sale cuando hay una conexión o vence el plazo) y devuelve el canal de la
//!   conexión; `CONECTAR_TCP` hace lo mismo para una conexión que sale.
//! - **Canal de una conexión.** Del cliente al servicio, en orden: `DATOS`
//!   (hasta `MAX_DATOS_TCP` bytes tras la cabecera), `CERRAR_ESCRITURA` (el
//!   FIN sale cuando haya salido todo lo anterior), `CERRAR_LECTURA` (lo que
//!   llegue se acepta y se descarta) y `ABORTAR` (RST y fin). Soltar el canal es
//!   cerrar: lo escrito se entrega, se manda el FIN y la conexión termina sola
//!   (con datos sin leer, RST). Del servicio al cliente: `DATOS`, `FIN` (el otro
//!   cerró su envío; ya no habrá más datos), `RESET` o `ERROR` (`valor` = el
//!   `motivo`) y `CERRADA` (la conexión terminó; ya no se mandará nada más).
//! - **Contrapresión.** El servicio solo lee del canal cuando el búfer de envío
//!   de la conexión tiene lugar para un mensaje entero, y solo saca datos del
//!   búfer de recepción hacia el canal cuando este tiene lugar: si el cliente
//!   es lento, la ventana de TCP se cierra y nada se pierde. Un cliente que
//!   escribe a un canal lleno ve `DebeEsperar` y espera `ESCRIBIBLE`.
//! - **Canal del que escucha.** Solo avisa: un `ENTRANTE` cuando hay una conexión
//!   lista y no se había avisado (se vuelve a armar con cada `ACEPTAR_TCP` que
//!   deja la cola vacía). Soltarlo cierra el puerto.
//! - Las direcciones de los sockets (`DireccionSocket`) llevan la familia
//!   (IPv4 o IPv6); el servicio todavía solo atiende IPv4 y contesta
//!   `FAMILIA_NO_SOPORTADA` a la otra.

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

/// Carga UDP más larga sin fragmentar: 1500 − 20 (IPv4) − 8 (UDP).
pub const MAX_CARGA_UDP: usize = 1472;
/// Carga UDP más larga con fragmentación: 65535 − 20 − 8.
pub const MAX_CARGA_UDP_FRAGMENTADA: usize = 65507;
/// Bytes de datos de un mensaje de un canal TCP como mucho.
pub const MAX_DATOS_TCP: usize = 32768;
/// Sockets TCP (conexiones y puertos que escuchan) como mucho.
pub const MAX_SOCKETS_TCP: usize = 256;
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
    /// Cuerpo `CuerpoEscucharTcp`. Respuesta: `a` = id del socket, `b` =
    /// puerto; una manija de canal (movida): el canal del que escucha.
    pub const ESCUCHAR_TCP: u32 = 15;
    /// `socket` (el del que escucha) y `valor` = cuánto espera en milisegundos
    /// (0 = no espera; `u32::MAX` = sin límite). La respuesta sale cuando hay
    /// una conexión: `a` = id del socket de la conexión, cuerpo `InfoConexionTcp`
    /// y una manija de canal (movida): el canal de la conexión.
    pub const ACEPTAR_TCP: u32 = 16;
    /// Cuerpo `CuerpoConectarTcp` y `valor` = cuánto espera en milisegundos
    /// (0 = el que decide el servicio, 2 minutos; `u32::MAX` = sin límite). La
    /// respuesta sale cuando la conexión se establece (igual que `ACEPTAR_TCP`) o
    /// falla (`motivo::CONEXION_RECHAZADA`, `TIEMPO_AGOTADO`, `PLAZO_VENCIDO`…).
    pub const CONECTAR_TCP: u32 = 17;
    /// `socket`. Cuerpo de la respuesta: `InfoTcp`.
    pub const ESTADO_TCP: u32 = 18;
    /// `socket` y cuerpo `CuerpoOpcionTcp`.
    pub const OPCION_TCP: u32 = 19;
    /// `socket`: lo suelta (como soltar su canal) y espera a que quede libre.
    pub const CERRAR_TCP: u32 = 20;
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
    /// El otro lado rechazó la conexión (contestó RST al SYN).
    pub const CONEXION_RECHAZADA: u32 = 14;
    /// El otro lado reinició la conexión (RST).
    pub const CONEXION_REINICIADA: u32 = 15;
    /// La conexión no tuvo respuesta a tiempo (reintentos agotados o keepalive).
    pub const TIEMPO_AGOTADO: u32 = 16;
    /// La conexión ya terminó.
    pub const CERRADA: u32 = 17;
    /// El socket no está en un estado que admita la operación.
    pub const ESTADO_INVALIDO: u32 = 18;
    /// La familia de direcciones no está soportada todavía (IPv6).
    pub const FAMILIA_NO_SOPORTADA: u32 = 19;
    /// No hay puertos efímeros libres.
    pub const SIN_PUERTOS: u32 = 20;
    /// Venció el plazo de la espera (aceptar o conectar).
    pub const PLAZO_VENCIDO: u32 = 21;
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
    /// El bucle local (`lo`, 127.0.0.0/8): lo que se envía a una dirección
    /// propia vuelve a la pila sin pasar por ningún aparato.
    pub const BUCLE: u32 = 3;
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

/// Familias de direcciones de `DireccionSocket`.
pub mod familia {
    /// Sin dirección.
    pub const NINGUNA: u16 = 0;
    pub const IPV4: u16 = 4;
    pub const IPV6: u16 = 6;
}

/// Opciones de `CuerpoConectarTcp::opciones` y `CuerpoEscucharTcp::opciones`.
pub mod opciones_tcp {
    /// Sin Nagle: lo escrito sale sin esperar a juntar más.
    pub const SIN_RETRASO: u32 = 1 << 0;
    /// Sondas de keepalive con los valores por omisión (2 h, 75 s, 9 sondas).
    pub const KEEPALIVE: u32 = 1 << 1;
}

/// Opciones de `CuerpoOpcionTcp::opcion`.
pub mod opcion_tcp {
    /// `a` = 1 quita Nagle, 0 lo pone.
    pub const SIN_RETRASO: u32 = 1;
    /// `a` = 1 activa, 0 quita; `b` = segundos de inactividad antes de la
    /// primera sonda, `c` = segundos entre sondas, `d` = sondas sin respuesta
    /// antes de dar la conexión por muerta (0 = los valores por omisión).
    pub const KEEPALIVE: u32 = 2;
    /// `a` = bytes del búfer de envío.
    pub const BUFER_ENVIO: u32 = 3;
    /// `a` = bytes del búfer de recepción.
    pub const BUFER_RECEPCION: u32 = 4;
}

/// Tipos de `CabeceraTcp::tipo`.
pub mod tipo_tcp {
    /// En los dos sentidos: sigue la carga.
    pub const DATOS: u16 = 1;
    /// Del cliente: no enviará más (manda el FIN). Del servicio: el otro lado
    /// cerró su envío.
    pub const CERRAR_ESCRITURA: u16 = 2;
    /// Del cliente: no leerá más.
    pub const CERRAR_LECTURA: u16 = 3;
    /// Del cliente: reiniciar la conexión.
    pub const ABORTAR: u16 = 4;
    /// Del servicio: el otro lado cerró su envío (mismo número que
    /// `CERRAR_ESCRITURA`).
    pub const FIN: u16 = 2;
    /// Del servicio: el otro lado reinició la conexión (`valor` = `motivo`).
    pub const RESET: u16 = 5;
    /// Del servicio: la conexión falló (`valor` = `motivo`).
    pub const ERROR: u16 = 6;
    /// Del servicio: la conexión terminó.
    pub const CERRADA: u16 = 7;
    /// Del servicio, en el canal del que escucha: hay una conexión lista.
    pub const ENTRANTE: u16 = 8;
}

/// Estados de `InfoTcp::estado` (los de RFC 9293).
pub mod estado_tcp {
    pub const CERRADO: u8 = 0;
    pub const ESCUCHA: u8 = 1;
    pub const SYN_ENVIADO: u8 = 2;
    pub const SYN_RECIBIDO: u8 = 3;
    pub const ESTABLECIDA: u8 = 4;
    pub const FIN_ESPERA_1: u8 = 5;
    pub const FIN_ESPERA_2: u8 = 6;
    pub const ESPERA_CIERRE: u8 = 7;
    pub const CERRANDO: u8 = 8;
    pub const ULTIMO_ACK: u8 = 9;
    pub const ESPERA_TIEMPO: u8 = 10;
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

/// La dirección de un extremo de un socket, de cualquiera de las dos familias.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DireccionSocket {
    /// `familia::*`.
    pub familia: u16,
    pub puerto: u16,
    /// Ámbito de una dirección IPv6 local de enlace (0 si no aplica).
    pub ambito: u32,
    /// Una IPv4 va en los primeros 4 bytes.
    pub direccion: [u8; 16],
}

impl DireccionSocket {
    /// Una dirección IPv4 con puerto.
    pub fn v4(ip: Ip4, puerto: u16) -> DireccionSocket {
        let mut direccion = [0u8; 16];
        direccion[..4].copy_from_slice(&ip);
        DireccionSocket { familia: familia::IPV4, puerto, ambito: 0, direccion }
    }

    /// Sin dirección ni puerto (cualquiera).
    pub fn ninguna() -> DireccionSocket {
        DireccionSocket::default()
    }

    /// La dirección IPv4, si es de esa familia.
    pub fn ip4(&self) -> Option<Ip4> {
        (self.familia == familia::IPV4).then(|| [self.direccion[0], self.direccion[1], self.direccion[2], self.direccion[3]])
    }
}

/// Cuerpo de `ESCUCHAR_TCP`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CuerpoEscucharTcp {
    /// Dirección y puerto propios (dirección en 0 = cualquiera, puerto 0 =
    /// uno libre).
    pub local: DireccionSocket,
    /// Conexiones que esperan ser aceptadas como mucho (0 = el valor por omisión, 128).
    pub cola: u32,
    /// `opciones_tcp::*` que heredan las conexiones aceptadas.
    pub opciones: u32,
}

/// Cuerpo de `CONECTAR_TCP`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CuerpoConectarTcp {
    pub remoto: DireccionSocket,
    /// Dirección y puerto propios (todo en 0 = los elige el servicio).
    pub local: DireccionSocket,
    /// `opciones_tcp::*`.
    pub opciones: u32,
    pub _relleno: u32,
}

/// Los dos extremos de una conexión (cuerpo de la respuesta de `ACEPTAR_TCP` y
/// `CONECTAR_TCP`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoConexionTcp {
    pub local: DireccionSocket,
    pub remoto: DireccionSocket,
}

/// Cuerpo de `OPCION_TCP`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CuerpoOpcionTcp {
    /// `opcion_tcp::*`.
    pub opcion: u32,
    pub a: u32,
    pub b: u32,
    pub c: u32,
    pub d: u32,
    pub _relleno: u32,
}

/// Cabecera de cada mensaje del canal de un socket TCP.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CabeceraTcp {
    /// `tipo_tcp::*`.
    pub tipo: u16,
    pub _relleno: u16,
    /// En `RESET` y `ERROR`: el `motivo`.
    pub valor: u32,
}

/// Lo que se sabe de una conexión (cuerpo de la respuesta de `ESTADO_TCP`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoTcp {
    pub local: DireccionSocket,
    pub remoto: DireccionSocket,
    /// `estado_tcp::*`.
    pub estado: u8,
    /// Bit 0: SACK; bit 1: marcas de tiempo; bit 2: sin retraso; bit 3: keepalive.
    pub opciones: u8,
    pub escala_envio: u8,
    pub escala_recepcion: u8,
    /// Bytes de datos de un segmento entero.
    pub mss: u32,
    /// Ventana de congestión y umbral de arranque lento, en bytes.
    pub cwnd: u32,
    pub ssthresh: u32,
    /// RTT suavizado y su variación, en microsegundos.
    pub srtt_us: u32,
    pub rttvar_us: u32,
    /// Tiempo de retransmisión, en milisegundos.
    pub rto_ms: u32,
    /// Ventana que anunció el otro lado y la que nosotros anunciamos.
    pub ventana_envio: u32,
    pub ventana_recepcion: u32,
    /// Bytes enviados sin confirmar, y en el búfer de envío / de recepción.
    pub en_vuelo: u32,
    pub en_cola_envio: u32,
    pub en_cola_recepcion: u32,
    pub retransmitidos: u32,
    pub vencimientos_rto: u32,
    pub recuperaciones: u32,
    pub _relleno: u32,
    pub segmentos_rx: u64,
    pub segmentos_tx: u64,
    pub bytes_rx: u64,
    pub bytes_tx: u64,
}

const _: () = {
    assert!(size_of::<DireccionSocket>() == 24);
    assert!(size_of::<CuerpoEscucharTcp>() == 32);
    assert!(size_of::<CuerpoConectarTcp>() == 56);
    assert!(size_of::<InfoConexionTcp>() == 48);
    assert!(size_of::<CuerpoOpcionTcp>() == 24);
    assert!(size_of::<CabeceraTcp>() == 8);
    assert!(size_of::<InfoTcp>() == 144);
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
unsafe impl Plano for DireccionSocket {}
unsafe impl Plano for CuerpoEscucharTcp {}
unsafe impl Plano for CuerpoConectarTcp {}
unsafe impl Plano for InfoConexionTcp {}
unsafe impl Plano for CuerpoOpcionTcp {}
unsafe impl Plano for CabeceraTcp {}
unsafe impl Plano for InfoTcp {}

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
        motivo::LIMITE | motivo::SIN_PUERTOS => Error::SinRecursos,
        motivo::CONEXION_RECHAZADA => Error::NoEncontrado,
        motivo::CONEXION_REINICIADA | motivo::CERRADA => Error::ParCerrado,
        motivo::TIEMPO_AGOTADO | motivo::PLAZO_VENCIDO => Error::PlazoVencido,
        motivo::ESTADO_INVALIDO => Error::EstadoIncorrecto,
        motivo::FAMILIA_NO_SOPORTADA => Error::NoSoportado,
        _ => Error::Interno,
    }
}
