//! Lo propio de cada procesador de energía de tarjeta: números de mensaje,
//! tabla de medidas y registros del ventilador. Son datos; el código que los usa
//! es uno solo (`tarjeta`). Fuentes en `docs/investigacion/externa/I-124.md`.

use controlador::familias::video::Perfil;

use crate::base::chips::Version;

/// Traer el mínimo y el máximo de un reloj y ponerle topes.
pub struct Frecuencias {
    pub suave_min: u32,
    pub suave_max: u32,
    pub minimo: u32,
    pub maximo: u32,
}

/// Los mensajes para encender y apagar funciones sueltas del procesador de
/// energía: la máscara entera en uno (Vega 10) o por mitades, baja y alta.
#[derive(Clone, Copy)]
pub enum Funciones {
    Entera { encender: u32, apagar: u32 },
    Mitades { encender: [u32; 2], apagar: [u32; 2] },
}

pub const FUNCIONES_ENTERAS: Funciones = Funciones::Entera { encender: 0x04, apagar: 0x05 };
pub const FUNCIONES_POR_MITADES: Funciones = Funciones::Mitades { encender: [0x08, 0x09], apagar: [0x0a, 0x0b] };

/// Los mensajes de una generación. `None`: esa generación no lo tiene.
pub struct Mensajes {
    pub alta: u32,
    pub baja: u32,
    pub traer: u32,
    /// Reparto según la carga (SetWorkloadMask).
    pub carga: u32,
    /// Los bits de cada perfil en esa máscara: ahorro, automático, rendimiento.
    pub perfiles: [u32; 3],
    pub fijar_potencia: u32,
    pub leer_potencia: Option<u32>,
    pub frecuencias: Option<Frecuencias>,
    /// Permitir y prohibir el apagado solo del motor gráfico.
    pub gfxoff: Option<(u32, u32)>,
    pub entrar_baco: u32,
    pub salir_baco: Option<u32>,
    pub descargar: u32,
    /// Encender y apagar el motor de video, y el argumento del encendido.
    pub video: Option<(u32, u32, u32)>,
    /// Encender y apagar el JPEG.
    pub jpeg: Option<(u32, u32)>,
    pub funciones: Funciones,
    /// Donde el video se enciende con funciones (UVD y VCE): su máscara.
    pub video_funciones: u64,
    /// La función del procesador que gobierna solo el ventilador.
    pub ventilador: Option<u8>,
}

impl Mensajes {
    pub fn carga_de(&self, perfil: Perfil) -> u32 {
        let [ahorro, automatico, rendimiento] = self.perfiles;
        match perfil {
            Perfil::Ahorro => ahorro,
            Perfil::Automatico => automatico,
            Perfil::Rendimiento => rendimiento,
        }
    }
}

/// Las funciones de los relojes de UVD y de VCE, en todas las Vega.
const UVD_Y_VCE: u64 = 1 << 4 | 1 << 5;

/// Máscaras de carga desde Vega 12: por defecto 0, 3D 1, ahorro 2.
const CARGAS: [u32; 3] = [1 << 2, 1 << 0, 1 << 1];

const VEGA10: Mensajes = Mensajes {
    alta: 0x09,
    baja: 0x0a,
    traer: 0x0d,
    carga: 0x07,
    perfiles: [1 << 1, 0, 1 << 0],
    fijar_potencia: 0x08,
    leer_potencia: None,
    frecuencias: None,
    gfxoff: None,
    entrar_baco: 0x1e,
    salir_baco: None,
    descargar: 0x4b,
    video: None,
    jpeg: None,
    funciones: FUNCIONES_ENTERAS,
    video_funciones: UVD_Y_VCE,
    ventilador: Some(25),
};

