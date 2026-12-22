//! Tiempos de pantalla: las tablas normalizadas y las fórmulas que calculan un
//! modo a partir de tamaño y refresco (CVT, CVT de blanqueo reducido y GTF),
//! todo con aritmética entera. Declaración: `docs/declaraciones/video-edid.md`.
//!
//! En un modo entrelazado `alto` y los campos verticales son del cuadro
//! completo (los dos campos), así que `Modo::milihertz` da cuadros por segundo.

mod tablas;

use crate::interfaz::Modo;

const H_POSITIVO: u8 = 1;
const V_POSITIVO: u8 = 2;
const ENTRELAZADO: u8 = 4;

#[allow(clippy::too_many_arguments)]
const fn m(reloj_khz: u32, ancho: u32, h_sinc_inicio: u32, h_sinc_fin: u32, h_total: u32, alto: u32, v_sinc_inicio: u32, v_sinc_fin: u32, v_total: u32, banderas: u8, vic: u8) -> Modo {
    Modo {
        ancho,
        alto,
        reloj_khz,
        h_total,
        h_sinc_inicio,
        h_sinc_fin,
        v_total,
        v_sinc_inicio,
        v_sinc_fin,
        h_positivo: banderas & H_POSITIVO != 0,
        v_positivo: banderas & V_POSITIVO != 0,
        entrelazado: banderas & ENTRELAZADO != 0,
        vic,
        preferido: false,
    }
}

/// La tabla DMT, en el orden en que la publica la norma.
pub fn dmt() -> &'static [Modo] {
    &tablas::DMT
}

/// El modo DMT con ese identificador.
pub fn dmt_por_id(id: u8) -> Option<Modo> {
    let i = tablas::DMT_ID.iter().position(|&x| x == id)?;
    Some(tablas::DMT[i])
}

/// El modo DMT progresivo de ese tamaño y refresco (en hercios enteros),
/// prefiriendo el de blanqueo normal.
pub fn dmt_buscar(ancho: u32, alto: u32, hercios: u32) -> Option<Modo> {
    let mut reducido = None;
    for (modo, id) in tablas::DMT.iter().zip(tablas::DMT_ID.iter()) {
        if modo.ancho != ancho || modo.alto != alto || modo.entrelazado || modo.milihertz().abs_diff(hercios.saturating_mul(1000)) >= 600 {
            continue;
        }
        if !tablas::DMT_REDUCIDOS.contains(id) {
            return Some(*modo);
        }
        reducido = Some(*modo);
    }
    reducido
}

fn indice_cea(vic: u8) -> Option<usize> {
    match vic {
        1..=127 => Some(usize::from(vic) - 1),
        193..=219 => Some(127 + usize::from(vic - 193)),
        _ => None,
    }
}

/// El modo de un código VIC de CTA-861.
pub fn cea(vic: u8) -> Option<Modo> {
    indice_cea(vic).map(|i| tablas::CEA[i])
}

/// Forma de la imagen de un VIC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Forma {
    F4x3,
    F16x9,
    F64x27,
    F256x135,
}

pub fn forma_cea(vic: u8) -> Option<Forma> {
    indice_cea(vic).map(|i| match tablas::CEA_FORMA[i] {
        0 => Forma::F4x3,
        1 => Forma::F16x9,
        2 => Forma::F64x27,
        _ => Forma::F256x135,
    })
}

/// Picosegundos por segundo, por mil (el refresco llega en milihercios).
const CUADRO_PS_POR_MHZ: u64 = 1_000_000_000_000_000;
/// Retorno vertical mínimo de CVT y GTF sin reducir: 550 us.
const RETORNO_PS: u64 = 550_000_000;
/// Blanqueo vertical mínimo de CVT reducido: 460 us.
const BLANQUEO_REDUCIDO_PS: u64 = 460_000_000;
/// Lado mayor y refresco mayor que se calculan; más allá no hay enlace que lo lleve.
const LADO_MAXIMO: u32 = 32_768;
const REFRESCO_MAXIMO_MHZ: u32 = 1_000_000;

/// La duración del cuadro, si lo pedido se puede calcular.
fn cuadro_ps(ancho: u32, alto: u32, milihertz: u32) -> Option<u64> {
    let cabe = (8..=LADO_MAXIMO).contains(&ancho) && (1..=LADO_MAXIMO).contains(&alto);
    if !cabe || !(1000..=REFRESCO_MAXIMO_MHZ).contains(&milihertz) {
        return None;
    }
    Some(CUADRO_PS_POR_MHZ / u64::from(milihertz))
}

/// Líneas del sincronismo vertical de CVT, que dicen la forma de la imagen.
fn sinc_vertical_cvt(ancho: u32, alto: u32) -> u32 {
    let es = |a: u32, b: u32| alto % b == 0 && alto / b * a / 8 * 8 == ancho / 8 * 8;
    if es(4, 3) {
        4
    } else if es(16, 9) {
        5
    } else if es(16, 10) {
        6
    } else if es(5, 4) || es(15, 9) {
        7
    } else {
        10
    }
}

#[allow(clippy::too_many_arguments)]
fn armar(reloj_khz: u64, ancho: u32, h_frente: u32, h_sinc: u32, h_total: u32, alto: u32, v_frente: u32, v_sinc: u32, v_total: u32, h_positivo: bool) -> Modo {
    Modo {
        ancho,
        alto,
        reloj_khz: reloj_khz.min(u64::from(u32::MAX)) as u32,
        h_total,
        h_sinc_inicio: ancho + h_frente,
        h_sinc_fin: ancho + h_frente + h_sinc,
        v_total,
        v_sinc_inicio: alto + v_frente,
        v_sinc_fin: alto + v_frente + v_sinc,
        h_positivo,
        v_positivo: !h_positivo,
        entrelazado: false,
        vic: 0,
        preferido: false,
    }
}

