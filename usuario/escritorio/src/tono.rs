//! De lo compuesto a lo que lee el monitor: escala, giro y color. Se hace con el
//! procesador, renglón por renglón y solo en lo dañado; la superficie nunca se lee.

use alloc::boxed::Box;
use alloc::vec::Vec;

use dibujo::Rect;
use dibujo::cuadrilla::{Prestado, repartir};
use video::cliente::Superficie;

use crate::pantalla::{bytes, exponencial, logaritmo};

/// Los renglones que pasa un hilo de una vez.
const RENGLONES: usize = 32;
/// Lo más claro de lo normal en HDR, en cd/m².
pub const BLANCO: u32 = 203;

/// Lo que se le hace a la luz de una pantalla.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Matiz {
    /// De 5 a 100.
    pub brillo: u32,
    /// Exponente, de 30 a 300 centésimas.
    pub gama: u32,
    /// Por cuánto se multiplica cada color (65536 = igual): la temperatura y la luz.
    pub canales: [u32; 3],
}

impl Matiz {
    pub const NEUTRO: Matiz = Matiz { brillo: 100, gama: 100, canales: [65536; 3] };

    /// El `canal` de un valor de 0 a 65535.
    pub fn canal(&self, v: u16, canal: usize) -> u16 {
        (u64::from(v) * u64::from(self.canales[canal]) >> 16).min(65535) as u16
    }
}

/// Cómo van los colores.
pub enum Tono {
    /// Tal cual.
    Igual,
    /// Con brillo y gama hechos aquí: la gráfica no tiene tabla.
    Curva(Box<[[u8; 256]; 3]>),
    /// 10 bits por color.
    Diez,
    /// BT.2020 con la curva PQ, en 10 bits.
    Hdr(Box<Pq>),
}

pub struct Pq {
    /// De sRGB a luz, en 65535 partes.
    luz: [u32; 256],
    /// De luz a PQ de 10 bits.
    pq: Vec<u16>,
    canales: [u32; 3],
}

fn potencia(x: f64, e: f64) -> f64 {
    if x <= 0.0 { 0.0 } else { exponencial(e * logaritmo(x)) }
}

/// De los primarios de sRGB a los de BT.2020, en partes de 16384: sale de sus
/// coordenadas (IEC 61966-2-1 y BT.2020). Cada fila suma 16384.
const A_BT2020: [[u32; 3]; 3] = [[10279, 5395, 710], [1132, 15065, 187], [269, 1442, 14673]];

impl Pq {
    /// `blanco`: a cuántos cd/m² sale el blanco. `canales`, los de `Matiz`.
    pub fn nuevo(blanco: u32, canales: [u32; 3]) -> Pq {
        let mut luz = [0u32; 256];
        for (i, l) in luz.iter_mut().enumerate() {
            // sRGB (IEC 61966-2-1).
            let c = i as f64 / 255.0;
            let v = if c <= 0.04045 { c / 12.92 } else { potencia((c + 0.055) / 1.055, 2.4) };
            *l = (v * 65535.0 + 0.5).clamp(0.0, 65535.0) as u32;
        }
        // SMPTE ST 2084.
        let (m1, m2) = (2610.0 / 16384.0, 2523.0 / 32.0);
        let (c1, c2, c3) = (3424.0 / 4096.0, 2413.0 / 128.0, 2392.0 / 128.0);
        let tope = f64::from(blanco) / 10_000.0;
        let pq = (0..65536u32)
            .map(|i| {
                let y = potencia(f64::from(i) / 65535.0 * tope, m1);
                (potencia((c1 + c2 * y) / (1.0 + c3 * y), m2) * 1023.0 + 0.5).clamp(0.0, 1023.0) as u16
            })
            .collect();
        Pq { luz, pq, canales: canales.map(|c| c.min(4 << 16)) }
    }

