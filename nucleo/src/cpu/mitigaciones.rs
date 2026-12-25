//! Ataques de ejecución especulativa: a cuáles es vulnerable este procesador,
//! qué se hace con cada uno y cómo apagarlo.
//!
//! `decidir()` corre una vez, después de leer CPUID: cruza la tabla de modelos
//! de cada fabricante con lo que el propio procesador declara
//! (IA32_ARCH_CAPABILITIES en Intel, CPUID en AMD) y con las opciones de
//! arranque, y deja el `Plan`. El resto del núcleo solo obedece ese plan.
//! `informe()` da el estado de cada ataque (`llamadas::procesador`). Datos de
//! I-061.
//!
//! Todas se pueden apagar: `mitigaciones=no` las apaga juntas y `nombre=no`
//! una por una, con el nombre de la columna «opción» de `ATAQUES`. Además
//! `tsx=si` deja la memoria transaccional encendida donde se puede apagar.
//!
//! # Lo que el compilador no permite
//!
//! Rust no reescribe saltos indirectos ni retornos en la compilación del
//! núcleo: sin retpolines, sin retornos seguros (SRSO) y sin separar los
//! saltos de media línea (ITS). Donde había otro remedio se usa (IBRS o IBPB
//! en cada entrada, IBRS fijo); donde no, el informe dice que queda abierto.

use core::arch::asm;
use core::fmt;
use core::sync::atomic::Ordering;

use super::caracteristicas::{Caracteristicas, caracteristicas};
use super::msr::{escribir_aqui, leer_aqui};
use super::registros::{self, msr};
use crate::sinc::Una;

// Bits de IA32_ARCH_CAPABILITIES.
const RDCL_NO: u64 = 1 << 0;
const IBRS_ALL: u64 = 1 << 1;
const RSBA: u64 = 1 << 2;
const SSB_NO: u64 = 1 << 4;
const MDS_NO: u64 = 1 << 5;
const PSCHANGE_MC_NO: u64 = 1 << 6;
const TSX_CTRL: u64 = 1 << 7;
const TAA_NO: u64 = 1 << 8;
const MMIO_NO: u64 = 1 << 13 | 1 << 14 | 1 << 15;
const FB_CLEAR: u64 = 1 << 17;
const GDS_CTRL: u64 = 1 << 25;
const GDS_NO: u64 = 1 << 26;
const RFDS_NO: u64 = 1 << 27;
const RFDS_CLEAR: u64 = 1 << 28;
const ITS_NO: u64 = 1 << 62;

// Bits de IA32_SPEC_CTRL.
pub(super) const SPEC_IBRS: u64 = 1 << 0;
const SPEC_STIBP: u64 = 1 << 1;
const SPEC_BHI_DIS_S: u64 = 1 << 10;

// Bits de IA32_MCU_OPT_CTRL.
const SRBDS_APAGADA: u64 = 1 << 0;
const GDS_APAGADA: u64 = 1 << 4;
const GDS_CERRADA: u64 = 1 << 5;

/// DE_CFG de AMD, bit 9: evita Zenbleed sin el microcódigo.
const DE_CFG_ZENBLEED: u64 = 1 << 9;

const ZENBLEED_ARREGLADO: [(u32, u32, u32, u32); 5] = [
    (0x17, 0x31, 0x0, 0x0830_107B),
    (0x17, 0x60, 0x1, 0x0860_010C),
    (0x17, 0x68, 0x1, 0x0860_8107),
    (0x17, 0x71, 0x0, 0x0870_1033),
    (0x17, 0xA0, 0x0, 0x08A0_0009),
];

/// Los ataques, en el orden del informe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Ataque {
    Meltdown,
    SpectreV1,
    SpectreV2,
    Bhi,
    Its,
    Retbleed,
    Srso,
    Ssb,
    L1tf,
    Mds,
    Taa,
    Mmio,
    Rfds,
    Srbds,
    Gds,
    Tsa,
    Zenbleed,
    Div0,
    Multiacierto,
    Vmscape,
}

