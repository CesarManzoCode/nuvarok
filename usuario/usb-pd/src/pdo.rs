//! Los objetos de datos de potencia (PDO y APDO), los de petición (RDO) y la
//! elección de lo que se le pide a una fuente sin pasarse de lo que el equipo
//! admite.

use alloc::vec::Vec;

/// Banderas del primer PDO fijo.
pub mod bandera {
    pub const DOBLE_ENERGIA: u32 = 1 << 29;
    /// En una fuente, admite suspensión USB; en un sumidero, pide más que 5 V.
    pub const SUSPENSION_O_MAS: u32 = 1 << 28;
    pub const SIN_LIMITE_EXTERNO: u32 = 1 << 27;
    pub const COMUNICA_USB: u32 = 1 << 26;
    pub const DOBLE_DATOS: u32 = 1 << 25;
    pub const EXTENDIDOS_SIN_TROZOS: u32 = 1 << 24;
    pub const EPR: u32 = 1 << 23;
}

/// Tensión y potencia máximas de SPR.
pub const SPR_MV: u32 = 20_000;
pub const SPR_MW: u32 = 100_000;
/// Lo que da el consumo por omisión de USB sin negociar.
pub const SEGURO_MA: u32 = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pdo {
    /// Un hueco de relleno (en EPR, entre los de SPR y los de EPR).
    Vacio,
    Fija { mv: u32, ma: u32, banderas: u32 },
    Bateria { mv_min: u32, mv_max: u32, mw: u32 },
    Variable { mv_min: u32, mv_max: u32, ma: u32 },
    Pps { mv_min: u32, mv_max: u32, ma: u32 },
    /// AVS de SPR (9–20 V): corriente hasta 15 V y de 15 a 20 V.
    AvsSpr { ma_15: u32, ma_20: u32 },
    AvsEpr { mv_min: u32, mv_max: u32, pdp_w: u32 },
    Desconocido(u32),
}

impl Pdo {
    pub fn leer(v: u32) -> Pdo {
        if v == 0 {
            return Pdo::Vacio;
        }
        let campo = |desde: u32, ancho: u32| (v >> desde) & ((1 << ancho) - 1);
        match v >> 30 {
            0 => Pdo::Fija { mv: campo(10, 10) * 50, ma: campo(0, 10) * 10, banderas: v & 0x3f80_0000 },
            1 => Pdo::Bateria { mv_max: campo(20, 10) * 50, mv_min: campo(10, 10) * 50, mw: campo(0, 10) * 250 },
            2 => Pdo::Variable { mv_max: campo(20, 10) * 50, mv_min: campo(10, 10) * 50, ma: campo(0, 10) * 10 },
            _ => match campo(28, 2) {
                0 => Pdo::Pps { mv_max: campo(17, 8) * 100, mv_min: campo(8, 8) * 100, ma: campo(0, 7) * 50 },
                1 => Pdo::AvsEpr { mv_max: campo(17, 9) * 100, mv_min: campo(8, 8) * 100, pdp_w: campo(0, 8) },
                2 => Pdo::AvsSpr { ma_15: campo(10, 10) * 10, ma_20: campo(0, 10) * 10 },
                _ => Pdo::Desconocido(v),
            },
        }
    }

    pub const fn fija(mv: u32, ma: u32, banderas: u32) -> u32 {
        banderas | ((mv / 50) & 0x3ff) << 10 | ((ma / 10) & 0x3ff)
    }

    /// (tensión mínima, máxima, corriente máxima, potencia máxima).
    pub fn margen(&self) -> Option<(u32, u32, u32, u32)> {
        let mw = |mv: u32, ma: u32| mv.saturating_mul(ma) / 1000;
        Some(match *self {
            Pdo::Fija { mv, ma, .. } => (mv, mv, ma, mw(mv, ma)),
            Pdo::Bateria { mv_min, mv_max, mw } => (mv_min, mv_max, mw.saturating_mul(1000) / mv_max.max(1), mw),
            Pdo::Variable { mv_min, mv_max, ma } | Pdo::Pps { mv_min, mv_max, ma } => (mv_min, mv_max, ma, mw(mv_max, ma)),
            Pdo::AvsSpr { ma_15, ma_20 } => {
                let (tope, ma) = if ma_20 != 0 { (20_000, ma_20) } else { (15_000, ma_15) };
                (9_000, tope, ma, mw(tope, ma))
            }
            Pdo::AvsEpr { mv_min, mv_max, pdp_w } => {
                let w = pdp_w.saturating_mul(1000);
                (mv_min, mv_max, (w.saturating_mul(1000) / mv_max.max(1)).min(5_000), w)
            }
            Pdo::Vacio | Pdo::Desconocido(_) => return None,
        })
    }

