//! USB4 y Thunderbolt: todo lo que cuelga de una interfaz de anfitrión (NHI),
//! sus túneles y quién puede usarlos.
//!
//! No toca el hardware: habla con los enrutadores por los paquetes de control
//! que mueve un controlador de la familia `thunderbolt`. Quien lo usa crea un
//! `Dominio`, lo arranca, le pasa los avisos del controlador (`atender`), lo
//! llama cuando vence `proximo` (`avanzar`) y recoge lo que pasó (`novedad`).
//!
//! - `control`: paquetes, repeticiones y avisos.
//! - `enrutador`, `enlace`, `lc`, `operaciones`, `drom`, `nvm`, `retimers`: lo
//!   que hay en el cable.
//! - `tmu`, `clx`: reloj común y bajo consumo.
//! - `rutas`, `tuneles`, `ancho_banda`: lo que pasa por él.
//! - `administrador`, `icm`, `osc`: quién decide las conexiones, el sistema, el
//!   firmware del chip o el del equipo.
//! - `seguridad`: a quién se le da PCIe.
//! - `xdominio`, `propiedades`, `red`, `segmentar`: hablar con otro equipo.

#![no_std]

extern crate alloc;

mod administrador;
mod ancho_banda;
mod clx;
pub mod control;
mod crc;
mod dominio;
mod drom;
mod enlace;
mod enrutador;
mod estado;
mod icm;
mod lc;
mod nvm;
mod operaciones;
pub mod osc;
mod propiedades;
mod red;
mod registros;
mod retimers;
mod rutas;
mod segmentar;
mod seguridad;
mod tmu;
mod topologia;
mod tuneles;
mod xdominio;

pub use control::Portador;
pub use dominio::{Dominio, Novedad};
pub use estado::{EstadoAparato, EstadoEquipo};
pub use osc::Permitidos;
pub use red::CuentasRed;
pub use seguridad::{Decision, Ficha, Llavero, Opciones, Politica};
pub use topologia::Permiso;