/// CVT 1.2, progresivo y sin márgenes; `reducido` usa la primera versión del
/// blanqueo reducido. Con datos imposibles devuelve un modo en cero.
pub fn cvt(ancho: u32, alto: u32, milihertz: u32, reducido: bool) -> Modo {
    let Some(cuadro) = cuadro_ps(ancho, alto, milihertz) else { return Modo::default() };
    let celdas = ancho / 8 * 8;
    let sinc = sinc_vertical_cvt(ancho, alto);
    if reducido {
        if cuadro <= BLANQUEO_REDUCIDO_PS {
            return Modo::default();
        }
        let linea = ((cuadro - BLANQUEO_REDUCIDO_PS) / u64::from(alto)).max(1);
        let blanqueo = ((BLANQUEO_REDUCIDO_PS / linea) as u32 + 1).max(3 + sinc + 6);
        let v_total = alto + blanqueo;
        let h_total = ancho + 160;
        let reloj = u64::from(milihertz) * u64::from(v_total) * u64::from(h_total) / 1_000_000 / 250 * 250;
        return armar(reloj, ancho, 48, 32, h_total, alto, 3, sinc, v_total, true);
    }
    if cuadro <= RETORNO_PS {
        return Modo::default();
    }
    let linea = ((cuadro - RETORNO_PS) / u64::from(alto + 3)).max(1);
    let retorno = ((RETORNO_PS / linea) as u32 + 1).max(sinc + 6);
    let v_total = alto + retorno + 3;
    // Ciclo de trabajo del blanqueo en millonésimas de por ciento: 30 - 300·línea/1000 us.
    let ciclo = 30_000_000u64.saturating_sub(linea.saturating_mul(3) / 10).max(20_000_000);
    let h_blanqueo = (u64::from(celdas) * ciclo / (100_000_000 - ciclo) / 16 * 16) as u32;
    let h_total = ancho + h_blanqueo;
    let reloj = u64::from(h_total) * 1_000_000_000 / linea / 250 * 250;
    let h_sinc = h_total * 8 / 100 / 8 * 8;
    let h_frente = (h_blanqueo / 2).saturating_sub(h_sinc);
    armar(reloj, ancho, h_frente, h_sinc, h_total, alto, 3, sinc, v_total, false)
}

/// CVT con la segunda versión del blanqueo reducido (la usan las fórmulas de
/// DisplayID): blanqueo horizontal de 80 y reloj en pasos de 1 kHz.
pub fn cvt_reducido_2(ancho: u32, alto: u32, milihertz: u32) -> Modo {
    let Some(cuadro) = cuadro_ps(ancho, alto, milihertz) else { return Modo::default() };
    if cuadro <= BLANQUEO_REDUCIDO_PS {
        return Modo::default();
    }
    let linea = ((cuadro - BLANQUEO_REDUCIDO_PS) / u64::from(alto)).max(1);
    let blanqueo = ((BLANQUEO_REDUCIDO_PS / linea) as u32 + 1).max(1 + 8 + 6);
    let v_total = alto + blanqueo;
    let h_total = ancho + 80;
    let reloj = u64::from(milihertz) * u64::from(v_total) * u64::from(h_total) / 1_000_000;
    armar(reloj, ancho, 8, 32, h_total, alto, blanqueo - 8 - 6, 8, v_total, true)
}

/// Curva del blanqueo de GTF. `c2` y `j2` van en medios, como en el EDID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CurvaGtf {
    pub c2: u32,
    pub m: u32,
    pub k: u32,
    pub j2: u32,
}

impl CurvaGtf {
    /// La normal: C=40, M=600, K=128, J=20.
    pub const NORMAL: CurvaGtf = CurvaGtf { c2: 80, m: 600, k: 128, j2: 40 };
}

/// GTF con la curva normal. Con datos imposibles devuelve un modo en cero.
pub fn gtf(ancho: u32, alto: u32, milihertz: u32) -> Modo {
    gtf_con_curva(ancho, alto, milihertz, CurvaGtf::NORMAL)
}

pub fn gtf_con_curva(ancho: u32, alto: u32, milihertz: u32, curva: CurvaGtf) -> Modo {
    let Some(cuadro) = cuadro_ps(ancho, alto, milihertz) else { return Modo::default() };
    if cuadro <= RETORNO_PS {
        return Modo::default();
    }
    let estimada = ((cuadro - RETORNO_PS) / u64::from(alto + 1)).max(1);
    let retorno = ((RETORNO_PS + estimada / 2) / estimada).max(4) as u32;
    let v_total = alto + retorno + 1;
    let linea = (cuadro / u64::from(v_total)).max(1);
    let base = (i64::from(curva.c2) - i64::from(curva.j2)) * i64::from(curva.k) * 1_000_000 / 512 + i64::from(curva.j2) * 500_000;
    let pendiente = i128::from(curva.m) * i128::from(curva.k) * i128::from(linea) / 256_000;
    let ciclo = (i128::from(base) - pendiente).clamp(0, 80_000_000) as u64;
    let parte = u64::from(ancho) * ciclo / (100_000_000 - ciclo);
    let h_blanqueo = ((parte + 8) / 16 * 16) as u32;
    let h_total = ancho + h_blanqueo;
    let reloj = (u64::from(h_total) * 1_000_000_000 + linea / 2) / linea;
    let h_sinc = (h_total + 50) / 100 * 8;
    let h_frente = (h_blanqueo / 2).saturating_sub(h_sinc);
    armar(reloj, ancho, h_frente, h_sinc, h_total, alto, 1, 3, v_total, false)
}