    pub fn programable(&self) -> bool {
        matches!(self, Pdo::Pps { .. } | Pdo::AvsSpr { .. } | Pdo::AvsEpr { .. })
    }
}

/// Lo que el equipo admite como sumidero. Sale de lo que declara (ACPI).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Perfil {
    pub mv_max: u32,
    pub ma_max: u32,
    pub mw_max: u32,
    /// Lo que necesita para funcionar del todo: con menos, se marca desajuste.
    pub mw_necesarios: u32,
    /// Admite fuentes programables (PPS y AVS).
    pub programable: bool,
    pub comunica_usb: bool,
    /// Lo declarado por escalón: (mV, mA), en cualquier orden; (0, 0) libre.
    pub escalones: [(u32, u32); 11],
}

impl Perfil {
    /// Sin nada declarado: 5 V y la corriente por omisión.
    pub const fn seguro() -> Perfil {
        let mut escalones = [(0, 0); 11];
        escalones[0] = (5_000, SEGURO_MA);
        Perfil { mv_max: 5_000, ma_max: SEGURO_MA, mw_max: 2_500, mw_necesarios: 0, programable: false, comunica_usb: true, escalones }
    }

    /// La corriente que se admite a `mv`: la declarada en el escalón de esa
    /// tensión o en el primero de más tensión, sin pasar de `ma_max`. Por
    /// encima de todo escalón, nada.
    pub fn ma_a(&self, mv: u32) -> u32 {
        let escalon = self.escalones.iter().filter(|e| e.0 >= mv).min_by_key(|e| e.0);
        escalon.map_or(0, |e| e.1.min(self.ma_max))
    }

    /// Admite más de lo que da SPR: se entra en EPR.
    pub fn quiere_epr(&self) -> bool {
        self.mv_max > SPR_MV && self.mw_max > SPR_MW
    }

    /// El PDP que se anuncia al entrar en EPR, en vatios.
    pub fn pdp_w(&self) -> u8 {
        (self.mw_max / 1000).min(240) as u8
    }

    /// Los PDO de sumidero: 5 V siempre y la tensión más alta que se admite.
    pub fn capacidades(&self, doble_energia: bool, doble_datos: bool) -> Vec<u32> {
        let mut banderas = 0;
        if doble_energia {
            banderas |= bandera::DOBLE_ENERGIA;
        }
        if doble_datos {
            banderas |= bandera::DOBLE_DATOS;
        }
        if self.comunica_usb {
            banderas |= bandera::COMUNICA_USB;
        }
        if self.mv_max > 5_000 {
            banderas |= bandera::SUSPENSION_O_MAS;
        }
        let corriente = |mv: u32| self.ma_a(mv).min(self.mw_max.saturating_mul(1000) / mv).min(5_000);
        let mut lista = alloc::vec![Pdo::fija(5_000, corriente(5_000), banderas)];
        let alta = self.mv_max.min(SPR_MV);
        if alta >= 9_000 {
            lista.push(Pdo::fija(alta, corriente(alta), 0));
        }
        lista
    }
}

/// Lo que se le pide a la fuente.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Peticion {
    /// Posición del PDO, desde 1.
    pub posicion: u8,
    pub mv: u32,
    pub ma: u32,
    pub pdo: u32,
    pub rdo: u32,
    pub programable: bool,
    pub epr: bool,
    /// No alcanza para lo que el equipo necesita.
    pub desajuste: bool,
}

