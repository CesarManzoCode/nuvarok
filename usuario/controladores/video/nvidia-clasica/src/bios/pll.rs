//! Los límites de los PLL (BIT «C») y el cálculo del de cada cabeza (VPLL), que
//! da el reloj de píxel. Datos de hardware tomados de nouveau (I-091).

use alloc::format;

use controlador::Fallo;
use controlador::pci::mmio::Registros;

use super::Bios;
use crate::chip::{Chip, Familia};

/// Identificador del PLL de la cabeza 0 en la tabla de límites; las demás siguen.
pub const VPLL0: u8 = 0x80;

#[derive(Clone, Copy, Debug)]
pub struct Limites {
    /// Registro base del PLL (0 si la tabla no lo da).
    pub registro: u32,
    pub referencia_khz: u32,
    vco_min: u32,
    vco_max: u32,
    entrada_min: u32,
    entrada_max: u32,
    m_min: u8,
    m_max: u8,
    n_min: u8,
    n_max: u8,
    p_min: u8,
    p_max: u8,
}

/// Coeficientes de un PLL: `salida = referencia * (N + fracción) / M / P`.
#[derive(Clone, Copy, Debug)]
pub struct Coeficientes {
    pub n: u32,
    pub fraccion: u32,
    pub m: u32,
    pub p: u32,
}

/// La tabla de límites: dónde empieza, su versión, su cabecera, el largo de
/// cada entrada y cuántas hay.
fn tabla(bios: &Bios) -> Option<(usize, u8, usize, usize, usize)> {
    let c = bios.bit(b'C')?;
    let t = match c.version {
        1 if c.largo >= 10 => usize::from(bios.r16(c.datos + 8)),
        2 if c.largo >= 4 => bios.r32(c.datos) as usize,
        _ => 0,
    };
    (t != 0).then(|| (t, bios.r8(t), usize::from(bios.r8(t + 1)), usize::from(bios.r8(t + 2)), usize::from(bios.r8(t + 3))))
}

/// El identificador del PLL cuyo registro base es `registro`.
pub fn tipo_de_registro(bios: &Bios, registro: u32) -> Option<u8> {
    let (t, version, cabecera, largo, cuantas) = tabla(bios)?;
    if version != 0x30 && version != 0x40 {
        return None;
    }
    (0..cuantas).map(|i| t + cabecera + i * largo).find(|&e| bios.r32(e + 3) == registro).map(|e| bios.r8(e))
}

impl Limites {
    pub fn leer(bios: &Bios, tipo: u8, cristal_khz: u32) -> Result<Limites, Fallo> {
        let mal = |que: &str| Fallo::protocolo(format!("VBIOS: PLL {tipo:#04x}: {que}"));
        let (t, version, cabecera, largo, cuantas) = tabla(bios).ok_or_else(|| mal("sin tabla de límites"))?;
        let e = (0..cuantas)
            .map(|i| t + cabecera + i * largo)
            .find(|&e| bios.r8(e) == tipo)
            .ok_or_else(|| mal("no está en la tabla"))?;
        let khz = |d: usize| u32::from(bios.r16(d)) * 1000;
        let mut l = match version {
            0x30 => {
                let s = usize::from(bios.r16(e + 1));
                Limites {
                    registro: bios.r32(e + 3),
                    referencia_khz: bios.r32(s + 28),
                    vco_min: khz(s),
                    vco_max: khz(s + 2),
                    entrada_min: khz(s + 8),
                    entrada_max: khz(s + 12),
                    n_min: bios.r8(s + 16),
                    n_max: bios.r8(s + 17),
                    m_min: bios.r8(s + 18),
                    m_max: bios.r8(s + 19),
                    p_min: 1,
                    p_max: bios.r8(s + 25),
                }
            }
            0x40 => {
                let s = usize::from(bios.r16(e + 1));
                Limites {
                    registro: bios.r32(e + 3),
                    referencia_khz: khz(e + 9),
                    vco_min: khz(s),
                    vco_max: khz(s + 2),
                    entrada_min: khz(s + 4),
                    entrada_max: khz(s + 6),
                    m_min: bios.r8(s + 8),
                    m_max: bios.r8(s + 9),
                    n_min: bios.r8(s + 10),
                    n_max: bios.r8(s + 11),
                    p_min: bios.r8(s + 12),
                    p_max: bios.r8(s + 13),
                }
            }
            0x50 => Limites {
                registro: 0,
                referencia_khz: khz(e + 1),
                vco_min: khz(e + 5),
                vco_max: khz(e + 7),
                entrada_min: khz(e + 9),
                entrada_max: khz(e + 11),
                m_min: bios.r8(e + 13),
                m_max: bios.r8(e + 14),
                n_min: bios.r8(e + 15),
                n_max: bios.r8(e + 16),
                p_min: bios.r8(e + 17),
                p_max: bios.r8(e + 18),
            },
            v => return Err(mal(&format!("tabla de límites de versión {v:#04x}, desconocida"))),
        };
        if l.referencia_khz == 0 {
            l.referencia_khz = cristal_khz;
        }
        Ok(l)
    }

