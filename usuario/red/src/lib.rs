//! Red de modo usuario: el protocolo del servicio `red`, su cliente y los
//! formatos de la red.
//!
//! El servicio (`manejador::servir`, que corre `main.rs` o el `anfitrion`;
//! `servicio.rs` y `pila.rs`) maneja las Ethernet
//! de la máquina con los módulos de controlador que el catálogo les asigna
//! (`controlador::familias::red`), acepta interfaces que le entregue otro programa por un canal de
//! tramas (el celular por RNDIS, en `usuario/usb`), corre una pila IPv4 mínima
//! (ARP, IPv4 con fragmentos, ICMP, UDP, TCP y cliente DHCP, con tabla de rutas,
//! bucle local y DNS recibido por DHCP) y su pila IPv6 (enlace local, SLAAC con
//! direcciones de privacidad, DHCPv6, NDP con DAD, MLDv2, ICMPv6, fragmentos,
//! TCP y UDP por el mismo código, RDNSS) y atiende a sus clientes por un canal de
//! nombre `red`.
//! Declaración: `docs/declaraciones/red.md`.
//!
//! - `protocolo`: operaciones, motivos y la forma en bytes de todo lo que
//!   viaja por los canales (conexión, tramas de una interfaz externa y
//!   sockets UDP).
//! - `cliente`: `Cliente` sobre un canal con el servicio, `Socket` (UDP),
//!   `EscuchaTcp` y `ConexionTcp`, `InterfazExterna`, `Suscripcion` y `ErrorRed`.
//! - `dns`: el cliente DNS (A, AAAA, CNAME; UDP con TCP si se trunca) con su
//!   caché; vive en la biblioteca del cliente, sobre los sockets del servicio.
//! - `ofrecida`: los anillos de una interfaz que maneja otro servicio.
//! - `trama`: Ethernet, ARP, IPv4, ICMP, UDP, TCP y DHCP como funciones puras
//!   sobre bytes.
//! - `trama6`: IPv6 con sus cabeceras de extensión, ICMPv6, opciones de NDP,
//!   MLDv2 y DHCPv6, también como funciones puras.

#![no_std]

extern crate alloc;

// Los módulos del servicio nombran a su propio crate como `red::…` (los usaba
// `main.rs`, que es otro crate).
extern crate self as red;

pub mod cliente;
pub mod dns;
pub mod ofrecida;
pub mod protocolo;
pub mod trama;
pub mod trama6;

mod compartir;
mod dhcp6_cliente;
mod fragmentos;
mod manejador;
mod nd6;
mod pila;
mod pila6;
mod recuerdos;
mod reenvio;
mod servicio;
mod siphash;
mod tcp;
mod tcp_servicio;

pub use manejador::{servir, servir_en_anfitrion};
pub use servicio::VecinoPropio;

pub use cliente::{
    Candidata, Cliente, ConexionTcp, ConfigFija, Contestada, Datagrama, Diferidas, DatagramaIp, DirSocket, ErrorRed, EscuchaTcp, InterfazExterna, InterfazOfrecida, Oferta, OpcionesPing,
    RespuestaPing, RespuestaPingIp, Socket, SocketIp, Suscripcion,
};
pub use protocolo::{
    EntradaDominio, EntradaPrefijo6, InfoInterfaz, InfoReenvio, NOMBRE_CANAL, NOMBRE_CANAL_ADMINISTRADOR, origen_dominio,
};
