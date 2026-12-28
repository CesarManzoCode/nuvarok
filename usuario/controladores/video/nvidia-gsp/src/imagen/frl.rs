//! HDMI 2.1: el enlace por carriles fijos (FRL) para lo que no cabe en TMDS,
//! su compresión (DSC) y lo que declara el monitor. El RM hace la cuenta de si
//! un modo cabe y entrena el enlace. Fuentes: I-138.

use alloc::format;

use controlador::Fallo;
use controlador::familias::video::Codificacion;
use pantalla::dsc::{Admite, Color};

use crate::datos::Datos;
use crate::imagen::compresion::{self, Compresion, Gpu, PorHdmi};
use crate::imagen::nucleo::Tiempos;
use crate::imagen::pedido::Eleccion;
use crate::imagen::salida::Ordenes;

/// El protocolo con que se le dice al núcleo que la salida va por FRL.
pub const PROTOCOLO: u32 = 0x0c;
/// Carriles y gigabits por carril de cada velocidad, desde la 1.
const VELOCIDADES: [(u32, u32); 6] = [(3, 3), (3, 6), (4, 6), (4, 8), (4, 10), (4, 12)];
const SIN_COMPRIMIR: u8 = 1;
const COMPRIMIDO: u8 = 2;
const PUEDE_COMPRIMIR: u8 = 6;

/// Lo que declara el monitor para descomprimir por HDMI.
#[derive(Clone, Copy, Debug)]
struct Descompresor {
    diez: bool,
    doce: bool,
    /// Admite cualquier cantidad de bits por píxel, no solo la primera que cabe.
    todo_bpp: bool,
    cortes: u32,
    mhz_por_corte: u32,
    velocidad: u8,
    trozo_kb: u32,
}

/// Lo del bloque de HDMI Forum que la parte común no lee.
#[derive(Clone, Copy, Debug)]
pub struct Foro {
    /// La velocidad FRL más alta, de 1 a 6.
    velocidad: u8,
    dsc: Option<Descompresor>,
}

/// Lee el bloque de HDMI Forum, sea el del fabricante o el de la extensión.
pub fn foro(edid: &[u8]) -> Option<Foro> {
    for bloque in edid.chunks_exact(128).skip(1).filter(|b| b[0] == 2) {
        let fin = usize::from(bloque[2]).min(127);
        let mut n = 4;
        while n < fin {
            let (tipo, largo) = (bloque[n] >> 5, usize::from(bloque[n] & 0x1f));
            let Some(d) = bloque.get(n + 1..n + 1 + largo) else { break };
            n += 1 + largo;
            let datos = match (tipo, d) {
                (3, [0xd8, 0x5d, 0xc4, resto @ ..]) => resto,
                (7, [0x79, _, _, resto @ ..]) => resto,
                _ => continue,
            };
            return leer_foro(datos);
        }
    }
    None
}

fn leer_foro(d: &[u8]) -> Option<Foro> {
    if d.first() != Some(&1) {
        return None;
    }
    let velocidad = (d.get(3)? >> 4).min(6);
    if velocidad == 0 {
        return None;
    }
    let dsc = match (d.get(7), d.get(8)) {
        (Some(&banderas), Some(&tope)) if banderas & 0x80 != 0 => {
            let (cortes, mhz_por_corte) = match tope & 0xf {
                1 => (1, 340),
                2 => (2, 340),
                3 => (4, 340),
                4 => (8, 340),
                5 => (8, 400),
                6 => (12, 400),
                7 => (16, 400),
                _ => (0, 0),
            };
            let trozo = u32::from(d.get(9).map_or(0, |b| b & 0x3f));
            Some(Descompresor {
                diez: banderas & 1 != 0,
                doce: banderas & 2 != 0,
                todo_bpp: banderas & 8 != 0,
                cortes,
                mhz_por_corte,
                velocidad: (tope >> 4).min(6),
                trozo_kb: if trozo == 0 { 0 } else { trozo + 1 },
            })
        }
        _ => None,
    };
    Some(Foro { velocidad, dsc })
}

impl Foro {
    /// Lo que hay que sumarle a lo que se le dice al RM del monitor.
    pub fn capacidades(&self) -> u32 {
        let base = u32::from(self.velocidad) << 3;
        base | self.dsc.map_or(0, |d| 1 << 6 | u32::from(d.velocidad) << 7)
    }
}

