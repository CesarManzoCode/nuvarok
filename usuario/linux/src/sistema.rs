//! Identidad, límites, tiempo y lo que un programa pregunta de la máquina.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

pub mod energia;
pub mod identidad;
pub mod llamadas;
pub mod sudo;
pub mod vdso;

pub use llamadas::atender;

use crate::procesos::espacios::Id;

/// Credenciales de un hilo. Se cambian poniendo unas nuevas, nunca editándolas.
#[derive(Clone)]
pub struct Credenciales {
    pub uid: u32,
    pub euid: u32,
    pub suid: u32,
    pub fsuid: u32,
    pub gid: u32,
    pub egid: u32,
    pub sgid: u32,
    pub fsgid: u32,
    pub grupos: Vec<u32>,
    /// Permitidas, efectivas, heredables, límite y ambiente (un bit cada una).
    pub capacidades: [u64; 5],
    /// `PR_SET_KEEPCAPS`: dejar de ser root no quita las permitidas.
    pub conserva_capacidades: bool,
    /// Con lo que se llega a los archivos: el servicio `archivos` aplica la
    /// identidad de esta conexión, que siempre es la de `fsuid` y `fsgid`.
    pub archivos: Arc<archivos::Cliente>,
    /// Viene del sudo o de un super sudo levantado: puede ser cualquiera (conexión de root).
    pub raiz: Option<Arc<archivos::Cliente>>,
    /// El sudo que abrió un programa (`sudo::elevar`): `ancla` lo retira cuando
    /// se sueltan las últimas credenciales que salen de él.
    pub sudo: Option<Arc<sudo::Abierto>>,
    /// Su espacio de usuario; `None` = el de la distribución.
    pub espacio: Option<Arc<crate::procesos::espacios::EspacioUsuario>>,
}

impl Credenciales {
    pub fn es_del_grupo(&self, gid: u32) -> bool {
        self.fsgid == gid || self.grupos.contains(&gid)
    }

    /// Tiene efectiva la capacidad `n` (`CAP_*`) sobre la distribución: las de
    /// un espacio de usuario aparte no cuentan.
    pub fn puede(&self, n: u32) -> bool {
        self.espacio.is_none() && self.puede_en_su_espacio(n)
    }

    /// Como `puede`, sobre un archivo de ese dueño y grupo: en un espacio de
    /// usuario aparte cuentan las suyas si los dos están en su mapa. Vale para los
    /// sistemas en memoria; los permisos del disco los decide `archivos`.
    pub fn puede_con(&self, n: u32, dueno: u32, grupo: u32) -> bool {
        self.puede_en_su_espacio(n)
            && self.espacio.as_ref().is_none_or(|e| e.visto(Id::Uid, dueno).is_some() && e.visto(Id::Gid, grupo).is_some())
    }

    /// Tiene efectiva la capacidad `n` sobre lo que es de su espacio de usuario.
    pub fn puede_en_su_espacio(&self, n: u32) -> bool {
        self.capacidades[1] & 1 << n != 0
    }
}

/// `RLIMIT_*`.
pub mod limite {
    pub const PROCESADOR: usize = 0;
    pub const ARCHIVO: usize = 1;
    pub const DATOS: usize = 2;
    pub const PILA: usize = 3;
    pub const VOLCADO: usize = 4;
    pub const RESIDENTE: usize = 5;
    pub const PROCESOS: usize = 6;
    pub const DESCRIPTORES: usize = 7;
    pub const FIJADA: usize = 8;
    pub const ESPACIO: usize = 9;
    pub const CANDADOS: usize = 10;
    pub const SENALES: usize = 11;
    pub const COLAS: usize = 12;
    pub const NICE: usize = 13;
    pub const TIEMPO_REAL: usize = 14;
    pub const TIEMPO_REAL_US: usize = 15;
    pub const CUANTOS: usize = 16;
    pub const INFINITO: u64 = u64::MAX;
}

/// Límite actual y máximo de cada `RLIMIT_*`.
#[derive(Clone, Copy, Debug)]
pub struct Limites(pub [(u64, u64); limite::CUANTOS]);

impl Default for Limites {
    fn default() -> Limites {
        let mut l = [(limite::INFINITO, limite::INFINITO); limite::CUANTOS];
        l[limite::PILA] = (8 << 20, limite::INFINITO);
        l[limite::VOLCADO] = (0, limite::INFINITO);
        l[limite::DESCRIPTORES] = (1024, 524_288);
        l[limite::FIJADA] = (8 << 20, 8 << 20);
        l[limite::COLAS] = (819_200, 819_200);
        l[limite::NICE] = (0, 0);
        l[limite::TIEMPO_REAL] = (0, 0);
        Limites(l)
    }
}

/// `ITIMER_*` y los de `timer_create`, por proceso.
#[derive(Default)]
pub struct RelojesProceso {
    pub intervalos: [Option<crate::senales::relojes::Intervalo>; 3],
    pub propios: Vec<Option<Arc<crate::senales::relojes::Reloj>>>,
}

/// Lo que contesta `uname`.
pub const VERSION: &str = "6.12.0-nuvarok";

/// El nombre de la máquina (`sistema.nombre` de la configuración).
pub fn nombre_equipo() -> String {
    llamadas::configuracion("sistema.nombre").filter(|n| !n.is_empty()).unwrap_or_else(|| String::from("nuvarok"))
}
