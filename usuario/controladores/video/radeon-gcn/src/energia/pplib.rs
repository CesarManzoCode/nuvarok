//! Las tablas extendidas de PPLib que necesita el SMC de Southern y Sea
//! Islands con tarjeta: dependencias de voltaje, fugas, video, topes y ULV
//! (`ATOM_PPLIB_*` de `pptable.h`). Se leen aparte de `powerplay.rs`, que da
//! los estados.

use alloc::format;
use alloc::vec::Vec;

use atom::{Atom, Imagen};
use controlador::Fallo;

use crate::mmio::Mmio;
use crate::ordenes::Ordenes;

const POWERPLAY_INFO: usize = 15;
const MAXIMO: usize = 32;

/// Capacidades de la plataforma (`ATOM_PP_PLATFORM_CAP_*`).
pub const CAP_DC: u32 = 32;
pub const CAP_PASOS_DE_VDDC: u32 = 128;
pub const CAP_MVDD: u32 = 4096;
pub const CAP_VDDCI: u32 = 0x8000;
pub const CAP_REGULADOR_CALIENTE: u32 = 0x1_0000;
pub const CAP_EVV: u32 = 0x80_0000;

/// Un reloj en decenas de kHz y los milivoltios que pide (o un identificador
/// de fuga, desde 0xff00).
#[derive(Clone, Copy, Debug)]
pub struct Par {
    pub khz10: u32,
    pub mv: u16,
}

/// Los relojes de video de un nivel y su voltaje.
#[derive(Clone, Copy, Debug)]
pub struct Video {
    pub a: u32,
    pub b: u32,
    pub mv: u16,
}

#[derive(Clone, Copy, Debug)]
pub struct Potencia {
    pub maximo_w: u16,
    pub tdp_w: u16,
    pub configurable_w: u16,
    pub tdc_a: u16,
    pub fuga_baja: u16,
    pub fuga_alta: u16,
}

#[derive(Default)]
pub struct Extendida {
    pub capacidades: u32,
    /// Lo que tarda el regulador en cambiar de voltaje, en microsegundos.
    pub respuesta_us: u16,
    /// El voltaje del estado de muy poco consumo; 0 si la placa no lo tiene.
    pub ulv_mv: u16,
    pub motor: Vec<Par>,
    pub memoria: Vec<Par>,
    pub vddci: Vec<Par>,
    pub mvdd: Vec<Par>,
    /// Los relojes (en decenas de kHz) hasta los que vale cada número de fases
    /// del regulador.
    pub desfase_motor: Vec<u32>,
    pub desfase_memoria: Vec<u32>,
    /// Los pares de voltajes de la tabla de fugas, uno por nivel del motor.
    pub fugas: Vec<(u16, u16, u16)>,
    /// (VCLK, DCLK) de UVD.
    pub uvd: Vec<Video>,
    /// (EVCLK, ECCLK) de VCE.
    pub vce: Vec<Video>,
    pub potencia: Option<Potencia>,
    /// Vatios de la gráfica y temperatura máxima de la tabla PPM.
    pub ppm: Option<(u32, u32)>,
}

fn corta(e: atom::Falla) -> Fallo {
    Fallo::protocolo(format!("PowerPlay: {}", e.texto))
}

struct Lector<'a>(Imagen<'a>);

impl Lector<'_> {
    fn u8(&self, en: usize) -> Result<u8, Fallo> {
        self.0.u8(en).map_err(corta)
    }

    fn u16(&self, en: usize) -> Result<u16, Fallo> {
        self.0.u16(en).map_err(corta)
    }

    fn u32(&self, en: usize) -> Result<u32, Fallo> {
        self.0.u32(en).map_err(corta)
    }

    /// Un reloj de 24 bits: 16 bajos y 8 altos.
    fn u24(&self, en: usize) -> Result<u32, Fallo> {
        Ok(u32::from(self.u16(en)?) | u32::from(self.u8(en.saturating_add(2))?) << 16)
    }

    fn cuantas(&self, en: usize) -> Result<usize, Fallo> {
        let n = usize::from(self.u8(en)?);
        if n > MAXIMO {
            return Err(Fallo::protocolo(format!("PowerPlay: una lista de {n} entradas")));
        }
        Ok(n)
    }

    /// El desplazamiento de una subtabla; `None` si no está.
    fn subtabla(&self, en: usize) -> Result<Option<usize>, Fallo> {
        let d = usize::from(self.u16(en)?);
        Ok((d != 0).then_some(d))
    }

    /// Una tabla de dependencia: cuenta y registros de reloj y voltaje.
    fn dependencia(&self, en: usize) -> Result<Vec<Par>, Fallo> {
        let Some(t) = self.subtabla(en)? else { return Ok(Vec::new()) };
        let n = self.cuantas(t)?;
        (0..n)
            .map(|i| {
                let r = t + 1 + i * 5;
                Ok(Par { khz10: self.u24(r)?, mv: self.u16(r + 3)? })
            })
            .collect()
    }

    /// Una tabla de video: la revisión, los relojes y después los voltajes,
    /// cada uno con su índice de relojes.
    fn video(&self, en: usize) -> Result<Vec<Video>, Fallo> {
        let relojes = en + 1;
        let n_relojes = self.cuantas(relojes)?;
        let limites = relojes + 1 + n_relojes * 6;
        let n = self.cuantas(limites)?;
        (0..n)
            .map(|i| {
                let r = limites + 1 + i * 3;
                let indice = usize::from(self.u8(r + 2)?);
                if indice >= n_relojes {
                    return Err(Fallo::protocolo("PowerPlay: un voltaje de video sin sus relojes"));
                }
                let c = relojes + 1 + indice * 6;
                Ok(Video { a: self.u24(c)?, b: self.u24(c + 3)?, mv: self.u16(r)? })
            })
            .collect()
    }
}

