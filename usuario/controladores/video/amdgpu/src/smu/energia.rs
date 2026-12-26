//! Lo que se puede medir en las gráficas que no van por el camino de Cezanne,
//! sin su microcódigo ni su motor gráfico: en las integradas, la tabla de
//! medidas del procesador de energía, que el firmware de la máquina ya dejó
//! andando; en las tarjetas, el sensor y el ventilador del bloque térmico
//! (THM). Datos: `docs/investigacion/externa/I-087.md`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::video::Medidas;

use super::v12::{TABLA_LARGO, hablar};
use crate::base::chips::Version;
use crate::base::memoria::{BuferVideo, Memorias};
use crate::gpu::registros::{Reg, sacar32};
use crate::interfaz::{Bloque, Bufer, Falla, MemoriaVideo, R, Registros};

/// Mensaje, argumento y respuesta.
type Buzon = (Reg, Reg, Reg);

const fn mp1(segmento: usize, registro: u32) -> Reg {
    Reg(Bloque::Mp1, segmento, registro)
}

/// C2PMSG 66, 82 y 90, el buzón de casi todas.
const fn buzon(segmento: usize) -> Buzon {
    (mp1(segmento, 0x282), mp1(segmento, 0x292), mp1(segmento, 0x29a))
}

/// Mendocino usa C2PMSG 2, 34 y 33, en otro lugar.
const BUZON_MENDOCINO: Buzon = (mp1(0, 0xea_e142), mp1(0, 0xea_e262), mp1(0, 0xea_e261));

const VERSION: u32 = 2;
/// Número de la tabla de medidas en todas las integradas.
const TABLA_MEDIDAS: u32 = 7;

/// Los números de los mensajes para traer una tabla.
struct Ordenes {
    interfaz: u32,
    alta: u32,
    baja: u32,
    traer: u32,
}

/// Dónde está cada medida, en números de 16 bits. Los relojes van en MHz, las
/// temperaturas en centésimas de grado y el consumo en mW.
struct Lugares {
    grafico: usize,
    memoria: usize,
    actividad: usize,
    /// La actividad viene en centésimas de por ciento y no en por ciento.
    centesimas: bool,
    temperatura_grafica: usize,
    temperatura_soc: usize,
    consumo: usize,
    /// El consumo ocupa dos números.
    consumo_doble: bool,
}

const REMBRANDT: Lugares = Lugares {
    grafico: 0,
    memoria: 4,
    actividad: 6,
    centesimas: true,
    temperatura_grafica: 40,
    temperatura_soc: 41,
    consumo: 43,
    consumo_doble: false,
};
const MENDOCINO: Lugares = Lugares { temperatura_grafica: 14, temperatura_soc: 15, consumo: 17, ..REMBRANDT };
const VAN_GOGH: Lugares = Lugares { centesimas: false, temperatura_grafica: 36, temperatura_soc: 37, consumo: 21, ..REMBRANDT };
/// La de Van Gogh antes de la versión 3 de la interfaz.
const VAN_GOGH_ANTES: Lugares = Lugares { temperatura_grafica: 46, temperatura_soc: 47, consumo: 17, ..VAN_GOGH };
const STRIX: Lugares = Lugares {
    grafico: 55,
    memoria: 104,
    actividad: 57,
    centesimas: true,
    temperatura_grafica: 48,
    temperatura_soc: 49,
    consumo: 96,
    consumo_doble: true,
};
/// Desde esta versión del microcódigo, la actividad de Strix va en por ciento.
const STRIX_POR_CIENTO: u32 = 0x5d_4600;

/// Registros térmicos (THM, segmento 0) de una tarjeta.
#[derive(Clone, Copy)]
struct Termico {
    /// `CG_MULT_THERMAL_STATUS`: los grados están en los bits 17:9.
    temperatura: u32,
    /// `CG_TACH_STATUS`: el período del ventilador, donde consta con qué reloj
    /// se cuenta.
    ventilador: Option<u32>,
}

/// El reloj con que se cuentan las vueltas es de 25 MHz.
const VUELTAS: u64 = 2_500 * 60 * 10_000;

