//! Red de modo usuario: el protocolo del servicio `red`, su cliente, los
//! formatos de la red y el manejador del Ethernet Realtek RTL8168/8111.
//!
//! El servicio (`manejador::servir`, que corre `main.rs` o el `anfitrion`;
//! `servicio.rs` y `pila.rs`) maneja el Ethernet
//! integrado, acepta interfaces que le entregue otro programa por un canal de
//! tramas (el celular por RNDIS, en `usuario/usb`), corre una pila IPv4 mínima
//! (ARP, IPv4 con fragmentos, ICMP, UDP, TCP y cliente DHCP, con tabla de rutas,
//! bucle local y DNS recibido por DHCP) y atiende a sus clientes por un canal de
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
//! - `trama`: Ethernet, ARP, IPv4, ICMP, UDP, TCP y DHCP como funciones puras
//!   sobre bytes.
//! - `rtl8168`: el manejador del Ethernet (lo usa el servicio).

#![no_std]

extern crate alloc;

// Los módulos del servicio nombran a su propio crate como `red::…` (los usaba
// `main.rs`, que es otro crate).
extern crate self as red;

pub mod cliente;
pub mod dns;
pub mod protocolo;
pub mod rtl8168;
pub mod trama;

mod fragmentos;
mod manejador;
mod pila;
mod servicio;
mod siphash;
mod tcp;
mod tcp_servicio;

pub use manejador::{servir, servir_en_anfitrion};
pub use servicio::{VecinoPropio, usa};

pub use cliente::{
    Cliente, ConexionTcp, ConfigFija, Datagrama, DirSocket, ErrorRed, EscuchaTcp, InterfazExterna, OpcionesPing, RespuestaPing, Socket,
    Suscripcion,
};
pub use protocolo::{InfoInterfaz, NOMBRE_CANAL, NOMBRE_CANAL_ADMINISTRADOR};
