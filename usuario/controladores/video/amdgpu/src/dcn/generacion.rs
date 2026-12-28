//! En qué se distingue el motor de pantalla de DCE 12 y de cada DCN, además de
//! dónde están sus registros (`tabla`): cuántas partes tiene, sus relojes de
//! referencia, su memoria intermedia y lo que tarda su memoria. `v2_1` pregunta
//! aquí en lugar de suponer que habla con una DCN 2.1.

use core::sync::atomic::{AtomicU32, Ordering};

use super::tabla::{Propios, Sitio, Tabla};
use crate::base::chips::Version;

/// Quién pone los relojes de la pantalla.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FuenteRelojes {
    /// Renoir y Cezanne: el buzón de la SMU 12.
    Smu12,
    /// Raven y Picasso: DISPCLK por el buzón del BIOS de video, y el resto por
    /// el general de la SMU 10. DPPCLK es el mismo DISPCLK.
    Smu10,
    /// Las demás integradas: el buzón del BIOS de video, con sus mensajes.
    Buzon,
    /// Rembrandt de escritorio (3.1.5): otro buzón, con la orden por el índice.
    BuzonIndirecto,
    /// DCE 12: las órdenes del BIOS de video.
    Atom,
    /// Navi 1x: la SMU sube el voltaje y el divisor se pone a mano.
    Divisor,
    /// Las demás tarjetas: el buzón de la pantalla. Los números son los de
    /// DISPCLK, DPPCLK y DCFCLK en esa SMU.
    Tarjeta(u32, u32, u32),
}

/// Lo que tarda la memoria, en microsegundos.
#[derive(Clone, Copy, Debug)]
pub struct Demoras {
    pub urgente: u32,
    pub salir: u32,
    pub entrar: u32,
    pub cambio: u32,
}

#[derive(Debug)]
pub struct Generacion {
    pub version: Version,
    /// Tuberías, y con ellas mezcladores, ajustes finales y tiempos.
    pub tuberias: usize,
    pub codificadores: usize,
    pub compresores: usize,
    /// Tuberías que el fabricante anuló, un bit por cada una.
    pub malas: u32,
    /// Reloj de referencia del lector de memoria.
    pub ref_khz: u32,
    /// Reloj de referencia de DisplayPort.
    pub ref_dp_khz: u32,
    /// Oscilador del que salen los relojes de pantalla.
    pub oscilador_khz: u32,
    /// Memoria intermedia de cada tubería, en bytes.
    pub intermedia: u64,
    /// `None` en las DCN 2.1, que se programan tal cual.
    pub propios: Option<&'static Propios>,
    pub relojes: FuenteRelojes,
    /// `None`: las cuentas propias de Renoir y Cezanne.
    pub demoras: Option<Demoras>,
    /// Lo último que concedió el procesador de energía (DISPCLK y DPPCLK, en
    /// kHz) en los chips donde no se puede medir.
    concedidos: [AtomicU32; 2],
}

/// La de Renoir y Cezanne, la que se tiene cuando nadie dice otra cosa.
pub static CEZANNE: Generacion = Generacion {
    version: (2, 1, 0),
    tuberias: 4,
    codificadores: 5,
    compresores: 3,
    malas: 0,
    ref_khz: 48_000,
    ref_dp_khz: 600_000,
    oscilador_khz: 3_600_000,
    intermedia: 164 * 1024,
    propios: None,
    relojes: FuenteRelojes::Smu12,
    demoras: None,
    concedidos: [AtomicU32::new(0), AtomicU32::new(0)],
};

/// Trozos de 64 KiB de memoria intermedia que se dan a cada tubería en las
/// versiones donde se reparte.
pub const TROZOS_INTERMEDIA: u32 = 3;
const TROZO: u64 = 64 * 1024;