pub const CANTIDAD: usize = 20;

/// Nombre que se muestra y opción de arranque que lo apaga (vacía si no hay
/// nada que apagar).
const ATAQUES: [(&str, &str); CANTIDAD] = [
    ("Meltdown", "meltdown"),
    ("Spectre v1", ""),
    ("Spectre v2", "spectre_v2"),
    ("BHI", "bhi"),
    ("ITS", ""),
    ("Retbleed", "retbleed"),
    ("SRSO", "srso"),
    ("SSB", "ssb"),
    ("L1TF", ""),
    ("MDS", "mds"),
    ("TAA", "taa"),
    ("MMIO stale data", "mmio"),
    ("RFDS", "rfds"),
    ("SRBDS", "srbds"),
    ("GDS", "gds"),
    ("TSA", "tsa"),
    ("Zenbleed", "zenbleed"),
    ("DIV0", "div0"),
    ("iTLB multihit", ""),
    ("VMSCAPE", ""),
];

/// Cómo queda un ataque en esta máquina.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Estado {
    NoAfecta = 0,
    Mitigado = 1,
    /// Queda una parte abierta (el texto dice cuál).
    Parcial = 2,
    Vulnerable = 3,
    /// La opción de arranque pidió no mitigarlo.
    ApagadoPorOpcion = 4,
}

#[derive(Clone, Copy, Debug)]
pub struct Linea {
    pub nombre: &'static str,
    pub opcion: &'static str,
    pub estado: Estado,
    pub detalle: &'static str,
}

/// Lo que hay que hacer en este procesador.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    /// Meltdown: tablas de páginas separadas para usuario.
    pub aislar: bool,
    /// Valor base de SPEC_CTRL (el que ve usuario, sin SSBD).
    pub spec_ctrl: u64,
    /// Encender IBRS al entrar desde usuario y quitarlo al salir.
    pub ibrs_en_entradas: bool,
    /// IBPB en cada entrada desde usuario.
    pub ibpb_en_entradas: bool,
    /// Borrar el historial de saltos con la secuencia de Intel al entrar.
    pub limpiar_historial: bool,
    /// EFER.AIBRSE.
    pub ibrs_automatico: bool,
    /// IBPB al cambiar de espacio.
    pub ibpb: bool,
    /// Rellenar el predictor de retornos al cambiar de espacio y tras IBPB.
    pub rellenar_retornos: bool,
    /// VERW antes de volver a usuario.
    pub verw: bool,
    /// Una división antes de volver a usuario (Zen 1).
    pub limpiar_divisor: bool,
    apagar_tsx: bool,
    /// `None` si no hay nada que tocar; si no, si se quiere la protección.
    srbds: Option<bool>,
    gds: Option<bool>,
    zenbleed: Option<bool>,
    lineas: [Linea; CANTIDAD],
}

impl Plan {
    /// Bit de IBRS que se agrega a SPEC_CTRL mientras corre el núcleo.
    #[inline]
    pub fn ibrs_del_nucleo(&self) -> u64 {
        if self.ibrs_en_entradas { SPEC_IBRS } else { 0 }
    }

    /// Las entradas normales no bastan: van las de `entradas_blindadas`.
    pub fn entradas_blindadas(&self) -> bool {
        self.aislar
            || self.ibrs_en_entradas
            || self.ibpb_en_entradas
            || self.limpiar_historial
            || self.limpiar_divisor
            || !caracteristicas().rdtscp
    }
}

static PLAN: Una<Plan> = Una::new();

/// El plan de esta máquina.
#[inline]
pub fn plan() -> &'static Plan {
    PLAN.obtener()
}

/// El estado de cada ataque.
pub fn informe() -> &'static [Linea; CANTIDAD] {
    &plan().lineas
}

