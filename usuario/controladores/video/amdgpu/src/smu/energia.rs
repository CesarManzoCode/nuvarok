//! Lo que se puede medir en las gráficas que no van por el camino de Cezanne,
//! sin su microcódigo ni su motor gráfico: en las integradas, la tabla de
//! medidas del procesador de energía, que el firmware de la máquina ya dejó
//! andando; en las tarjetas, lo de `tarjeta`. Datos:
//! `docs/investigacion/externa/I-087.md` e I-124.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::video::{Medidas, Perfil};

pub use super::tarjeta::{Reloj, Ventilacion};
use super::tarjeta::Tarjeta;
use super::v12::{TABLA_LARGO, hablar};
use super::video::CorrienteVideo;
use crate::base::chips::Version;
use crate::base::memoria::{BuferVideo, Memorias};
use crate::gpu::registros::{Reg, sacar32};
use crate::interfaz::{Bloque, Bufer, Falla, MemoriaVideo, R, Registros};

/// Mensaje, argumento y respuesta.
pub(crate) type Buzon = (Reg, Reg, Reg);

const fn mp1(segmento: usize, registro: u32) -> Reg {
    Reg(Bloque::Mp1, segmento, registro)
}

/// C2PMSG 66, 82 y 90, el buzón de casi todas.
pub(crate) const fn buzon(segmento: usize) -> Buzon {
    (mp1(segmento, 0x282), mp1(segmento, 0x292), mp1(segmento, 0x29a))
}

/// La 13.0.5 usa C2PMSG 2, 34 y 33, en otro lugar.
const BUZON_13_0_5: Buzon = (mp1(0, 0xea_e142), mp1(0, 0xea_e262), mp1(0, 0xea_e261));

/// Mensajes de la SMU de Raven, Picasso y Raven 2 para el motor de video.
const RAVEN_APAGAR_VIDEO: u32 = 0x0b;
const RAVEN_ENCENDER_VIDEO: u32 = 0x0c;
/// Y para que el motor gráfico se apague solo (GFXOFF), o no.
const RAVEN_PERMITIR_GFXOFF: u32 = 0x07;
const RAVEN_NEGAR_GFXOFF: u32 = 0x08;
/// `PWR_MISC_CNTL_STATUS` (el bloque PWR empieza 0x200 palabras después de
/// SMUIO): en los bits 2:1, con 2 el motor gráfico está encendido.
const RAVEN_GFXOFF_ESTADO: Reg = Reg(Bloque::Smuio, 0, 0x200 + 0x183);

/// El buzón por el que se le habla a cada procesador de energía.
pub(crate) const fn buzon_de(mp1_version: Version) -> Buzon {
    match mp1_version {
        (13, 0, 4 | 11) => buzon(1),
        (13, 0, 5) => BUZON_13_0_5,
        // Navi 4x: los mismos C2PMSG, en otro segmento.
        (14, 0, 2 | 3) => (mp1(1, 0x82), mp1(1, 0x92), mp1(1, 0x9a)),
        _ => buzon(0),
    }
}

pub(super) const VERSION: u32 = 2;
pub(super) const TABLA_MEDIDAS_LARGO: usize = TABLA_LARGO;
/// Número de la tabla de medidas en todas las integradas.
const TABLA_MEDIDAS: u32 = 7;

/// Los números de los mensajes para traer una tabla.
struct Ordenes {
    interfaz: u32,
    alta: u32,
    baja: u32,
    traer: u32,
    /// Permitir y prohibir GFXOFF.
    gfxoff: (u32, u32),
    /// Encender y apagar el motor de video.
    video: (u32, u32),
    /// Encender y apagar el JPEG.
    jpeg: (u32, u32),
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
const V13_0_5: Lugares = Lugares { temperatura_grafica: 14, temperatura_soc: 15, consumo: 17, ..REMBRANDT };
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

enum Fuente {
    /// Raven, Picasso y Raven 2: sensor propio y dos mensajes.
    Raven,
    Tabla { buzon: Buzon, ordenes: Ordenes, lugares: &'static Lugares, centesimas: bool, bufer: BuferVideo },
    Tarjeta(Tarjeta),
}

pub struct Energia(Fuente);

impl Energia {
    /// Busca cómo medir según la versión del procesador de energía (MP1); la
    /// de gráficos distingue a las tarjetas que comparten la de MP1.
    pub fn nueva(regs: &dyn Registros, memorias: &Memorias, version: Version, gc: Version) -> R<(Energia, String)> {
        const fn ordenes(gfxoff: (u32, u32), video: (u32, u32), jpeg: (u32, u32)) -> Ordenes {
            Ordenes { interfaz: 0x03, alta: 0x0d, baja: 0x0e, traer: 0x0f, gfxoff, video, jpeg }
        }
        let (buzon, ordenes, lugares) = match version {
            (10, 0, _) => return Ok((Energia(Fuente::Raven), String::from("sensor y mensajes de Raven"))),
            (11, 5, 0 | 2) => (buzon(0), Ordenes { alta: 0x10, baja: 0x11, traer: 0x12, ..ordenes((0x1d, 0x1e), (0x09, 0x08), (0x27, 0x26)) }, &VAN_GOGH),
            (13, 0, 1 | 3 | 8) => (buzon(0), ordenes((0x19, 0x1a), (0x07, 0x06), (0x22, 0x21)), &REMBRANDT),
            (13, 0, 4 | 11) => (buzon(1), ordenes((0x19, 0x1a), (0x07, 0x06), (0x22, 0x21)), &REMBRANDT),
            (13, 0, 5) => (BUZON_13_0_5, Ordenes { interfaz: 25, alta: 11, baja: 12, traer: 13, gfxoff: (0x16, 0x17), video: (6, 5), jpeg: (19, 18) }, &V13_0_5),
            (14, 0, 0 | 1 | 4 | 5) => (buzon(0), ordenes((0x19, 0x1a), (0x07, 0x06), (0x22, 0x21)), &STRIX),
            _ => {
                let (t, detalle) = Tarjeta::nueva(regs, memorias, version, gc)?;
                return Ok((Energia(Fuente::Tarjeta(t)), detalle));
            }
        };
        let programa = hablar(regs, buzon, "versión", VERSION, 0)?;
        let interfaz = hablar(regs, buzon, "versión de la interfaz", ordenes.interfaz, 0)?;
        let lugares = if version.0 == 11 && interfaz < 3 { &VAN_GOGH_ANTES } else { lugares };
        let centesimas = lugares.centesimas && !(version.0 == 14 && programa > STRIX_POR_CIENTO);
        let bufer = memorias.reservar_video(TABLA_LARGO, TABLA_LARGO)?;
        let detalle = format!("tabla de medidas del procesador de energía, programa {:#x}, interfaz {}", programa, interfaz);
        Ok((Energia(Fuente::Tabla { buzon, ordenes, lugares, centesimas, bufer }), detalle))
    }