enum Fuente {
    /// Raven, Picasso y Raven 2: sensor propio y dos mensajes.
    Raven,
    Tabla { buzon: Buzon, ordenes: Ordenes, lugares: &'static Lugares, centesimas: bool, bufer: BuferVideo },
    Termico(Termico),
}

pub struct Energia(Fuente);

impl Energia {
    /// Busca cómo medir según la versión del procesador de energía (MP1).
    pub fn nueva(regs: &dyn Registros, memorias: &Memorias, version: Version) -> R<(Energia, String)> {
        let comunes = Ordenes { interfaz: 0x03, alta: 0x0d, baja: 0x0e, traer: 0x0f };
        let (buzon, ordenes, lugares) = match version {
            (10, 0, _) => return Ok((Energia(Fuente::Raven), String::from("sensor y mensajes de Raven"))),
            (11, 5, 0 | 2) => (buzon(0), Ordenes { interfaz: 0x03, alta: 0x10, baja: 0x11, traer: 0x12 }, &VAN_GOGH),
            (13, 0, 1 | 3 | 8) => (buzon(0), comunes, &REMBRANDT),
            (13, 0, 4 | 11) => (buzon(1), comunes, &REMBRANDT),
            (13, 0, 5) => (BUZON_MENDOCINO, Ordenes { interfaz: 25, alta: 11, baja: 12, traer: 13 }, &MENDOCINO),
            (14, 0, 0 | 1 | 4 | 5) => (buzon(0), comunes, &STRIX),
            (9, 0, _) => return Ok(termico(0x5a, None)),
            (11, 0, 0 | 2 | 5 | 7 | 9 | 11 | 12 | 13) => return Ok(termico(0x5f, Some(0x6b))),
            (13, 0, 0 | 7 | 10) => return Ok(termico(0x83, None)),
            (14, 0, 2 | 3) => return Ok(termico(0x0f, None)),
            (a, b, c) => return Err(Falla::nueva(format!("no soportado: medir con un procesador de energía {}.{}.{}", a, b, c))),
        };
        let programa = hablar(regs, buzon, "versión", VERSION, 0)?;
        let interfaz = hablar(regs, buzon, "versión de la interfaz", ordenes.interfaz, 0)?;
        let lugares = if version.0 == 11 && interfaz < 3 { &VAN_GOGH_ANTES } else { lugares };
        let centesimas = lugares.centesimas && !(version.0 == 14 && programa > STRIX_POR_CIENTO);
        let bufer = memorias.reservar_video(TABLA_LARGO, TABLA_LARGO)?;
        let detalle = format!("tabla de medidas del procesador de energía, programa {:#x}, interfaz {}", programa, interfaz);
        Ok((Energia(Fuente::Tabla { buzon, ordenes, lugares, centesimas, bufer }), detalle))
    }

    pub fn medir(&self, regs: &dyn Registros, memorias: &Memorias) -> R<Medidas> {
        let nombre = String::from;
        let mut m = Medidas::default();
        match &self.0 {
            Fuente::Raven => {
                // THM_TCON_CUR_TMP: octavos de grado en 31:21; con el bit 19,
                // la escala empieza en -49.
                let v = regs.leer(Bloque::Thm, 0, 0);
                let resta = if v & 1 << 19 != 0 { 49_000 } else { 0 };
                m.temperaturas.push((nombre("procesador"), (v >> 21) as i32 * 125 - resta));
                for (que, orden) in [("gráficos", 0x2a), ("memoria", 0x2b)] {
                    let mhz = hablar(regs, buzon(0), que, orden, 0)?;
                    m.relojes.push((nombre(que), mhz.saturating_mul(1_000)));
                }
            }
            Fuente::Tabla { buzon, ordenes, lugares, centesimas, bufer } => {
                let d = bufer.direccion();
                hablar(regs, *buzon, "lugar de la tabla, parte alta", ordenes.alta, (d >> 32) as u32)?;
                hablar(regs, *buzon, "lugar de la tabla, parte baja", ordenes.baja, d as u32)?;
                memorias.vaciar_hdp();
                hablar(regs, *buzon, "traer las medidas", ordenes.traer, TABLA_MEDIDAS)?;
                memorias.vaciar_hdp();
                let v: Vec<u32> = (0..53).flat_map(|i| {
                    let p = sacar32(bufer, i * 4);
                    [p & 0xffff, p >> 16]
                }).collect();
                let grados = |i: usize| v[i] as i32 * 10;
                m.temperaturas.push((nombre("gráfica"), grados(lugares.temperatura_grafica)));
                m.temperaturas.push((nombre("procesador"), grados(lugares.temperatura_soc)));
                m.relojes.push((nombre("gráficos"), v[lugares.grafico] * 1_000));
                m.relojes.push((nombre("memoria"), v[lugares.memoria] * 1_000));
                let alto = if lugares.consumo_doble { v[lugares.consumo + 1] << 16 } else { 0 };
                m.potencia_mw = Some(alto | v[lugares.consumo]);
                let actividad = v[lugares.actividad];
                m.uso.push((nombre("gráficos"), if *centesimas { actividad / 10 } else { actividad * 10 }));
            }
            Fuente::Termico(t) => {
                let v = regs.leer(Bloque::Thm, 0, t.temperatura);
                if v == u32::MAX {
                    return Err(Falla::nueva("el sensor de temperatura no contesta"));
                }
                m.temperaturas.push((nombre("gráfica"), (v >> 9 & 0x1ff) as i32 * 1_000));
                if let Some(r) = t.ventilador {
                    // Con 0 no hay lectura del ventilador: no se inventa una.
                    let periodo = regs.leer(Bloque::Thm, 0, r);
                    if periodo != 0 && periodo != u32::MAX {
                        m.ventiladores.push((nombre("gráfica"), (VUELTAS / u64::from(periodo)) as u32));
                    }
                }
            }
        }
        Ok(m)
    }
}

fn termico(temperatura: u32, ventilador: Option<u32>) -> (Energia, String) {
    (Energia(Fuente::Termico(Termico { temperatura, ventilador })), String::from("sensor de temperatura de la tarjeta"))
}