// Tabla de modelos de Intel: a qué son vulnerables si el procesador no
// declara otra cosa.
const T_SRBDS: u16 = 1 << 0;
const T_MMIO: u16 = 1 << 1;
const T_SBDS: u16 = 1 << 2;
const T_RETBLEED: u16 = 1 << 3;
const T_GDS: u16 = 1 << 4;
const T_RFDS: u16 = 1 << 5;
const T_ITS: u16 = 1 << 6;

/// Modelos de la familia 6: (modelo, último paso, ataques). Gana la primera
/// fila que coincide.
const INTEL: [(u32, u32, u16); 34] = [
    (0x3A, 0xF, T_SRBDS),
    (0x3C, 0xF, T_SRBDS),
    (0x45, 0xF, T_SRBDS),
    (0x46, 0xF, T_SRBDS),
    (0x3F, 0xF, T_MMIO),
    (0x56, 0xF, T_MMIO),
    (0x4F, 0xF, T_MMIO),
    (0x47, 0xF, T_SRBDS),
    (0x3D, 0xF, T_SRBDS),
    (0x55, 0x5, T_MMIO | T_RETBLEED | T_GDS),
    (0x55, 0xF, T_MMIO | T_RETBLEED | T_GDS | T_ITS),
    (0x4E, 0xF, T_MMIO | T_RETBLEED | T_GDS | T_SRBDS),
    (0x5E, 0xF, T_MMIO | T_RETBLEED | T_GDS | T_SRBDS),
    (0x8E, 0xB, T_MMIO | T_RETBLEED | T_GDS | T_SRBDS),
    (0x8E, 0xF, T_MMIO | T_RETBLEED | T_GDS | T_SRBDS | T_ITS),
    (0x9E, 0xC, T_MMIO | T_RETBLEED | T_GDS | T_SRBDS),
    (0x9E, 0xF, T_MMIO | T_RETBLEED | T_GDS | T_SRBDS | T_ITS),
    (0x66, 0xF, T_RETBLEED),
    (0x7E, 0xF, T_MMIO | T_SBDS | T_RETBLEED | T_GDS | T_ITS),
    (0x6C, 0xF, T_MMIO | T_GDS | T_ITS),
    (0x6A, 0xF, T_MMIO | T_GDS | T_ITS),
    (0xA5, 0xF, T_MMIO | T_SBDS | T_RETBLEED | T_GDS | T_ITS),
    (0xA6, 0x0, T_MMIO | T_RETBLEED | T_ITS),
    (0xA6, 0xF, T_MMIO | T_SBDS | T_RETBLEED | T_GDS | T_ITS),
    (0x8C, 0xF, T_GDS | T_ITS),
    (0x8D, 0xF, T_GDS | T_ITS),
    (0x8A, 0xF, T_MMIO | T_SBDS | T_RETBLEED),
    (0xA7, 0xF, T_MMIO | T_RETBLEED | T_GDS | T_ITS),
    (0x9A, 0xF, T_RFDS),
    (0xBA, 0xF, T_RFDS),
    (0xBF, 0xF, T_RFDS),
    (0xBE, 0xF, T_RFDS),
    (0x96, 0xF, T_MMIO | T_SBDS | T_RFDS),
    (0x9C, 0xF, T_MMIO | T_SBDS | T_RFDS),
];

fn tabla_intel(c: &Caracteristicas) -> u16 {
    if !c.es_intel() || c.familia != 6 {
        return 0;
    }
    match c.modelo {
        // Alder Lake y Raptor Lake de escritorio: solo si tienen núcleos Atom.
        0x97 | 0xB7 => return if c.hibrido || tipo_atom(c) { T_RFDS } else { 0 },
        0x86 => return T_MMIO | T_RFDS,
        0x5C | 0x5F | 0x7A => return T_RFDS,
        _ => {}
    }
    INTEL.iter().find(|f| f.0 == c.modelo && c.paso <= f.1).map_or(0, |f| f.2)
}