/// Lee la tabla de PPLib. Lo que falte queda vacío; quien lo necesite lo exige.
pub fn leer(atom: &Atom) -> Result<Extendida, Fallo> {
    let t = atom.tabla_datos(POWERPLAY_INFO).map_err(corta)?;
    let l = Lector(Imagen(t.bytes));
    if t.formato < 6 {
        return Err(Fallo::no_soportado(&format!("PowerPlay en el formato {}", t.formato)));
    }
    let largo = usize::from(l.u16(19)?);
    let mut e =
        Extendida { capacidades: l.u32(21)?, ulv_mv: l.u16(15)?, respuesta_us: l.u16(17)?, ..Extendida::default() };
    if largo >= 66 {
        e.motor = l.dependencia(54)?;
        e.vddci = l.dependencia(56)?;
        e.memoria = l.dependencia(58)?;
        e.mvdd = l.dependencia(64)?;
        if let Some(d) = l.subtabla(62)? {
            for i in 0..l.cuantas(d)? {
                let r = d + 1 + i * 8;
                e.desfase_motor.push(l.u24(r + 2)?);
                e.desfase_memoria.push(l.u24(r + 5)?);
            }
        }
    }
    if largo >= 88 {
        if let Some(f) = l.subtabla(78)? {
            for i in 0..l.cuantas(f)? {
                let r = f + 1 + i * 6;
                e.fugas.push((l.u16(r)?, l.u16(r + 2)?, l.u16(r + 4)?));
            }
        }
    }
    let Some(x) = (if largo >= 46 { l.subtabla(44)? } else { None }) else { return Ok(e) };
    // La cabecera extendida crece: cada tabla existe desde cierto tamaño.
    let tam = usize::from(l.u16(x)?);
    let tabla = |minimo: usize, en: usize| -> Result<Option<usize>, Fallo> {
        if tam >= minimo { l.subtabla(x + en) } else { Ok(None) }
    };
    if let Some(v) = tabla(12, 10)? {
        e.vce = l.video(v)?;
    }
    if let Some(u) = tabla(14, 12)? {
        e.uvd = l.video(u)?;
    }
    if let Some(p) = tabla(18, 16)? {
        e.ppm = Some((l.u32(p + 24)?, l.u32(p + 32)?));
    }
    if let Some(p) = tabla(22, 20)? {
        // La revisión 1 en adelante añade el tope de entrega detrás.
        let c = p + 1;
        let maximo_w = if l.u8(p)? > 0 { l.u16(p + 15)? } else { 255 };
        e.potencia = Some(Potencia {
            maximo_w,
            tdp_w: l.u16(c)?,
            configurable_w: l.u16(c + 2)?,
            tdc_a: l.u16(c + 4)?,
            fuga_baja: l.u16(c + 10)?,
            fuga_alta: l.u16(c + 12)?,
        });
    }
    Ok(e)
}

/// Cambia los identificadores de fuga por sus milivoltios y comprueba todo.
pub fn resolver(t: &mut Extendida, mmio: &Mmio, ordenes: &mut Ordenes) -> Result<(), Fallo> {
    let evv = t.capacidades & CAP_EVV != 0;
    let mut conocidos: Vec<(u16, u16)> = Vec::new();
    for p in &t.motor {
        if p.mv >= 0xff00 {
            let mv = if evv {
                u16::try_from(ordenes.voltaje_de_fuga_en_mv(mmio, p.mv, p.khz10)?).unwrap_or(0)
            } else {
                ordenes.voltaje_de_fuga(mmio, p.mv)?
            };
            conocidos.push((p.mv, mv));
        }
    }
    let mut fuga = |mv: &mut u16, maximo: u16| -> Result<(), Fallo> {
        if *mv >= 0xff00 {
            *mv = match conocidos.iter().find(|c| c.0 == *mv) {
                Some(c) => c.1,
                None => ordenes.voltaje_de_fuga(mmio, *mv)?,
            };
        }
        if !(500..=maximo).contains(mv) {
            return Err(Fallo::protocolo(format!("PowerPlay: {mv} mV, fuera de 500 a {maximo}")));
        }
        Ok(())
    };
    for p in t.motor.iter_mut().chain(t.memoria.iter_mut()).chain(t.vddci.iter_mut()) {
        fuga(&mut p.mv, 1400)?;
    }
    for p in &mut t.mvdd {
        fuga(&mut p.mv, 1700)?;
    }
    for v in t.uvd.iter_mut().chain(t.vce.iter_mut()) {
        fuga(&mut v.mv, 1400)?;
    }
    for f in &mut t.fugas {
        // Sin EVV, lo que sigue al primer voltaje es una corriente de fuga.
        let voltajes = if evv { 3 } else { 1 };
        for mv in [&mut f.0, &mut f.1, &mut f.2].into_iter().take(voltajes) {
            if *mv >= 0xff00 {
                fuga(mv, 1400)?;
            }
        }
    }
    Ok(())
}