/// La velocidad FRL más alta de la gráfica (0: no hace FRL).
pub fn velocidad_gpu(o: &Ordenes) -> Result<u8, Fallo> {
    let r = o.dar(0x73_02a2, &Datos::nuevos(8)).map_err(|f| f.en("qué FRL hace la gráfica"))?;
    Ok((r.n32(4) & 7).min(6) as u8)
}

/// Un enlace FRL elegido para una señal.
#[derive(Clone, Copy, Debug)]
pub struct Frl {
    /// De 1 a 6.
    pub velocidad: u8,
    /// Lo que se le dice al RM del monitor, aparte de lo de TMDS.
    pub capacidades: u32,
    pub dsc: Option<Compresion>,
}

/// La cuenta del RM. `bpp_16` es 0 sin comprimir; `cortes` es (cuántos, ancho).
fn cuenta(o: &Ordenes, s: &Eleccion, f: &Foro, orden: u8, velocidad: u8, bpp_16: u32, cortes: (u32, u32)) -> Result<Datos, Fallo> {
    let (carriles, gbps) = VELOCIDADES[usize::from(velocidad.clamp(1, 6) - 1)];
    let m = &s.modo;
    let paquete = match s.codificacion {
        Codificacion::Ycc444 => 1,
        Codificacion::Ycc420 => 3,
        _ => 0,
    };
    let trozo = f.dsc.map_or(0, |d| d.trozo_kb.saturating_mul(1024));
    let mut p = Datos::nuevos(0x84);
    p.p8(0, orden);
    // Sonido de dos canales a 48 kHz, que es lo que todo monitor con sonido admite.
    for (lugar, v) in [
        (4, carriles),
        (8, gbps),
        (12, m.reloj_khz / 10),
        (16, m.h_total),
        (20, m.ancho),
        (24, u32::from(s.bits)),
        (28, paquete),
        (36, 2),
        (40, 48),
        (44, bpp_16),
        (48, cortes.0),
        (52, cortes.1),
        (56, trozo),
    ] {
        p.p32(lugar, v);
    }
    if orden == PUEDE_COMPRIMIR {
        p.p32(120, cortes.0);
        p.p32(124, cortes.1);
    }
    o.dar(0x73_02a8, &p).map_err(|f| f.en("si el modo cabe en FRL"))
}

/// Si la cuenta dio que caben la imagen y el sonido.
fn cabe(r: &Datos) -> bool {
    r.n8(72) != 0 && r.n8(69) != 0
}