/// El núcleo que ejecuta es un Atom (CPUID 0x1A EAX[31:24] = 0x20).
fn tipo_atom(c: &Caracteristicas) -> bool {
    c.hoja_maxima >= 0x1A && registros::cpuid(0x1A, 0).eax >> 24 == 0x20
}

/// Atom en orden (Bonnell y Saltwell): no especula.
fn sin_especulacion(c: &Caracteristicas) -> bool {
    c.es_intel() && c.familia == 6 && matches!(c.modelo, 0x1C | 0x26 | 0x27 | 0x35 | 0x36)
}

/// Silvermont, Airmont y Knights: MDS solo por el búfer de escrituras, sin
/// L1TF, SSB ni SWAPGS.
fn silvermont(c: &Caracteristicas) -> bool {
    c.es_intel() && c.familia == 6 && matches!(c.modelo, 0x37 | 0x4D | 0x4A | 0x5A | 0x4C | 0x75 | 0x57 | 0x85)
}

fn goldmont(c: &Caracteristicas) -> bool {
    c.es_intel() && c.familia == 6 && matches!(c.modelo, 0x5C | 0x5F | 0x7A)
}

/// La opción `nombre` dice que no se mitigue.
fn apagada(nombre: &str) -> bool {
    crate::opciones::opcion("mitigaciones") == Some("no") || crate::opciones::opcion(nombre) == Some("no")
}

/// Decide y guarda el plan. Después de `caracteristicas::detectar`, antes de
/// configurar la primera CPU.
pub(super) fn decidir() {
    PLAN.obtener_o_iniciar(|| calcular(caracteristicas()));
}