impl Generacion {
    /// La de una versión que se conoce por su tabla, o `None`.
    pub fn de(version: Version, tabla: &'static Tabla) -> Option<Generacion> {
        use FuenteRelojes::{Atom, Buzon, BuzonIndirecto, Divisor, Smu10, Tarjeta};
        let (tuberias, codificadores, compresores) = match version {
            (12, ..) => (6, 6, 0),
            (1, 0, 0) => (4, 4, 0),
            (1, 0, 1) => (3, 3, 0),
            (2, 0, _) | (3, 0, 0) => (6, 6, 6),
            (3, 0, 1) => (4, 4, 3),
            (3, 0, 2) => (5, 5, 5),
            (3, 0, 3) => (2, 2, 2),
            (3, 1, 2 | 5 | 6) => (4, 5, 3),
            (3, 1, 4) | (3, 2, _) | (3, 5, _) | (3, 6, _) => (4, 5, 4),
            (4, 1, _) => (4, 4, 4),
            _ => return None,
        };
        let (relojes, ref_dp_khz, oscilador_khz) = match version {
            (12, 0, _) => (Atom, 600_000, 3_600_000),
            (12, ..) => (Atom, 625_000, 3_600_000),
            (1, ..) => (Smu10, 600_000, 3_600_000),
            (2, 0, _) => (Divisor, 700_000, 3_850_000),
            (3, 0, 1) => (Buzon, 600_000, 3_600_000),
            (3, 0, _) => (Tarjeta(9, 10, 8), 730_000, 3_650_000),
            (3, 1, 5) => (BuzonIndirecto, 600_000, 3_600_000),
            (3, 1, _) | (3, 5, _) | (3, 6, _) => (Buzon, 600_000, 3_600_000),
            (3, 2, _) => (Tarjeta(8, 9, 11), 716_666, 4_300_000),
            _ => (Tarjeta(6, 7, 9), 720_000, 4_500_000),
        };
        // Las demoras son las mayores de las que AMD publica para cada una.
        let demoras = match version {
            // En DCE 12 no se usan: sus marcas son las más holgadas.
            (1 | 12, ..) => Demoras { urgente: 4, salir: 17, entrar: 19, cambio: 17 },
            (2, 0, _) | (3, 0, 0 | 2 | 3) => Demoras { urgente: 4, salir: 36, entrar: 40, cambio: 404 },
            (3, 2, _) | (4, 1, _) => Demoras { urgente: 4, salir: 43, entrar: 50, cambio: 400 },
            _ => Demoras { urgente: 4, salir: 31, entrar: 33, cambio: 34 },
        };
        let intermedia = match version {
            (1 | 12, ..) | (2, 0, _) => 164 * 1024,
            (3, 0, _) => 184 * 1024,
            _ => u64::from(TROZOS_INTERMEDIA) * TROZO,
        };
        Some(Generacion {
            version,
            tuberias,
            codificadores,
            compresores,
            malas: 0,
            ref_khz: 48_000,
            ref_dp_khz,
            oscilador_khz,
            intermedia,
            propios: Some(&tabla.propios),
            relojes,
            demoras: Some(demoras),
            concedidos: [AtomicU32::new(0), AtomicU32::new(0)],
        })
    }

    /// Es esta DCN o una posterior. La DCE 12, pese a su número, es anterior a todas.
    pub fn desde(&self, version: Version) -> bool {
        self.version.0 != 12 && self.version >= version
    }

    /// La tubería (y sus tiempos) existe en este chip.
    pub fn sirve(&self, i: usize) -> bool {
        i < self.tuberias && self.malas >> i & 1 == 0
    }

    pub fn concedidos(&self) -> (u32, u32) {
        (self.concedidos[0].load(Ordering::Relaxed), self.concedidos[1].load(Ordering::Relaxed))
    }

    pub fn anotar_concedido(&self, cual: usize, khz: u32) {
        if let Some(c) = self.concedidos.get(cual) {
            c.store(khz, Ordering::Relaxed);
        }
    }

    /// Un registro que en la DCN 2.1 no existe, si esta versión lo tiene.
    pub fn propio(&self, cual: impl Fn(&Propios) -> Sitio) -> Option<Sitio> {
        self.propios.map(cual).filter(|s| s.1 != 0)
    }

    /// `OTG_GLOBAL_CONTROL2`, donde desde la 3.0 se elige qué cerrojo obedece
    /// cada salida.
    pub fn cerrojo_de_salida(&self) -> Option<Sitio> {
        let r = match self.version {
            v if v < (3, 0, 0) || v.0 == 12 => return None,
            (3, 1, 4) | (3, 2, _) => 0x1b91,
            v if v >= (3, 5, 0) => 0x1b90,
            _ => 0x1b92,
        };
        Some(Sitio(2, r, 0x80))
    }

    /// `DP_STEER_FIFO` donde además hay que encenderla (bit 0).
    pub fn cola_dp(&self) -> Option<Sitio> {
        (self.version.0 == 4).then_some(Sitio(2, 0x2123, 0x124))
    }

    /// `DCHUBP_CNTL`, por el bit de pedidos sin tope, que en la 2.1 no existe.
    pub fn control_de_tuberia(&self) -> Option<Sitio> {
        match self.version {
            (12, ..) => None,
            (4, 1, _) => Some(Sitio(2, 0x5f4, 0xdc)),
            v if v >= (3, 1, 2) => Some(Sitio(2, 0x5f3, 0xdc)),
            _ => None,
        }
    }
}