const VEGA12: Mensajes = Mensajes {
    alta: 0x10,
    baja: 0x11,
    traer: 0x14,
    carga: 0x0e,
    perfiles: CARGAS,
    fijar_potencia: 0x0f,
    leer_potencia: Some(0x53),
    frecuencias: Some(Frecuencias { suave_min: 0x26, suave_max: 0x27, minimo: 0x2a, maximo: 0x2b }),
    gfxoff: Some((0x51, 0x52)),
    entrar_baco: 0x25,
    salir_baco: None,
    descargar: 0x40,
    video: None,
    jpeg: None,
    funciones: FUNCIONES_POR_MITADES,
    video_funciones: UVD_Y_VCE,
    ventilador: Some(24),
};

const VEGA20: Mensajes = Mensajes { salir_baco: Some(0x58), ..VEGA12 };

/// Navi 1x (SMU 11.0).
const NAVI1: Mensajes = Mensajes {
    alta: 0x0e,
    baja: 0x0f,
    traer: 0x12,
    carga: 0x24,
    perfiles: CARGAS,
    fijar_potencia: 0x35,
    leer_potencia: Some(0x36),
    frecuencias: Some(Frecuencias { suave_min: 0x1a, suave_max: 0x1b, minimo: 0x1e, maximo: 0x1f }),
    gfxoff: Some((0x29, 0x2a)),
    entrar_baco: 0x18,
    salir_baco: Some(0x19),
    descargar: 0x32,
    video: Some((0x2b, 0x2c, 1)),
    jpeg: Some((0x2d, 0x2e)),
    funciones: FUNCIONES_POR_MITADES,
    video_funciones: 0,
    ventilador: Some(32),
};

/// SMU 13 y 14 de tarjeta.
const MODERNOS: Mensajes = Mensajes {
    alta: 0x0e,
    baja: 0x0f,
    traer: 0x12,
    carga: 0x24,
    perfiles: CARGAS,
    fijar_potencia: 0x32,
    leer_potencia: Some(0x33),
    frecuencias: Some(Frecuencias { suave_min: 0x19, suave_max: 0x1a, minimo: 0x1d, maximo: 0x1e }),
    gfxoff: Some((0x28, 0x29)),
    entrar_baco: 0x15,
    salir_baco: Some(0x16),
    descargar: 0x2e,
    video: Some((0x2a, 0x2b, 0)),
    jpeg: Some((0x2c, 0x2d)),
    funciones: FUNCIONES_POR_MITADES,
    video_funciones: 0,
    ventilador: Some(30),
};

/// Navi 2x (SMU 11.0.7): como los modernos, con otros números para la carga y
/// para la función del ventilador.
const NAVI2: Mensajes = Mensajes { carga: 0x22, ventilador: Some(32), ..MODERNOS };
const NAVI4: Mensajes = Mensajes { ventilador: Some(29), ..MODERNOS };

/// Dónde está una medida en la tabla: desplazamiento y bytes (2 o 4). Los
/// relojes van en MHz, las temperaturas en grados, el consumo en W, la
/// actividad en por ciento y el ventilador en vueltas por minuto.
#[derive(Clone, Copy)]
pub struct Campo(pub usize, pub u8);

#[derive(Clone, Copy)]
pub struct Formato {
    /// Número de la tabla de medidas.
    pub tabla: u32,
    pub reloj_graficos: Campo,
    pub reloj_memoria: Campo,
    pub borde: Campo,
    pub punto: Campo,
    pub memoria: Campo,
    pub actividad: Campo,
    pub consumo: Campo,
    pub ventilador: Option<Campo>,
}

const fn w(d: usize) -> Campo {
    Campo(d, 2)
}
const fn d(d: usize) -> Campo {
    Campo(d, 4)
}