fn calcular(c: &Caracteristicas) -> Plan {
    let cap = c.capacidades_arch;
    let tabla = tabla_intel(c);
    let amd = c.sigue_a_amd();
    let especula = !sin_especulacion(c);
    let hermanos = c.hilos_por_nucleo > 1;
    let zen1 = c.es_hygon() || c.familia == 0x17 && matches!(c.modelo, 0x00..=0x2F | 0x50..=0x5F);
    let zen2 = c.es_amd() && c.familia == 0x17 && !zen1;

    let mut lineas: [Linea; CANTIDAD] = core::array::from_fn(|i| Linea {
        nombre: ATAQUES[i].0,
        opcion: ATAQUES[i].1,
        estado: Estado::NoAfecta,
        detalle: "este procesador no es vulnerable",
    });
    let mut anotar = |ataque: Ataque, estado: Estado, detalle: &'static str| {
        lineas[ataque as usize].estado = estado;
        lineas[ataque as usize].detalle = detalle;
    };
    let quiere = |ataque: Ataque| !apagada(ATAQUES[ataque as usize].1);
    const POR_OPCION: &str = "apagado por la opción de arranque";

    // Meltdown y L1TF: leer memoria del núcleo por una página que lo prohíbe.
    let meltdown = especula && !amd && cap & RDCL_NO == 0;
    let aislar = meltdown && quiere(Ataque::Meltdown);
    if meltdown {
        if aislar {
            anotar(Ataque::Meltdown, Estado::Mitigado, "tablas de páginas separadas para usuario");
        } else {
            anotar(Ataque::Meltdown, Estado::ApagadoPorOpcion, POR_OPCION);
        }
        if !silvermont(c) && !goldmont(c) {
            anotar(Ataque::L1tf, Estado::Mitigado, "las entradas no presentes de las tablas nunca guardan una dirección");
        }
    }

    if especula {
        anotar(Ataque::SpectreV1, Estado::Mitigado, "LFENCE tras decidir SWAPGS y al abrir la ventana de copias de usuario");
    }

    // Spectre v2: envenenar el predictor de saltos indirectos.
    let v2 = especula && !(c.es_zhaoxin() && c.familia == 7);
    let v2_pedido = v2 && quiere(Ataque::SpectreV2);
    let eibrs = cap & IBRS_ALL != 0 && c.ibrs;
    let retbleed = !c.btc_no
        && (tabla & T_RETBLEED != 0 || cap & RSBA != 0 || c.es_amd() && matches!(c.familia, 0x15..=0x17) || c.es_hygon());
    let mut spec_ctrl = 0;
    let mut ibrs_en_entradas = false;
    let mut ibrs_automatico = false;
    if v2_pedido {
        ibrs_automatico = c.ibrs_automatico;
        if eibrs {
            // El IBRS mejorado ya separa a los hilos hermanos.
            spec_ctrl |= SPEC_IBRS;
        } else if c.stibp && hermanos {
            spec_ctrl |= SPEC_STIBP;
        }
        ibrs_en_entradas = !eibrs && !amd && c.ibrs;
    }
    let ibpb = c.ibpb && v2_pedido;
    if v2 {
        if !v2_pedido {
            anotar(Ataque::SpectreV2, Estado::ApagadoPorOpcion, POR_OPCION);
        } else if ibrs_automatico || eibrs {
            anotar(Ataque::SpectreV2, Estado::Mitigado, "IBRS permanente del procesador e IBPB al cambiar de espacio");
        } else if ibrs_en_entradas {
            anotar(Ataque::SpectreV2, Estado::Mitigado, "IBRS en cada entrada al núcleo e IBPB al cambiar de espacio");
        } else if ibpb {
            anotar(
                Ataque::SpectreV2,
                Estado::Parcial,
                "IBPB al cambiar de espacio y STIBP si hay hilos hermanos; los saltos del núcleo, sin retpolines",
            );
        } else {
            anotar(Ataque::SpectreV2, Estado::Vulnerable, "el microcódigo no trae IBRS ni IBPB");
        }
    }

    // Retbleed: envenenar los retornos.
    let mut ibpb_en_entradas = false;
    if retbleed {
        let pedido = quiere(Ataque::Retbleed);
        if !pedido {
            anotar(Ataque::Retbleed, Estado::ApagadoPorOpcion, POR_OPCION);
        } else if amd && c.ibpb {
            ibpb_en_entradas = true;
            if hermanos && !c.stibp {
                anotar(Ataque::Retbleed, Estado::Parcial, "IBPB en cada entrada; un hilo hermano aún puede influir (sin STIBP)");
            } else {
                anotar(Ataque::Retbleed, Estado::Mitigado, "IBPB en cada entrada al núcleo");
            }
        } else if ibrs_en_entradas || eibrs && v2_pedido {
            anotar(Ataque::Retbleed, Estado::Mitigado, "IBRS");
        } else {
            anotar(Ataque::Retbleed, Estado::Vulnerable, "el microcódigo no trae IBRS ni IBPB");
        }
    }

    // SRSO (Inception): Zen 1 a Zen 4.
    if (c.es_amd() && matches!(c.familia, 0x17 | 0x19 | 0x1A) || c.es_hygon()) && !c.srso_no {
        // En Zen 3 y Zen 4 el remedio completo por IBPB cuesta mucho en cada
        // llamada: solo si se pide.
        if crate::opciones::opcion("srso") == Some("ibpb") && c.ibpb {
            ibpb_en_entradas = true;
        }
        if !quiere(Ataque::Srso) && !ibpb_en_entradas {
            anotar(Ataque::Srso, Estado::ApagadoPorOpcion, POR_OPCION);
        } else if ibpb_en_entradas {
            anotar(Ataque::Srso, Estado::Mitigado, "IBPB en cada entrada al núcleo");
        } else {
            anotar(Ataque::Srso, Estado::Vulnerable, "exige retornos seguros del compilador; «srso=ibpb» lo cierra con IBPB en cada entrada");
        }
    }

    // BHI: el historial de saltos elige un destino viejo aun con IBRS mejorado.
    let mut limpiar_historial = false;
    if c.es_intel() && especula && cap & IBRS_ALL != 0 {
        if !quiere(Ataque::Bhi) {
            anotar(Ataque::Bhi, Estado::ApagadoPorOpcion, POR_OPCION);
        } else if c.bhi_ctrl && c.ibrs {
            spec_ctrl |= SPEC_BHI_DIS_S;
            anotar(Ataque::Bhi, Estado::Mitigado, "BHI_DIS_S");
        } else {
            limpiar_historial = true;
            anotar(Ataque::Bhi, Estado::Mitigado, "borrado del historial de saltos en cada entrada");
        }
    }

    if tabla & T_ITS != 0 && cap & ITS_NO == 0 && !c.bhi_ctrl {
        anotar(Ataque::Its, Estado::Vulnerable, "exige que el compilador mueva los saltos indirectos");
    }

    // SSB: adelantar una lectura a la escritura anterior.
    let ssb = especula
        && !c.ssb_no
        && cap & SSB_NO == 0
        && !silvermont(c)
        && !(amd && matches!(c.familia, 0x0F..=0x12));
    if ssb {
        if super::caracteristicas::ssbd_disponible() {
            anotar(Ataque::Ssb, Estado::Mitigado, "SSBD por hilo, cuando el programa lo pide");
        } else {
            anotar(Ataque::Ssb, Estado::Vulnerable, "el microcódigo no trae SSBD");
        }
    }

    // Búferes internos: MDS, TAA, MMIO y RFDS se limpian con VERW.
    let mds = especula && !amd && !goldmont(c) && cap & MDS_NO == 0;
    let tsx = c.rtm || cap & TSX_CTRL != 0;
    let taa = c.es_intel() && cap & TAA_NO == 0 && tsx;
    let mmio = tabla & T_MMIO != 0 && cap & MMIO_NO != MMIO_NO;
    let rfds = cap & RFDS_NO == 0 && (cap & RFDS_CLEAR != 0 || tabla & T_RFDS != 0);
    let tsa = c.es_amd() && c.familia == 0x19 && !(c.tsa_sq_no && c.tsa_l1_no);
    let mut verw = false;
    let mut con_verw = |ataque: Ataque, limpia: bool, abierto_entre_hermanos: bool| {
        if !quiere(ataque) {
            anotar(ataque, Estado::ApagadoPorOpcion, POR_OPCION);
        } else if !limpia {
            anotar(ataque, Estado::Vulnerable, "el microcódigo no trae el VERW que limpia los búferes");
        } else {
            verw = true;
            if abierto_entre_hermanos {
                anotar(ataque, Estado::Parcial, "VERW al volver a usuario; entre hilos hermanos queda abierto");
            } else {
                anotar(ataque, Estado::Mitigado, "VERW al volver a usuario");
            }
        }
    };
    if mds {
        con_verw(Ataque::Mds, c.md_clear, hermanos);
    }
    if mmio {
        con_verw(Ataque::Mmio, cap & FB_CLEAR != 0 || c.md_clear && cap & MDS_NO == 0, hermanos);
    }
    if rfds {
        con_verw(Ataque::Rfds, cap & RFDS_CLEAR != 0, false);
    }
    if tsa {
        con_verw(Ataque::Tsa, c.verw_limpia, false);
    }
    let tsx_pedida = crate::opciones::opcion("tsx") == Some("si");
    let apagar_tsx = cap & TSX_CTRL != 0 && !tsx_pedida && (!taa || quiere(Ataque::Taa));
    if taa {
        if apagar_tsx {
            anotar(Ataque::Taa, Estado::Mitigado, "memoria transaccional apagada («tsx=si» la deja)");
        } else {
            con_verw(Ataque::Taa, c.md_clear, hermanos);
        }
    }

    // SRBDS y GDS: los cierra el microcódigo; aquí solo se comprueba o se apaga.
    let mut srbds = None;
    if tabla & (T_SRBDS | T_SBDS) != 0 && (c.rdrand || c.rdseed) {
        if c.mcu_opt_ctrl {
            srbds = Some(quiere(Ataque::Srbds));
        }
        match srbds {
            Some(true) => anotar(Ataque::Srbds, Estado::Mitigado, "microcódigo"),
            Some(false) => anotar(Ataque::Srbds, Estado::ApagadoPorOpcion, POR_OPCION),
            None => anotar(Ataque::Srbds, Estado::Vulnerable, "falta el microcódigo que lo corrige"),
        }
    }
    let mut gds = None;
    if tabla & T_GDS != 0 && cap & GDS_NO == 0 && c.avx {
        if cap & GDS_CTRL != 0 {
            gds = Some(quiere(Ataque::Gds));
        }
        match gds {
            Some(true) => anotar(Ataque::Gds, Estado::Mitigado, "microcódigo"),
            Some(false) => anotar(Ataque::Gds, Estado::ApagadoPorOpcion, POR_OPCION),
            None => anotar(Ataque::Gds, Estado::Vulnerable, "falta el microcódigo que lo corrige"),
        }
    }

    let mut zenbleed = None;
    if zen2 && c.avx && !c.hipervisor {
        let microcodigo = super::erratas::arreglado_en(c, &ZENBLEED_ARREGLADO);
        // Con el microcódigo nuevo, el bit de repuesto sobra y se quita.
        zenbleed = Some(!microcodigo && quiere(Ataque::Zenbleed));
        if microcodigo {
            anotar(Ataque::Zenbleed, Estado::Mitigado, "microcódigo");
        } else if quiere(Ataque::Zenbleed) {
            anotar(Ataque::Zenbleed, Estado::Mitigado, "copia de registros vectoriales apagada (DE_CFG)");
        } else {
            anotar(Ataque::Zenbleed, Estado::ApagadoPorOpcion, POR_OPCION);
        }
    }

    let limpiar_divisor = zen1 && quiere(Ataque::Div0);
    if zen1 {
        if limpiar_divisor {
            anotar(Ataque::Div0, if hermanos { Estado::Parcial } else { Estado::Mitigado }, "una división propia antes de volver a usuario; entre hilos hermanos queda abierto");
        } else {
            anotar(Ataque::Div0, Estado::ApagadoPorOpcion, POR_OPCION);
        }
    }

    // iTLB multihit congela la máquina solo desde un huésped que maneja sus
    // propias tablas; el núcleo no virtualiza en Intel.
    if c.es_intel() && c.familia == 6 && cap & PSCHANGE_MC_NO == 0 && especula && !silvermont(c) && !goldmont(c) && c.modelo != 0x86 {
        anotar(Ataque::Multiacierto, Estado::Mitigado, "sin huéspedes en procesadores Intel");
    }
    if amd && c.svm && c.familia >= 0x17 {
        anotar(Ataque::Vmscape, Estado::Vulnerable, "sin IBPB entre un huésped y el programa que lo maneja");
    }

    // Zen 3 en adelante aísla los retornos entre espacios con IBPB; los
    // anteriores e Intel necesitan que el núcleo los pise.
    let rellenar_retornos = v2_pedido && !(c.es_amd() && c.familia >= 0x19);

    Plan {
        aislar,
        spec_ctrl,
        ibrs_en_entradas,
        ibpb_en_entradas,
        limpiar_historial,
        ibrs_automatico,
        ibpb,
        rellenar_retornos,
        verw,
        limpiar_divisor,
        apagar_tsx,
        srbds,
        gds,
        zenbleed,
        lineas,
    }
}