    fn punto(&self, p: u32) -> u32 {
        let mut c = [p >> 16 & 0xff, p >> 8 & 0xff, p & 0xff].map(|c| self.luz[c as usize]);
        for (c, k) in c.iter_mut().zip(self.canales) {
            *c = (u64::from(*c) * u64::from(k) >> 16).min(65535) as u32;
        }
        let [r, g, b] = A_BT2020.map(|f| {
            let v = (f[0] * c[0] + f[1] * c[1] + f[2] * c[2]) >> 14;
            u32::from(self.pq[v.min(65535) as usize])
        });
        r << 20 | g << 10 | b
    }
}

impl Tono {
    /// Distinta para cada tabla.
    pub fn huella(&self) -> u64 {
        let mezclar = |h: u64, v: u32| (h ^ u64::from(v)).wrapping_mul(0x100_0000_01b3);
        match self {
            Tono::Igual => 0,
            Tono::Diez => 1,
            Tono::Curva(t) => t.iter().flatten().fold(2, |h, v| mezclar(h, u32::from(*v))),
            // La curva solo cambia con el blanco, y lo dice su último valor.
            Tono::Hdr(p) => [65535, 32768, 4096, 512].into_iter().fold(3, |h, k| mezclar(h, u32::from(p.pq[k]))),
        }
    }

    /// Las tablas para el programa `rematar` de la gráfica, en `f32` de 0 a 1.
    pub fn tablas(&self) -> Vec<u32> {
        match self {
            Tono::Igual | Tono::Diez => Vec::new(),
            Tono::Curva(t) => t.iter().flatten().map(|v| (f32::from(*v) / 255.0).to_bits()).collect(),
            Tono::Hdr(p) => {
                let luz = p.luz.iter().map(|v| (*v as f32 / 65535.0).to_bits());
                luz.chain(p.pq.iter().map(|v| (f32::from(*v) / 1023.0).to_bits())).collect()
            }
        }
    }

    /// Por cuánto se multiplica cada color antes de la curva de HDR.
    pub fn canales(&self) -> [f32; 3] {
        match self {
            Tono::Hdr(p) => p.canales.map(|c| c as f32 / 65536.0),
            _ => [1.0; 3],
        }
    }

    fn renglon(&self, fila: &mut [u32]) {
        match self {
            Tono::Igual => {}
            Tono::Curva(t) => {
                for p in fila {
                    let c = |k: usize, de: u32| u32::from(t[k][(*p >> de & 0xff) as usize]) << de;
                    *p = c(0, 16) | c(1, 8) | c(2, 0);
                }
            }
            Tono::Diez => {
                for p in fila {
                    let c = |de: u32| {
                        let v = *p >> de & 0xff;
                        v << 2 | v >> 6
                    };
                    *p = c(16) << 20 | c(8) << 10 | c(0);
                }
            }
            Tono::Hdr(pq) => fila.iter_mut().for_each(|p| *p = pq.punto(*p)),
        }
    }
}

/// El camino de una pantalla: de `tamano` puntos compuestos a los de su modo.
pub struct Paso {
    /// Lo que se compone.
    ancho: usize,
    alto: usize,
    /// Lo que mide el modo.
    modo: (i32, i32),
    giro: u32,
    /// De cada columna y renglón de la imagen derecha, el de lo compuesto.
    columnas: Vec<u32>,
    renglones: Vec<u32>,
    pub tono: Tono,
}

impl Paso {
    /// `escala` en centésimas; `giro` en grados hacia la derecha.
    pub fn nuevo(modo: (i32, i32), escala: u32, giro: u32, tono: Tono) -> Paso {
        let derecha = if matches!(giro, 90 | 270) { (modo.1, modo.0) } else { modo };
        let medida = |m: i32| (i64::from(m.max(1)) * 100 / i64::from(escala.max(1))).max(1) as usize;
        let (ancho, alto) = (medida(derecha.0), medida(derecha.1));
        let mapa = |de: i32, a: usize| -> Vec<u32> {
            (0..de.max(1) as usize).map(|i| (i * a / de.max(1) as usize) as u32).collect()
        };
        Paso { ancho, alto, modo, giro, columnas: mapa(derecha.0, ancho), renglones: mapa(derecha.1, alto), tono }
    }

