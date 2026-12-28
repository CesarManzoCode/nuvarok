//! El servicio `entrada`: junta todos los teclados, ratones, paneles, pantallas
//! táctiles, lápices y mandos, vengan de donde vengan, en un solo flujo. Aquí
//! están su protocolo y su cliente.
//!
//! # Dos vistas del mismo flujo
//! - **La básica**, la de quien solo quiere teclado y puntero (consola y
//!   escritorio): es el `SUSCRIBIR` de `usb` tal cual, con sus `EventoUsb`, así
//!   que un cliente la usa con `usb::Cliente` sobre el canal de `entrada`. Los
//!   sucesos de USB pasan sin cambios; los de los demás aparatos llegan ya
//!   traducidos (modificadores, repetición, gestos de panel como ratón). Un
//!   puntero absoluto llega con `tipo_basico::ABSOLUTO`.
//! - **La completa** (`Cliente`): la lista de aparatos con sus capacidades, todos
//!   sus sucesos sin traducir, vibración, fuerzas, luces y configuración.
//!
//! # Protocolo
//! Por un canal, con `CanalLlamar`. Cada petición empieza con `Orden` (o, la
//! básica, con `usb::Peticion`, del mismo principio); cada respuesta es una
//! `usb::Respuesta` seguida de lo suyo.
//!
//! | Operación | Lleva | Responde |
//! |---|---|---|
//! | `usb::operacion::SUSCRIBIR` | `mascara` y un canal | los `EventoUsb` llegan por él |
//! | `usb::operacion::CONECTAR` | un canal | ese canal queda como otra conexión |
//! | `LISTAR` | `desde` | `total`, `cantidad` × `AparatoRed` |
//! | `SUCESOS` | `mascara::*` y un canal | los `Evento` llegan por él |
//! | `VIBRAR` | `aparato`, `VibracionRed` | — |
//! | `CARGAR_EFECTO` | `aparato`, `valor` = ranura o `SIN_RANURA`, `EfectoRed` | `total` = ranura |
//! | `REPRODUCIR_EFECTO` | `aparato`, `valor` = ranura, `extra` = veces | — |
//! | `BORRAR_EFECTO` | `aparato`, `valor` = ranura | — |
//! | `GANANCIA`, `LUCES` | `aparato`, `valor` | — |
//! | `AJUSTAR` | `aparato`, `valor` = `ajuste::*`, `extra` | — |
//! | `CONFIGURAR` | texto `clave=valor` | — |
//! | `CONFIGURACION`, `INFORME` | — | texto |
//! | `DESPERTAR` | `aparato`, `valor` = 0 o 1 | — |
//! | `COLOR` | `aparato`, `valor` = zona, `extra` = `0x00RRGGBB` | — |
//! | `ZONAS_DE_COLOR` | `aparato` | texto, una zona por línea |
//! | `ALMACEN` | un canal con `archivos` | — (solo la primera vez) |

#![no_std]

extern crate alloc;

mod cliente;
mod config;
mod gestos;
mod manejador;
mod peticiones;
mod puntero;
mod recuerdo;
pub mod red;
mod servicio;
mod teclado;
mod traducir;

pub use cliente::{Cliente, Sucesos};
pub use manejador::servir;
pub use usb::{EventoUsb, Respuesta};

/// Aparatos de `LISTAR` como mucho por respuesta, y bytes de un texto.
pub const MAX_APARATOS_RESPUESTA: usize = 40;
pub const MAX_TEXTO: usize = 32 * 1024;

/// Nombre del canal del servicio en el mensaje inicial (`papel::CANAL`).
pub const NOMBRE_CANAL: &str = "entrada";
/// El del canal que lleva al administrador de aparatos.
pub const NOMBRE_CANAL_ADMINISTRADOR: &str = "administrador";

/// `EventoUsb::tipo` que la vista básica agrega a los de `usb`.
pub mod tipo_basico {
    /// Puntero absoluto: `dx` y `dy` son la posición, de 0 a `MAXIMO_ABSOLUTO`
    /// sobre la superficie; `botones` y `cambiados` como en el ratón.
    pub const ABSOLUTO: u32 = 101;
    pub const MAXIMO_ABSOLUTO: i32 = 65535;
}

/// Las operaciones de la vista completa; las básicas son las de `usb`.
pub mod operacion {
    pub const LISTAR: u32 = 100;
    pub const SUCESOS: u32 = 101;
    pub const VIBRAR: u32 = 102;
    pub const CARGAR_EFECTO: u32 = 103;
    pub const REPRODUCIR_EFECTO: u32 = 104;
    pub const BORRAR_EFECTO: u32 = 105;
    pub const GANANCIA: u32 = 106;
    pub const LUCES: u32 = 107;
    pub const AJUSTAR: u32 = 108;
    pub const CONFIGURAR: u32 = 109;
    pub const CONFIGURACION: u32 = 110;
    pub const INFORME: u32 = 111;
    pub const DESPERTAR: u32 = 112;
    /// `valor` es la zona y `extra` el color, `0x00RRGGBB`.
    pub const COLOR: u32 = 113;
    /// Contesta los nombres de las zonas de color, una por línea.
    pub const ZONAS_DE_COLOR: u32 = 114;
    /// La conexión con `archivos` donde los ajustes sobreviven al reinicio.
    pub const ALMACEN: u32 = 115;
}

/// Qué pide un suscriptor de `SUCESOS`.
pub mod mascara {
    /// Teclas, punteros, botones, ejes y todo lo que hace un aparato.
    pub const SUCESOS: u32 = 1 << 0;
    /// Aparatos que aparecen y se van.
    pub const APARATOS: u32 = 1 << 1;
    /// Además, los contactos y lápices tal cual.
    pub const CRUDO: u32 = 1 << 2;
    /// Los gestos de tres y cuatro dedos y el pellizco.
    pub const GESTOS: u32 = 1 << 3;
    pub const TODO: u32 = SUCESOS | APARATOS | CRUDO | GESTOS;
}

/// `Orden::valor` de `AJUSTAR`.
pub mod ajuste {
    pub const FRECUENCIA: u32 = 1;
    pub const RESOLUCION: u32 = 2;
    pub const SUPERFICIE: u32 = 3;
    pub const BOTONES: u32 = 4;
    /// `extra` son segundos.
    pub const EMPAREJAR: u32 = 5;
    pub const DESEMPAREJAR: u32 = 6;
    /// `extra` son grados.
    pub const GIRO: u32 = 7;
    pub const EMBRAGUE: u32 = 8;
}

/// `Orden::valor` de `CARGAR_EFECTO` para uno nuevo.
pub const SIN_RANURA: u32 = u32::MAX;