/// Lee, ajusta y escribe un MSR cuyo soporte ya se comprobó; un #GP se dice.
fn ajustar(registro: u32, poner: u64, quitar: u64) {
    let nuevo = leer_aqui(registro).map(|antes| (antes, (antes & !quitar) | poner));
    // SEGURIDAD: son bits de mitigación documentados para este procesador; la
    // IDT ya está cargada y un #GP se repara.
    let bien = nuevo.is_some_and(|(antes, despues)| antes == despues || unsafe { escribir_aqui(registro, despues) });
    if !bien {
        crate::error!("cpu: la CPU {} no admitió la mitigación del MSR {:#x}", super::percpu::indice(), registro);
    }
}

/// Escribe en esta CPU lo que el plan pide por MSR (menos SPEC_CTRL, que lleva
/// `caracteristicas`).
pub(super) fn aplicar_en_esta_cpu() {
    let plan = plan();
    if plan.apagar_tsx {
        // SEGURIDAD: TSX_CTRL existe (ARCH_CAPABILITIES lo anuncia); apagar
        // RTM solo hace abortar toda transacción.
        unsafe { registros::escribir_msr(msr::TSX_CTRL, 0b11) };
    }
    if let Some(proteger) = plan.srbds {
        let (poner, quitar) = if proteger { (0, SRBDS_APAGADA) } else { (SRBDS_APAGADA, 0) };
        ajustar(msr::MCU_OPT_CTRL, poner, quitar);
    }
    if let Some(proteger) = plan.gds {
        // El BIOS puede haberla dejado cerrada, y entonces siempre protege.
        if leer_aqui(msr::MCU_OPT_CTRL).is_some_and(|v| v & GDS_CERRADA == 0) {
            let (poner, quitar) = if proteger { (0, GDS_APAGADA) } else { (GDS_APAGADA, 0) };
            ajustar(msr::MCU_OPT_CTRL, poner, quitar);
        }
    }
    if let Some(encender) = plan.zenbleed {
        let (poner, quitar) = if encender { (DE_CFG_ZENBLEED, 0) } else { (0, DE_CFG_ZENBLEED) };
        ajustar(msr::DE_CFG, poner, quitar);
    }
}