    /// Los coeficientes sin fracción que más se acercan a `khz` con otra
    /// referencia, para los PLL de los dominios del motor, y lo que dan.
    pub fn calcular_entero(&self, referencia_khz: u32, khz: u32) -> Option<(Coeficientes, u32)> {
        let referencia = u64::from(referencia_khz);
        let khz = u64::from(khz);
        if khz == 0 || referencia == 0 {
            return None;
        }
        let p = (u64::from(self.vco_max) / khz).min(u64::from(self.p_max)).max(u64::from(self.p_min)).max(1);
        let entrada_max = u64::from(self.entrada_max).max(1);
        let entrada_min = u64::from(self.entrada_min).max(1);
        let mut m_desde = (referencia + entrada_max) / entrada_max;
        m_desde = m_desde.max(u64::from(self.m_min)).max(1);
        let m_hasta = ((referencia + entrada_min) / entrada_min).min(u64::from(self.m_max));
        m_desde = m_desde.min(m_hasta);
        let mut mejor: Option<(Coeficientes, u32)> = None;
        for m in m_desde.max(1)..=m_hasta {
            let n = (khz * p * m + referencia / 2) / referencia;
            if n < u64::from(self.n_min) {
                continue;
            }
            if n > u64::from(self.n_max) {
                break;
            }
            let da = referencia * n / m / p;
            if mejor.is_none_or(|(_, antes)| khz.abs_diff(da) < khz.abs_diff(u64::from(antes))) {
                let c = Coeficientes { n: n as u32, fraccion: 0, m: m as u32, p: p as u32 };
                mejor = Some((c, da.min(u64::from(u32::MAX)) as u32));
            }
        }
        mejor
    }

    /// Los coeficientes para `khz`, con la fracción de N que tienen los VPLL.
    pub fn calcular(&self, khz: u32) -> Option<Coeficientes> {
        let referencia = u64::from(self.referencia_khz);
        let khz = u64::from(khz);
        if khz == 0 || referencia == 0 {
            return None;
        }
        let p = (u64::from(self.vco_max) / khz).min(u64::from(self.p_max)).max(u64::from(self.p_min)).max(1);
        let entrada_max = u64::from(self.entrada_max).max(1);
        let entrada_min = u64::from(self.entrada_min).max(1);
        let mut m_desde = (referencia + entrada_max) / entrada_max;
        m_desde = m_desde.max(u64::from(self.m_min)).max(1);
        let m_hasta = ((referencia + entrada_min) / entrada_min).min(u64::from(self.m_max));
        m_desde = m_desde.min(m_hasta);
        for m in m_desde.max(1)..=m_hasta {
            let objetivo = khz * p * m;
            let mut n = objetivo / referencia;
            if objetivo % referencia < referencia / 2 {
                n = n.saturating_sub(1);
            }
            if n < u64::from(self.n_min) {
                continue;
            }
            if n > u64::from(self.n_max) {
                break;
            }
            let resto = objetivo.wrapping_sub(n * referencia);
            let fraccion = (((resto << 13) + referencia / 2) / referencia).wrapping_sub(4096) & 0xffff;
            return Some(Coeficientes { n: n as u32, fraccion: fraccion as u32, m: m as u32, p: p as u32 });
        }
        None
    }
}

/// Programa el reloj de píxel de una cabeza.
pub fn programar_vpll(regs: &Registros, bios: &Bios, chip: &Chip, cabeza: u8, khz: u32) -> Result<(), Fallo> {
    let limites = Limites::leer(bios, VPLL0 + cabeza, chip.cristal_khz)?;
    let c = limites.calcular(khz).ok_or_else(|| {
        Fallo::no_soportado(&format!("cabeza {cabeza}: el PLL no llega a {khz} kHz"))
    })?;
    let coeficientes = c.p << 16 | c.n << 8 | c.m;
    if chip.familia == Familia::Volta {
        let d = usize::from(cabeza) * 0x40;
        regs.escribir32(0x00_ef10 + d, c.fraccion << 16);
        regs.escribir32(0x00_ef04 + d, coeficientes);
    } else {
        let base = limites.registro as usize;
        if base == 0 || base % 4 != 0 || base.saturating_add(0x14) > regs.largo() {
            return Err(Fallo::protocolo(format!(
                "VBIOS: el VPLL de la cabeza {cabeza} dice estar en {base:#x}"
            )));
        }
        regs.cambiar32(base + 0x0c, 0, 0x100);
        regs.escribir32(base + 0x04, coeficientes);
        regs.escribir32(base + 0x10, c.fraccion << 16);
    }
    Ok(())
}
