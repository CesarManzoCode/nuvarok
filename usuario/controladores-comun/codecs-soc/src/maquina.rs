//! Lo que identifica esta máquina para un chip: el subsistema de la placa (que
//! nombra el ajuste de cada equipo) y las variables de UEFI donde el fabricante
//! deja la calibración de los altavoces. Aquí las variables solo se leen.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::Recurso;
use nv::interfaz::GuidEfi;

/// Con qué nombre entrega el servicio de sonido las variables de UEFI.
const RECURSO: &str = "efi";

pub struct Maquina {
    /// El subsistema de la placa, «vvvvpppp».
    pub sistema: Option<String>,
    /// El enlace SoundWire del que cuelga el periférico.
    pub enlace: Option<u8>,
    /// Entre los chips iguales de un mismo aparato del ACPI, cuál es este y
    /// cuántos son.
    pub posicion: (usize, usize),
    uefi: Option<Recurso>,
}

impl Maquina {
    /// Con las variables de UEFI, si vienen entre los recursos del módulo.
    pub fn de(recursos: &[(String, Recurso)]) -> Maquina {
        let uefi = recursos
            .iter()
            .find(|r| r.0 == RECURSO)
            .and_then(|r| r.1.duplicar_igual().ok())
            .map(Recurso::desde_manija);
        Maquina { sistema: None, enlace: None, posicion: (0, 1), uefi }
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
        let uefi = self.uefi.as_ref().and_then(|r| r.duplicar_igual().ok()).map(Recurso::desde_manija);
        Maquina { sistema: self.sistema.clone(), enlace: Some(enlace), posicion: self.posicion, uefi }
    }

    pub fn hay_uefi(&self) -> bool {
        self.uefi.is_some()
    }

    /// El contenido de una variable de UEFI; `None` si no está o no se puede leer.
    pub fn variable(&self, nombre: &str, guid: &GuidEfi) -> Option<Vec<u8>> {
        self.uefi.as_ref()?.variable_efi_leer(nombre, guid).ok().map(|v| v.0)
    }
}