/// Pisa las 32 entradas del predictor de retornos: 32 llamadas cuyo retorno
/// especulado cae en una barrera.
///
/// Con la pila sombra encendida no se hace: las llamadas sin retorno la
/// descuadrarían, y ella ya impide usar un retorno que no sea el verdadero.
#[inline]
pub(super) fn rellenar_retornos() {
    if super::percpu::actual().pila_sombra_encendida.load(Ordering::Relaxed) {
        return;
    }
    // SEGURIDAD: cada llamada deja 8 bytes en la pila, que se recuperan al
    // final sin haberlos leído; el código sale por debajo del bloque.
    unsafe {
        asm!(
            "mov {vueltas:e}, 16",
            "2:",
            "call 3f",
            "4:",
            "pause",
            "lfence",
            "jmp 4b",
            "3:",
            "call 5f",
            "6:",
            "pause",
            "lfence",
            "jmp 6b",
            "5:",
            "add rsp, 16",
            "dec {vueltas:e}",
            "jnz 2b",
            "lfence",
            vueltas = out(reg) _,
        );
    }
}

impl fmt::Display for Estado {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Estado::NoAfecta => "no afecta",
            Estado::Mitigado => "mitigado",
            Estado::Parcial => "mitigado en parte",
            Estado::Vulnerable => "VULNERABLE",
            Estado::ApagadoPorOpcion => "sin mitigar",
        })
    }
}

/// Dice en el registro cada ataque que afecta a este procesador.
pub(super) fn informar() {
    for l in informe().iter().filter(|l| l.estado != Estado::NoAfecta) {
        if matches!(l.estado, Estado::Mitigado) {
            crate::info!("cpu: {}: {} ({})", l.nombre, l.estado, l.detalle);
        } else {
            crate::aviso!("cpu: {}: {}: {}", l.nombre, l.estado, l.detalle);
        }
    }
}