const F_VEGA12: Formato = Formato {
    tabla: 6,
    reloj_graficos: w(0),
    reloj_memoria: w(10),
    borde: w(36),
    punto: w(38),
    memoria: w(40),
    actividad: w(26),
    consumo: w(34),
    ventilador: None,
};
const F_VEGA20: Formato = Formato { borde: w(38), punto: w(40), memoria: w(42), actividad: w(28), consumo: w(36), ..F_VEGA12 };
const F_NAVI1: Formato = Formato {
    tabla: 6,
    reloj_graficos: w(0),
    reloj_memoria: w(4),
    borde: w(34),
    punto: w(36),
    memoria: w(38),
    actividad: w(24),
    consumo: w(32),
    ventilador: Some(w(62)),
};
const F_NAVI2: Formato = Formato {
    tabla: 5,
    reloj_graficos: d(0),
    reloj_memoria: d(8),
    borde: w(74),
    punto: w(76),
    memoria: w(78),
    actividad: w(64),
    consumo: w(72),
    ventilador: Some(w(102)),
};
/// Desde cierta versión del microcódigo, el ventilador se corre.
const F_NAVI2_NUEVO: Formato = Formato { ventilador: Some(w(122)), ..F_NAVI2 };
const F_13: Formato = Formato {
    tabla: 5,
    reloj_graficos: d(0),
    reloj_memoria: d(8),
    borde: w(120),
    punto: w(122),
    memoria: w(128),
    actividad: w(104),
    consumo: w(116),
    ventilador: Some(w(152)),
};
const F_14: Formato =
    Formato { borde: w(140), punto: w(142), memoria: w(148), actividad: w(124), consumo: w(136), ventilador: Some(w(170)), ..F_13 };

/// Registros del bloque térmico (THM, segmento 0).
#[derive(Clone, Copy)]
pub struct Termico {
    /// `CG_MULT_THERMAL_STATUS`: los grados están en los bits 17:9.
    pub temperatura: u32,
    /// `CG_FDO_CTRL0`; `CTRL1`, `CTRL2` van a continuación.
    pub ventilador: u32,
    /// `CG_TACH_STATUS`: el período de una vuelta.
    pub vueltas: u32,
}

const THM_9: Termico = Termico { temperatura: 0x5a, ventilador: 0x62, vueltas: 0x66 };
const THM_11: Termico = Termico { temperatura: 0x5f, ventilador: 0x67, vueltas: 0x6b };
const THM_13: Termico = Termico { temperatura: 0x83, ventilador: 0x8b, vueltas: 0x8f };
const THM_14: Termico = Termico { temperatura: 0x0f, ventilador: 0x11, vueltas: 0x15 };

pub struct Familia {
    pub nombre: &'static str,
    pub mensajes: &'static Mensajes,
    /// Vega 10 no tiene tabla de medidas.
    pub formato: Option<Formato>,
    pub termico: Termico,
}

/// La familia de una tarjeta por las versiones de MP1 y de GC; `programa` es
/// la versión de su microcódigo.
pub fn familia(mp1: Version, gc: Version, programa: u32) -> Option<Familia> {
    let f = |nombre, mensajes, formato, termico| Some(Familia { nombre, mensajes, formato, termico });
    let navi2 = |desde: u32| Some(if programa >= desde { F_NAVI2_NUEVO } else { F_NAVI2 });
    match (mp1, gc) {
        ((9, 0, _), (9, 0, _)) => f("Vega 10", &VEGA10, None, THM_9),
        ((9, 0, _), (9, 2, _)) => f("Vega 12", &VEGA12, Some(F_VEGA12), THM_9),
        ((11, 0, 2), _) => f("Vega 20", &VEGA20, Some(F_VEGA20), THM_11),
        ((11, 0, 0 | 5 | 9), _) => f("Navi 1x", &NAVI1, Some(F_NAVI1), THM_11),
        ((11, 0, 7), _) => f("Navi 21", &NAVI2, navi2(0x3a_4300), THM_11),
        ((11, 0, 11), _) => f("Navi 22", &NAVI2, navi2(0x41_2d00), THM_11),
        ((11, 0, 12), _) => f("Navi 23", &NAVI2, navi2(0x3b_2300), THM_11),
        ((11, 0, 13), _) => f("Navi 24", &NAVI2, navi2(0x49_1100), THM_11),
        ((13, 0, 0 | 7 | 10), _) => f("Navi 3x", &MODERNOS, Some(F_13), THM_13),
        ((14, 0, 2 | 3), _) => f("Navi 4x", &NAVI4, Some(F_14), THM_14),
        _ => None,
    }
}
