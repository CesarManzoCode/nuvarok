//! Los motores de la gráfica, los que sean: los de Renoir y Cezanne
//! (`gpu::Gpu`) o los de las demás (`conjunto::Conjunto`), con los mismos
//! pedidos para el resto del módulo.

use super::conjunto::Conjunto;
use super::perfil::Gen;
use crate::gfx::v9::aceleracion::Anillos;
use crate::gfx::v9::dibujo::{Forma, Grafica};
use crate::gpu::{self, Evento, FalloMemoria, Gpu};
use crate::interfaz::{Anillo, EspacioGpu, MemoriaVideo, Motor, R};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

pub enum Motores {
    Renoir(Box<Gpu>),
    General(Box<Conjunto>),
}

/// El mismo pedido a los que haya.
macro_rules! a_los_dos {
    ($de:expr, $m:ident => $que:expr) => {
        match $de {
            Motores::Renoir($m) => $que,
            Motores::General($m) => $que,
        }
    };
}

impl Motores {
    /// Lo que solo tienen Renoir y Cezanne: medidas por la SMU 12 y JPEG.
    pub fn renoir(&self) -> Option<&Gpu> {
        match self {
            Motores::Renoir(m) => Some(m),
            Motores::General(_) => None,
        }
    }

    /// Lo contrario de `renoir`.
    pub fn general(&self) -> Option<&Conjunto> {
        match self {
            Motores::Renoir(_) => None,
            Motores::General(m) => Some(m),
        }
    }

    /// La arquitectura de los sombreadores, como la llama LLVM; solo si el
    /// dibujo la sabe usar.
    pub fn arquitectura(&self) -> Option<&'static str> {
        match self {
            Motores::Renoir(_) => Some("gfx90c"),
            Motores::General(m) => match m.generacion().perfil.gc {
                (9, 0, 1) => Some("gfx900"),
                (9, 1, 0) => Some("gfx902"),
                (9, 2, 1) => Some("gfx904"),
                (9, 2, 2) => Some("gfx909"),
                (9, 4, 0) => Some("gfx906"),
                (10, 1, 10) => Some("gfx1010"),
                (10, 1, 2) => Some("gfx1011"),
                (10, 1, 1) => Some("gfx1012"),
                (10, 3, 0) => Some("gfx1030"),
                (10, 3, 2) => Some("gfx1031"),
                (10, 3, 4) => Some("gfx1032"),
                (10, 3, 1) => Some("gfx1033"),
                (10, 3, 5) => Some("gfx1034"),
                (10, 3, 3) => Some("gfx1035"),
                (10, 3, 6 | 7) => Some("gfx1036"),
                (11, 0, 0) => Some("gfx1100"),
                (11, 0, 3) => Some("gfx1101"),
                (11, 0, 2) => Some("gfx1102"),
                (11, 0, 1 | 4) => Some("gfx1103"),
                (11, 5, 0) => Some("gfx1150"),
                (11, 5, 1) => Some("gfx1151"),
                (11, 5, 2) => Some("gfx1152"),
                (11, 5, 3) => Some("gfx1153"),
                (12, 0, 0) => Some("gfx1200"),
                (12, 0, 1) => Some("gfx1201"),
                _ => None,
            },
        }
    }

    pub fn anillo(&self, motor: Motor) -> Option<&dyn Anillo> {
        a_los_dos!(self, m => m.anillo(motor))
    }

    fn anillo_de_clientes(&self, motor: Motor) -> Option<&dyn Anillo> {
        match self {
            Motores::Renoir(m) => m.anillo(motor),
            Motores::General(m) => m.anillo_de_clientes(motor),
        }
    }

    pub fn espacio_nuevo(&self) -> R<Box<dyn EspacioGpu>> {
        a_los_dos!(self, m => m.espacio_nuevo())
    }

    pub fn etapas(&self) -> Vec<(String, R<String>)> {
        a_los_dos!(self, m => m.etapas())
    }

    pub fn interrupcion(&self) -> Vec<Evento> {
        a_los_dos!(self, m => m.interrupcion())
    }

    pub fn tomar_fallos(&self, vmid: u32) -> Vec<FalloMemoria> {
        a_los_dos!(self, m => m.tomar_fallos(vmid))
    }

    pub fn vigilar(&self, ahora_us: u64) -> Option<String> {
        a_los_dos!(self, m => m.vigilar(ahora_us))
    }

    pub fn recuperar_si_quedo(&self, motor: Motor) -> Option<String> {
        a_los_dos!(self, m => m.recuperar_si_quedo(motor))
    }

    pub fn recuperar(&self, motor: Motor) -> R<String> {
        a_los_dos!(self, m => m.recuperar(motor))
    }

    pub fn suspender(&self) -> R<()> {
        a_los_dos!(self, m => m.suspender())
    }

    pub fn reanudar(&self) -> R<()> {
        a_los_dos!(self, m => m.reanudar())
    }

    pub fn informe(&self) -> String {
        a_los_dos!(self, m => m.informe())
    }

    /// La sesión del PSP con anillo abierto; lo que cargó solo vale mientras
    /// no cambie. `None`: no se le puede pedir nada.
    pub fn sesion_psp(&self) -> Option<u32> {
        a_los_dos!(self, m => m.sesion_psp())
    }

    /// El PSP carga una pieza que no va en el arranque: su lugar y su estado.
    pub fn cargar_aparte(&self, mem: &dyn MemoriaVideo, tipo: u32, datos: &[u8]) -> R<(u64, u32)> {
        a_los_dos!(self, m => m.cargar_aparte(mem, tipo, datos))
    }

    pub fn probar(&self, mem: &dyn MemoriaVideo, recuperado: &Cell<bool>) -> Vec<(String, R<String>)> {
        a_los_dos!(self, m => gpu::probar(&**m, mem, recuperado))
    }
}

impl Anillos for Motores {
    fn anillo(&self, motor: Motor) -> Option<&dyn Anillo> {
        Motores::anillo(self, motor)
    }

    fn generacion(&self) -> Option<Gen> {
        match self {
            Motores::Renoir(_) => None,
            Motores::General(m) => Some(m.generacion().perfil.gen_),
        }
    }
}

impl Grafica for Motores {
    fn anillo(&self, motor: Motor) -> Option<&dyn Anillo> {
        self.anillo_de_clientes(motor)
    }

    fn espacio_nuevo(&self) -> R<Box<dyn EspacioGpu>> {
        Motores::espacio_nuevo(self)
    }

    fn fallos_de(&self, vmid: u32) -> Vec<String> {
        self.tomar_fallos(vmid).iter().map(|f| f.texto()).collect()
    }

    fn recuperar(&self, motor: Motor) -> R<String> {
        Motores::recuperar(self, motor)
    }

    fn forma(&self) -> R<Forma> {
        match self {
            Motores::Renoir(_) => Ok(Forma::default()),
            Motores::General(m) => m.forma(),
        }
    }
}
