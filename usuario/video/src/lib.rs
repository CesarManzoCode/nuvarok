//! El servicio `video`: las gráficas, por un módulo de `usuario/controladores/video`
//! cada una; sin ninguno, la pantalla que dejó el firmware.
//! Declaración: `docs/declaraciones/video.md`.
//!
//! # Mensaje inicial
//! - `papel::CANAL` «video»: el canal de servicio (`protocolo`).
//! - `papel::CANAL` «aparatos»: una conexión con el administrador de aparatos.
//! - `papel::CANAL` «catalogo»: una conexión con el catálogo de controladores.
//! - `papel::RECURSO` «pantalla» (`PantallaObtener`, `PantallaCambiar`),
//!   «memoria-fisica» (la sombra del BIOS de video) y «puertos-video» (los puertos
//!   de E/S, para las gráficas VGA).
//! - `papel::PROGRAMA` `gpu-*.bin`: el microcódigo de la gráfica Cezanne, para
//!   arrancarla sin esperar al paquete con todo el firmware.
//! - El recurso de energía (`biblioteca::energia`).

#![no_std]

extern crate alloc;

pub mod cliente;
pub mod codec;
pub mod protocolo;
mod servicio;

/// Lo que se le manda a dibujar a una gráfica.
pub mod dibujo {
    pub use controlador::familias::video::cuadro::*;
    pub use controlador::familias::video::{FIN_CLIENTE, INICIO_CLIENTE};
}

/// Los tipos que comparten el servicio, sus módulos y sus clientes.
pub mod interfaz {
    pub use controlador::familias::video::{AudioMonitor, FormatoPixel, Modo, Motor, Superficie};
    // Con lo que se arma un cambio de varias pantallas (`Cliente::cambiar`): donde
    // la familia lleva un búfer, aquí va el número de una superficie.
    pub use controlador::familias::video::{
        CambioPantalla, CambioPlano, ClasePlano, Codificacion, Colorimetria, EnPantalla, Encender, EstadoPlano, FormaCursor,
        Formato, Gama, Giro, MetadatosHdr, MezclaPlano, Norma, Senal, Tasa, Transferencia, Zona2d,
    };
    pub use pantalla::{Falla, R};
}

pub use pantalla::{edid, infoframe, tiempos};

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::interfaz::{TipoRecurso, papel};
use nv::{Inicio, Memoria, Recurso};

pub use servicio::servir;

/// Nombre del canal de servicio (`papel::CANAL`) en el mensaje inicial.
pub const NOMBRE_CANAL: &str = "video";
/// Nombre del canal con el administrador de aparatos en el mensaje inicial.
pub const NOMBRE_CANAL_APARATOS: &str = "aparatos";
/// Nombres de los recursos en el mensaje inicial.
pub const RECURSO_PANTALLA: &str = "pantalla";
pub const RECURSO_MEMORIA_FISICA: &str = "memoria-fisica";
/// Los puertos de E/S. No se llama como el de `buses`: en un `anfitrion` los
/// recursos se reparten por su nombre.
pub const RECURSO_PUERTOS: &str = "puertos-video";
/// El ACPI, para quitarle la alimentación a una gráfica que no se usa.
pub const RECURSO_ACPI: &str = "acpi-video";
/// Cómo le llegan a un módulo en `Contexto::recursos`.
pub const PUERTOS_DEL_MODULO: &str = "puertos";
/// Los recursos que pide el manejador además del de energía.
pub const RECURSOS: [(TipoRecurso, &str); 4] = [
    (TipoRecurso::Pantalla, RECURSO_PANTALLA),
    (TipoRecurso::MemoriaFisica, RECURSO_MEMORIA_FISICA),
    (TipoRecurso::PuertosEs, RECURSO_PUERTOS),
    (TipoRecurso::Acpi, RECURSO_ACPI),
];
/// Nombre del microcódigo en el paquete de arranque: `gpu-<nombre>.bin`.
pub(crate) const PREFIJO_MICROCODIGO: &str = "gpu-";
pub(crate) const SUFIJO_MICROCODIGO: &str = ".bin";

/// Qué archivos del paquete de arranque necesita.
pub fn usa_archivo(nombre: &str) -> bool {
    nombre.starts_with(PREFIJO_MICROCODIGO) && nombre.ends_with(SUFIJO_MICROCODIGO)
}

/// Lo que recibe el servicio además de sus canales.
#[derive(Default)]
pub struct Entregas {
    /// Recursos por nombre (`RECURSOS`).
    pub recursos: Vec<(String, Recurso)>,
    /// Archivos del paquete de arranque (`usa_archivo`).
    pub archivos: Vec<(String, Memoria)>,
}

impl Entregas {
    /// Las toma del mensaje inicial de un programa propio.
    pub fn tomar(inicio: &mut Inicio) -> Entregas {
        let mut entregas = Entregas::default();
        for (_, nombre) in RECURSOS {
            if let Some(m) = inicio.tomar_papel(papel::RECURSO, Some(nombre)) {
                entregas.recursos.push((m.nombre, Recurso::desde_manija(m.manija)));
            }
        }
        entregas.archivos = inicio
            .tomar_programas()
            .into_iter()
            .filter(|p| usa_archivo(&p.nombre))
            .map(|p| (p.nombre, p.memoria))
            .collect();
        entregas
    }
}