    /// Lo que hay que componer.
    pub fn tamano(&self) -> (i32, i32) {
        (self.ancho as i32, self.alto as i32)
    }

    pub fn giro(&self) -> u32 {
        self.giro
    }

    pub fn modo(&self) -> (i32, i32) {
        self.modo
    }

    /// Lo que mide la imagen derecha, antes de girarla.
    pub fn derecha(&self) -> (i32, i32) {
        (self.columnas.len() as i32, self.renglones.len() as i32)
    }

    /// Dónde cae una zona de lo compuesto.
    pub fn zona(&self, r: Rect) -> Rect {
        let (ow, oh) = (self.columnas.len() as i64, self.renglones.len() as i64);
        let baja = |v: i32, o: i64, l: usize| (i64::from(v) * o / l as i64) as i32;
        let sube = |v: i32, o: i64, l: usize| ((i64::from(v) * o + l as i64 - 1) / l as i64).min(o) as i32;
        let (x0, x1) = (baja(r.x, ow, self.ancho), sube(r.derecha(), ow, self.ancho));
        let (y0, y1) = (baja(r.y, oh, self.alto), sube(r.abajo(), oh, self.alto));
        let (mw, mh) = self.modo;
        let (ancho, alto) = (x1 - x0, y1 - y0);
        let fisica = match self.giro {
            90 => Rect::nuevo(mw - y1, x0, alto, ancho),
            180 => Rect::nuevo(mw - x1, mh - y1, ancho, alto),
            270 => Rect::nuevo(y0, mh - x1, alto, ancho),
            _ => Rect::nuevo(x0, y0, ancho, alto),
        };
        fisica.cruzar(&Rect::nuevo(0, 0, mw, mh))
    }

    /// Escribe en `s` esas zonas de lo compuesto.
    pub fn pasar(&self, s: &Superficie, lienzo: &[u32], zonas: &[Rect]) {
        if lienzo.len() < self.ancho * self.alto {
            return;
        }
        let (mw, mh) = self.modo;
        // SEGURIDAD: cada parte escribe solo sus renglones de la superficie.
        let s = unsafe { Prestado::nuevo((self, s)) };
        for &zona in zonas {
            let r = self.zona(zona);
            let partes = (r.alto.max(0) as usize).div_ceil(RENGLONES);
            repartir(partes, &|parte: usize| {
                let (yo, s) = s.ver();
                let mut fila: Vec<u32> = Vec::with_capacity(mw.max(0) as usize);
                let desde = r.y + (parte * RENGLONES) as i32;
                for py in desde..r.abajo().min(desde + RENGLONES as i32) {
                    fila.clear();
                    // El punto de la imagen derecha que cae en (px, py).
                    let punto = |ox: i32, oy: i32| {
                        let (x, y) = (yo.columnas[ox as usize] as usize, yo.renglones[oy as usize] as usize);
                        lienzo[y * yo.ancho + x]
                    };
                    match yo.giro {
                        90 => fila.extend((r.x..r.derecha()).map(|px| punto(py, mw - 1 - px))),
                        180 => fila.extend((r.x..r.derecha()).map(|px| punto(mw - 1 - px, mh - 1 - py))),
                        270 => fila.extend((r.x..r.derecha()).map(|px| punto(mh - 1 - py, px))),
                        _ if yo.ancho == mw as usize => {
                            let y = yo.renglones[py as usize] as usize * yo.ancho;
                            fila.extend_from_slice(&lienzo[y + r.x as usize..y + r.derecha() as usize]);
                        }
                        _ => fila.extend((r.x..r.derecha()).map(|px| punto(px, py))),
                    }
                    yo.tono.renglon(&mut fila);
                    s.escribir(py as usize * s.datos.paso as usize + r.x as usize * 4, bytes(&fila));
                }
            });
        }
    }
}