/// Elige velocidad, y compresión si sin ella no entra.
pub fn planear(o: &Ordenes, s: &Eleccion, f: &Foro, gpu_maxima: u8) -> Result<Frl, Fallo> {
    let m = &s.modo;
    let no = |que: &str| Fallo::no_soportado(&format!("{}×{} a {} kHz por HDMI FRL: {}", m.ancho, m.alto, m.reloj_khz, que));
    let capacidades = f.capacidades();
    for velocidad in 1..=f.velocidad.min(gpu_maxima) {
        if cabe(&cuenta(o, s, f, SIN_COMPRIMIR, velocidad, 0, (0, 0))?) {
            return Ok(Frl { velocidad, capacidades, dsc: None });
        }
    }
    let Some(d) = f.dsc else { return Err(no("no cabe sin comprimir y el monitor no descomprime")) };
    let color = match s.codificacion {
        Codificacion::Rgb => Color::Rgb,
        Codificacion::Ycc444 => Color::Ycc444,
        _ => return Err(no("comprimir 4:2:0 no está")),
    };
    let g = Gpu::leer(o)?;
    let bit = if color == Color::Rgb { 1 } else { 2 };
    if g.colores & bit == 0 || !(s.bits == 8 || s.bits == 10 && d.diez || s.bits == 12 && d.doce) {
        return Err(no("la gráfica o el monitor no comprimen este formato"));
    }
    let tope = g.cortes.min(d.cortes);
    let r = cuenta(o, s, f, PUEDE_COMPRIMIR, 1, 0, (tope, g.corte_ancho))?;
    let (cortes, ancho_corte) = (r.n32(48), r.n32(52));
    if r.n8(128) == 0 || cortes == 0 || cortes > tope || m.reloj_khz.div_ceil(cortes) > d.mhz_por_corte * 1000 {
        return Err(no("no hay un número de cortes que sirva a los dos"));
    }
    let en = |velocidad: u8, bpp_16: u32| cuenta(o, s, f, COMPRIMIDO, velocidad, bpp_16, (cortes, ancho_corte));
    // La primera velocidad en que entra con 8 bits por píxel.
    let mut primera = None;
    for velocidad in 1..=d.velocidad.min(gpu_maxima) {
        if cabe(&en(velocidad, 8 * 16)?) {
            primera = Some(velocidad);
            break;
        }
    }
    let Some(velocidad) = primera else { return Err(no("no entra ni comprimido")) };
    let mut elegido = None;
    for bpp in [12u32, 10, 8] {
        let r = en(velocidad, bpp * 16)?;
        if !cabe(&r) {
            continue;
        }
        // Sin admitir cualquiera, solo vale la mayor que entra, y 12 es el tope.
        if !d.todo_bpp && bpp < 12 && cabe(&en(velocidad, bpp * 16 + 1)?) {
            return Err(no("el monitor exige una tasa de compresión con fracción"));
        }
        elegido = Some((bpp * 16, r));
        break;
    }
    let Some((bpp_16, r)) = elegido else { return Err(no("no entra ni comprimido")) };

    // El descompresor descrito como lo hace un DPCD: versión 1.2, todos los
    // números de cortes, memoria de línea de 13 bits y RGB, 4:4:4 y 4:2:0.
    let profundidades = u8::from(d.diez) << 2 | u8::from(d.doce) << 3;
    let dpcd = [1, 0x21, 3, 0xff, 0xfb, 4, 1, 0, 0, 0x13, profundidades, 0, 0, 7, 0, 0];
    let admite = Admite::leer(&dpcd).ok_or_else(|| no("el descompresor no se pudo describir"))?;
    let cortes = u8::try_from(cortes).map_err(|_| no("demasiados cortes"))?;
    let mut x = compresion::calcular(&g, admite, m, color, s.bits, bpp_16 as u16, cortes)?;
    if x.corte_ancho != ancho_corte {
        return Err(no("el ancho de los cortes no coincide con la cuenta del RM"));
    }

    // El blanqueo se alarga hasta lo que el enlace necesita.
    let t = Tiempos::de(m);
    let (_, gbps) = VELOCIDADES[usize::from(velocidad - 1)];
    let tri = r.n32(88);
    let minimo = (u64::from(m.reloj_khz) * 1000 * u64::from(tri)).div_ceil(u64::from(gbps) * 1_000_000_000 / 6);
    let pedido = (u64::from(m.h_total) * u64::from(r.n32(92))).div_ceil(1000).max(minimo);
    let inicio = t.total.0.saturating_sub(t.inicio_blanqueo.0).saturating_sub(2);
    let blanqueo = m.h_total.saturating_sub(m.ancho);
    let fin = u32::try_from(pedido).unwrap_or(0x7fff).saturating_add(inicio).saturating_sub(blanqueo);
    x.hdmi = Some(PorHdmi { activos_bytes: r.n32(80), activos_tri: r.n32(84), blanqueo_tri: tri, retraso: (inicio, fin.min(0x7fff)) });
    Ok(Frl { velocidad, capacidades, dsc: Some(x) })
}

/// Entrena el enlace a `velocidad`, o lo deja sin FRL con 0.
pub fn configurar(o: &Ordenes, id: u32, velocidad: u8) -> Result<(), Fallo> {
    let p = Datos::nuevos(0x10).con(&[(4, id), (8, u32::from(velocidad))]);
    let mut r = o.dar(0x73_029a, &p);
    // Un entrenamiento puede fallar por el momento; se prueba hasta cinco veces.
    for _ in 1..5 {
        if r.is_ok() || velocidad == 0 {
            break;
        }
        r = o.dar(0x73_029a, &p);
    }
    r.map(|_| ()).map_err(|f| f.en(&format!("el enlace HDMI FRL a la velocidad {}", velocidad)))
}