/// Opciones de la petición que no salen del perfil.
#[derive(Clone, Copy, Debug, Default)]
pub struct Contexto {
    /// Tope que puso el usuario, en mV (0 = sin tope).
    pub mv_usuario: u32,
    /// Tope de potencia que puso el usuario, en mW (0 = sin tope).
    pub mw_usuario: u32,
    /// Lo que el cable aguanta, en mA (0 = 3 A, el de cualquier cable).
    pub ma_cable: u32,
    /// Se habla PD 3.x (hay APDO).
    pub revision3: bool,
    pub epr: bool,
}

/// El mejor PDO de `pdos` para `perfil`: el que más potencia da sin pasar de
/// ningún tope; a igual potencia, el de menos tensión; los programables solo si
/// dan más que todos los fijos.
pub fn elegir(pdos: &[u32], perfil: &Perfil, ctx: Contexto) -> Option<Peticion> {
    let mv_tope = if ctx.mv_usuario != 0 { perfil.mv_max.min(ctx.mv_usuario) } else { perfil.mv_max }.max(5_000);
    let mw_tope = if ctx.mw_usuario != 0 { perfil.mw_max.min(ctx.mw_usuario) } else { perfil.mw_max };
    let ma_cable = if ctx.ma_cable == 0 { 3_000 } else { ctx.ma_cable };
    let mut mejor: Option<(u32, bool, u32, usize, u32)> = None; // (mw, fijo, mv, índice, ma)
    for (i, &crudo) in pdos.iter().enumerate().take(11) {
        let pdo = Pdo::leer(crudo);
        let Some((mv_min, mv_max, ma, mw)) = pdo.margen() else { continue };
        let programable = pdo.programable();
        if programable && (!perfil.programable || !ctx.revision3) {
            continue;
        }
        let mv = if programable {
            // Se pide la tensión más alta dentro de ambos márgenes.
            let paso = if matches!(pdo, Pdo::Pps { .. }) { 20 } else { 100 };
            let mv = mv_max.min(mv_tope) / paso * paso;
            if mv < mv_min {
                continue;
            }
            mv
        } else {
            if mv_max > mv_tope {
                continue;
            }
            mv_max
        };
        if mv < 5_000 && !programable {
            continue;
        }
        let ma_pdo = match pdo {
            Pdo::AvsSpr { ma_15, .. } if mv <= 15_000 => ma_15,
            _ => ma,
        };
        let paso_ma = if programable { 50 } else { 10 };
        let toma = ma_pdo.min(perfil.ma_a(mv)).min(ma_cable).min(5_000).min(mw_tope.saturating_mul(1000) / mv.max(1)) / paso_ma * paso_ma;
        let potencia = (mv.saturating_mul(toma) / 1000).min(mw);
        let candidato = (potencia, !programable, mv, i, toma);
        let gana = match mejor {
            None => true,
            Some((p, fijo, v, ..)) => {
                potencia > p || (potencia == p && !programable && (!fijo || mv < v))
            }
        };
        if gana {
            mejor = Some(candidato);
        }
    }
    let (mw, _, mv, i, ma) = mejor?;
    let posicion = (i + 1) as u8;
    let pdo = *pdos.get(i)?;
    let clase = Pdo::leer(pdo);
    let desajuste = perfil.mw_necesarios != 0 && mw < perfil.mw_necesarios;
    let mut comun = u32::from(posicion) << 28 | 1 << 24;
    if desajuste {
        comun |= 1 << 26;
    }
    if perfil.comunica_usb {
        comun |= 1 << 25;
    }
    if ctx.epr || perfil.quiere_epr() {
        comun |= 1 << 22;
    }
    let rdo = match clase {
        Pdo::Pps { .. } => comun | ((mv / 20) & 0xfff) << 9 | ((ma / 50) & 0x7f),
        // AVS pide en pasos de 25 mV, de cuatro en cuatro (100 mV).
        Pdo::AvsSpr { .. } | Pdo::AvsEpr { .. } => comun | ((mv / 100 * 4) & 0xfff) << 9 | ((ma / 50) & 0x7f),
        Pdo::Bateria { .. } => {
            let op = (mw / 250) & 0x3ff;
            comun | op << 10 | op
        }
        _ => {
            let op = (ma / 10) & 0x3ff;
            comun | op << 10 | op
        }
    };
    Some(Peticion { posicion, mv, ma, pdo, rdo, programable: clase.programable(), epr: ctx.epr, desajuste })
}