    /// Cómo encender el motor de video en el arranque por descubrimiento.
    pub fn video(&self) -> CorrienteVideo {
        match &self.0 {
            Fuente::Tabla { buzon, ordenes: Ordenes { video: (encender, apagar), .. }, .. } => {
                CorrienteVideo::Buzon { buzon: *buzon, encender: *encender, apagar: *apagar, argumento: 0 }
            }
            Fuente::Tarjeta(t) => t.video(),
            Fuente::Raven => {
                CorrienteVideo::Buzon { buzon: buzon(0), encender: RAVEN_ENCENDER_VIDEO, apagar: RAVEN_APAGAR_VIDEO, argumento: 0 }
            }
        }
    }

    /// Cómo encender el JPEG en el arranque por descubrimiento.
    pub fn jpeg(&self) -> CorrienteVideo {
        match &self.0 {
            Fuente::Tabla { buzon, ordenes: Ordenes { jpeg: (encender, apagar), .. }, .. } => {
                CorrienteVideo::Buzon { buzon: *buzon, encender: *encender, apagar: *apagar, argumento: 0 }
            }
            Fuente::Tarjeta(t) => t.jpeg(),
            Fuente::Raven => CorrienteVideo::Ninguna,
        }
    }

    /// En una tarjeta, con su procesador de energía recién puesto en marcha:
    /// vuelve a buscarlo. `None`: no había nada que buscar.
    pub fn reconectar(&mut self, regs: &dyn Registros, memorias: &Memorias) -> Option<R<String>> {
        match &mut self.0 {
            Fuente::Tarjeta(t) => t.conectar(regs, memorias),
            _ => None,
        }
    }

    /// La tarjeta, para lo que solo ellas tienen: límites, relojes, ventilador
    /// y BACO.
    pub fn tarjeta(&mut self) -> R<&mut Tarjeta> {
        match &mut self.0 {
            Fuente::Tarjeta(t) => Ok(t),
            _ => Err(Falla::nueva("no soportado en una gráfica integrada: lo gobierna el firmware de la máquina")),
        }
    }

    pub fn fijar_perfil(&self, regs: &dyn Registros, perfil: Perfil) -> R<()> {
        match &self.0 {
            Fuente::Tarjeta(t) => t.fijar_perfil(regs, perfil),
            _ => Err(Falla::nueva("no soportado: elegir el perfil de una gráfica integrada")),
        }
    }

    pub fn permitir_gfxoff(&self, regs: &dyn Registros, permitir: bool) -> R<()> {
        match &self.0 {
            Fuente::Tarjeta(t) => t.permitir_gfxoff(regs, permitir),
            Fuente::Tabla { buzon, ordenes, .. } => {
                let (si, no) = ordenes.gfxoff;
                hablar(regs, *buzon, "GFXOFF", if permitir { si } else { no }, 0).map(drop)
            }
            Fuente::Raven => {
                let orden = if permitir { RAVEN_PERMITIR_GFXOFF } else { RAVEN_NEGAR_GFXOFF };
                hablar(regs, buzon(0), "GFXOFF", orden, 0)?;
                if !permitir {
                    RAVEN_GFXOFF_ESTADO.esperar(regs, "motor gráfico fuera de GFXOFF", 6, 2 << 1, 500_000)?;
                }
                Ok(())
            }
        }
    }

    /// El trabajo de cada tanto: la curva del ventilador y su seguridad.
    pub fn atender(&mut self, regs: &dyn Registros) -> R<()> {
        match &mut self.0 {
            Fuente::Tarjeta(t) => t.atender(regs),
            _ => Ok(()),
        }
    }

    /// Devuelve a automático lo que se haya tomado.
    pub fn restaurar(&mut self, regs: &dyn Registros) -> R<()> {
        match &mut self.0 {
            Fuente::Tarjeta(t) => t.restaurar(regs),
            _ => Ok(()),
        }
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
            Fuente::Tarjeta(t) => return t.medir(regs, memorias),
        }
        Ok(m)
    }
}
