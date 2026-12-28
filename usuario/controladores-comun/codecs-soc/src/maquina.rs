//! Lo que identifica esta máquina para un chip: el subsistema de la placa (que
//! nombra el ajuste de cada equipo) y las variables de UEFI donde el fabricante
//! deja la calibración de los altavoces, ya leídas por quien lanzó el servicio
//! de sonido.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::del_equipo::Leido;
use nv::interfaz::GuidEfi;

/// Con qué nombre entrega el servicio de sonido lo del equipo en
/// `Contexto::datos`.
pub const DATOS: &str = "equipo";

/// Lo del equipo entre los datos de un módulo, si llegó y se entiende.
pub fn del_equipo(datos: &[(String, Vec<u8>)]) -> Option<Leido> {
    datos.iter().find(|(n, _)| n == DATOS).and_then(|(_, d)| Leido::de_bytes(d).ok())
}

pub struct Maquina {
    /// El subsistema de la placa, «vvvvpppp».
    pub sistema: Option<String>,
    /// El enlace SoundWire del que cuelga el periférico.
    pub enlace: Option<u8>,
    /// Entre los chips iguales de un mismo aparato del ACPI, cuál es este y
    /// cuántos son.
    pub posicion: (usize, usize),
    equipo: Option<Arc<Leido>>,
}

impl Maquina {
    /// Con las variables de UEFI, si vienen entre los datos del módulo.
    pub fn de(datos: &[(String, Vec<u8>)]) -> Maquina {
        Maquina { sistema: None, enlace: None, posicion: (0, 1), equipo: del_equipo(datos).map(Arc::new) }
    }

    /// El subsistema PCI de la tarjeta.
    pub fn con_sistema(mut self, vendedor: u16, producto: u16) -> Maquina {
        if vendedor != 0 || producto != 0 {
            self.sistema = Some(format!("{:04x}{:04x}", vendedor, producto));
        }
        self
    }

    /// La misma, para el periférico del enlace `enlace`.
    pub fn en_enlace(&self, enlace: u8) -> Maquina {
        Maquina { sistema: self.sistema.clone(), enlace: Some(enlace), posicion: self.posicion, equipo: self.equipo.clone() }
    }

    pub fn hay_uefi(&self) -> bool {
        self.equipo.is_some()
    }

    /// El contenido de una variable de UEFI; `None` si no está o no se pudo leer.
    pub fn variable(&self, nombre: &str, guid: &GuidEfi) -> Option<Vec<u8>> {
        self.equipo.as_ref()?.variable(nombre, guid).map(<[u8]>::to_vec)
    }
}
