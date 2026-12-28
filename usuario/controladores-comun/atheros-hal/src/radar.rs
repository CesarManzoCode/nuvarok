//! El detector de radares: de lo que el chip anota de cada pulso a la decisión
//! de que en el canal hay un radar.
//!
//! Un radar es un tren de pulsos de ancho parecido separados por un intervalo
//! fijo (o un múltiplo, si alguno se pierde). Cada patrón de la región se busca
//! por separado.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// Regiones, con los códigos de `Region::radar`.
pub const FCC: u8 = 1;
pub const ETSI: u8 = 2;
pub const JAPON: u8 = 3;

#[derive(Clone, Copy, Debug)]
pub struct Pulso {
    /// Reloj del chip al verlo, en microsegundos.
    pub ts_us: u64,
    pub ancho_us: u32,
    /// La frecuencia del pulso cambia mientras dura.
    pub barrido: bool,
    pub mhz: u16,
}

/// Lo que define un tipo de radar. Anchos, intervalos y tolerancia en
/// microsegundos.
#[derive(Clone, Copy)]
struct Patron {
    ancho_min: u32,
    ancho_max: u32,
    intervalo_min: u32,
    intervalo_max: u32,
    /// Cuántos intervalos distintos alterna.
    intervalos: u32,
    pulsos: u32,
    umbral: u32,
    barrido: bool,
}

const TOLERANCIA: u32 = 16;

const fn ancho_bajo(x: u32) -> u32 {
    (x * 95 + 50) / 100
}

const fn ancho_alto(x: u32) -> u32 {
    (x * 105 + 50) / 100
}

const fn umbral(pulsos: u32, proporcion: u32) -> u32 {
    (pulsos * proporcion + 100 - proporcion) / 100
}

const fn intervalo_de(frecuencia: u32) -> u32 {
    (1_000_000 + frecuencia / 2) / frecuencia
}

/// ETSI da la frecuencia de repetición en hercios.
const fn etsi(a0: u32, a1: u32, f0: u32, f1: u32, n: u32, p: u32) -> Patron {
    Patron {
        ancho_min: ancho_bajo(a0),
        ancho_max: ancho_alto(a1),
        intervalo_min: intervalo_de(f1) - TOLERANCIA,
        intervalo_max: intervalo_de(f0) * n + TOLERANCIA,
        intervalos: n,
        pulsos: p * n,
        umbral: umbral(p, 50),
        barrido: false,
    }
}

/// FCC y Japón dan el intervalo en microsegundos.
const fn por_intervalo(a0: u32, a1: u32, i0: u32, i1: u32, p: u32, proporcion: u32, barrido: bool) -> Patron {
    Patron {
        ancho_min: ancho_bajo(a0),
        ancho_max: ancho_alto(a1),
        intervalo_min: i0 - TOLERANCIA,
        intervalo_max: i1 + TOLERANCIA,
        intervalos: 1,
        pulsos: p,
        umbral: umbral(p, proporcion),
        barrido,
    }
}

const PATRONES_ETSI: [Patron; 7] = [
    etsi(0, 1, 700, 700, 1, 18),
    etsi(0, 5, 200, 1000, 1, 10),
    etsi(0, 15, 200, 1600, 1, 15),
    etsi(0, 15, 2300, 4000, 1, 25),
    etsi(20, 30, 2000, 4000, 1, 20),
    etsi(0, 2, 300, 400, 3, 10),
    etsi(0, 2, 400, 1200, 3, 15),
];

const PATRONES_FCC: [Patron; 9] = [
    por_intervalo(0, 1, 1428, 1428, 18, 50, false),
    por_intervalo(0, 1, 518, 938, 57, 50, false),
    por_intervalo(0, 1, 938, 2000, 27, 50, false),
    por_intervalo(0, 1, 2000, 3066, 18, 50, false),
    por_intervalo(0, 5, 150, 230, 23, 50, false),
    por_intervalo(6, 10, 200, 500, 16, 50, false),
    por_intervalo(11, 20, 200, 500, 12, 50, false),
    por_intervalo(50, 100, 1000, 2000, 1, 50, true),
    por_intervalo(0, 1, 333, 333, 9, 50, false),
];

const PATRONES_JAPON: [Patron; 9] = [
    por_intervalo(0, 1, 1428, 1428, 18, 29, false),
    por_intervalo(2, 3, 3846, 3846, 18, 29, false),
    por_intervalo(0, 1, 1388, 1388, 18, 50, false),
    por_intervalo(0, 4, 4000, 4000, 18, 50, false),
    por_intervalo(0, 5, 150, 230, 23, 50, false),
    por_intervalo(6, 10, 200, 500, 16, 50, false),
    por_intervalo(11, 20, 200, 500, 12, 50, false),
    por_intervalo(50, 100, 1000, 2000, 3, 50, true),
    por_intervalo(0, 1, 333, 333, 9, 50, false),
];

/// Un tren de pulsos que se está siguiendo.
#[derive(Clone, Copy)]
struct Tren {
    intervalo: u32,
    cuenta: u32,
    falsos: u32,
    ultimo: u64,
    vence: u64,
}

/// Tope de trenes a la vez: con mucho ruido no debe crecer sin fin.
const TRENES: usize = 96;

/// El seguimiento de un patrón.
#[derive(Default)]
struct PorPatron {
    ultimo: u64,
    /// El más nuevo al frente.
    pulsos: VecDeque<u64>,
    trenes: Vec<Tren>,
}

/// Cuántas veces cabe `intervalo` en `v`, si es un múltiplo; 0 si no.
fn multiplo(v: u64, intervalo: u32) -> u64 {
    let (i, t) = (u64::from(intervalo), u64::from(TOLERANCIA));
    if i == 0 {
        return 0;
    }
    if v.abs_diff(i) <= t {
        return 1;
    }
    let (mut n, resto) = (v / i, v % i);
    if resto > t {
        n = if i - resto <= t { n + 1 } else { 0 };
    }
    n
}

impl PorPatron {
    fn reiniciar(&mut self, ts: u64) {
        self.pulsos.clear();
        self.trenes.clear();
        self.ultimo = ts;
    }

    /// Si con este pulso algún tren llega al umbral.
    fn pulso(&mut self, p: &Patron, e: &Pulso) -> bool {
        let ts = e.ts_us;
        if e.ancho_us < p.ancho_min || e.ancho_us > p.ancho_max {
            return false;
        }
        if ts.wrapping_sub(self.ultimo) < u64::from(TOLERANCIA) || p.barrido && !e.barrido {
            return false;
        }
        self.ultimo = ts;
        // Alargar los trenes que ya hay.
        let mut mayor = 0;
        self.trenes.retain(|t| ts <= t.vence);
        for t in &mut self.trenes {
            if multiplo(ts.saturating_sub(t.ultimo), t.intervalo) > 0 {
                t.ultimo = ts;
                t.cuenta = t.cuenta.saturating_add(1);
                mayor = mayor.max(t.cuenta);
            } else {
                t.falsos = t.falsos.saturating_add(1);
            }
        }
        self.abrir_trenes(p, ts, mayor);
        let hallado =
            self.trenes.iter().any(|t| t.cuenta >= p.umbral && t.cuenta.saturating_mul(p.intervalos) >= t.falsos);
        if !hallado {
            self.guardar(p, ts);
        }
        hallado
    }

    /// Empieza un tren por cada pulso anterior a un intervalo válido, si junta
    /// más pulsos que los que ya se siguen.
    fn abrir_trenes(&mut self, p: &Patron, ts: u64, minimo: u32) {
        for (i, &anterior) in self.pulsos.iter().enumerate() {
            let delta = ts.saturating_sub(anterior);
            if delta < u64::from(p.intervalo_min) {
                continue;
            }
            if delta > u64::from(p.intervalo_max) {
                break;
            }
            let fijo = p.intervalo_min + TOLERANCIA == p.intervalo_max.saturating_sub(TOLERANCIA);
            let intervalo = if fijo { p.intervalo_min + TOLERANCIA } else { delta as u32 };
            let dura = u64::from(intervalo) * u64::from(p.pulsos.saturating_sub(1)) + u64::from(2 * TOLERANCIA);
            let desde = ts.saturating_sub(dura);
            let (mut cuenta, mut falsos, mut sueltos, mut primero) = (2u32, 0u32, 0u32, anterior);
            for &otro in self.pulsos.iter().skip(i + 1) {
                if otro < desde {
                    break;
                }
                if multiplo(ts.saturating_sub(otro), intervalo) > 0 {
                    cuenta += 1;
                    primero = otro;
                    falsos += sueltos;
                    sueltos = 0;
                } else {
                    sueltos += 1;
                }
            }
            if cuenta <= minimo {
                continue;
            }
            if self.trenes.len() >= TRENES {
                self.trenes.remove(0);
            }
            self.trenes.push(Tren { intervalo, cuenta, falsos, ultimo: ts, vence: primero.saturating_add(dura) });
        }
    }

    fn guardar(&mut self, p: &Patron, ts: u64) {
        self.pulsos.push_front(ts);
        self.ultimo = ts;
        let ventana = u64::from(p.intervalo_max) * u64::from(p.pulsos) * u64::from(p.intervalos);
        if self.pulsos.len() >= 2 && ts > ventana {
            while self.pulsos.back().is_some_and(|&v| v < ts - ventana) {
                self.pulsos.pop_back();
            }
        }
        while self.pulsos.len() >= (p.pulsos * 2).max(2) as usize {
            self.pulsos.pop_back();
        }
    }
}

/// Canales distintos que se siguen a la vez (el de control y el de extensión).
const CANALES: usize = 4;

pub struct Detector {
    patrones: &'static [Patron],
    canales: Vec<(u16, Vec<PorPatron>)>,
    ultimo: u64,
}

impl Detector {
    /// `None` si la región no tiene patrones.
    pub fn nuevo(region: u8) -> Option<Detector> {
        let patrones: &'static [Patron] = match region {
            FCC => &PATRONES_FCC,
            ETSI => &PATRONES_ETSI,
            JAPON => &PATRONES_JAPON,
            _ => return None,
        };
        Some(Detector { patrones, canales: Vec::new(), ultimo: 0 })
    }

    pub fn reiniciar(&mut self) {
        self.canales.clear();
        self.ultimo = 0;
    }

    /// `true` si este pulso completa el patrón de un radar.
    pub fn pulso(&mut self, e: &Pulso) -> bool {
        // El reloj del chip volvió a empezar.
        if e.ts_us < self.ultimo {
            self.reiniciar();
        }
        self.ultimo = e.ts_us;
        let i = match self.canales.iter().position(|(mhz, _)| *mhz == e.mhz) {
            Some(i) => i,
            None => {
                if self.canales.len() >= CANALES {
                    self.canales.remove(0);
                }
                let vacios = self.patrones.iter().map(|_| PorPatron::default()).collect();
                self.canales.push((e.mhz, vacios));
                self.canales.len() - 1
            }
        };
        let Some((_, detectores)) = self.canales.get_mut(i) else { return false };
        for (p, d) in self.patrones.iter().zip(detectores.iter_mut()) {
            if d.pulso(p, e) {
                d.reiniciar(e.ts_us);
                return true;
            }
        }
        false
    }
}

// Lo que ath9k entrega de cada pulso: tres octetos al final de la «trama» con
// error físico de radar, precedidos de las muestras de la FFT.

const EN_CONTROL: u8 = 0x01;
const EN_EXTENSION: u8 = 0x02;

/// Cómo llegó un pulso.
pub struct PulsoCrudo<'a> {
    pub datos: &'a [u8],
    pub rssi_control: i8,
    pub rssi_extension: i8,
    pub ts_us: u64,
    /// Centro del canal de control.
    pub mhz: u16,
    /// Como en `CanalAth::extension`.
    pub extension: i8,
    pub reloj_rapido: bool,
}

/// Los pulsos que anuncia una trama de error de radar: el del canal de control y
/// el del de extensión.
pub fn pulsos_ath9(c: &PulsoCrudo) -> [Option<Pulso>; 2] {
    let n = c.datos.len();
    let Some(&[largo_control, largo_extension, donde]) = c.datos.get(n.saturating_sub(3)..) else {
        return [None, None];
    };
    let donde = donde & (EN_CONTROL | EN_EXTENSION);
    let principal = c.rssi_control.max(0) as u8;
    let otro = c.rssi_extension.max(0) as u8;
    let (duracion, rssi) = match donde {
        EN_CONTROL => (largo_control, if otro >= principal.saturating_add(3) { 0 } else { principal }),
        EN_EXTENSION => (largo_extension, if principal >= otro.saturating_add(12) { 0 } else { otro }),
        0 => return [None, None],
        _ => (largo_control.max(largo_extension), principal.max(otro)),
    };
    if rssi == 0 {
        return [None, None];
    }
    // Unidades de 800 ns, o de 8/11 us con el reloj rápido.
    let ns = u32::from(duracion) * if c.reloj_rapido { 8000 / 11 } else { 800 };
    let ancho_us = (ns + 500) / 1000;
    let barrido = ancho_us > 20 && ancho_us < 110 && barre(&c.datos[..n - 3], donde, c.extension);
    let base = Pulso { ts_us: c.ts_us, ancho_us, barrido, mhz: c.mhz };
    let segundo = (c.extension != 0 && donde & EN_EXTENSION != 0)
        .then(|| Pulso { mhz: c.mhz.wrapping_add_signed(20 * i16::from(c.extension)), ..base });
    [(donde & EN_CONTROL != 0).then_some(base), segundo]
}

/// El índice de la muestra más fuerte de los tres octetos de resumen de una FFT.
fn indice(b: &[u8]) -> i32 {
    b.get(2).map_or(0, |v| i32::from(v >> 2))
}

fn magnitud(b: &[u8]) -> u32 {
    match b {
        [a, m, c] => u32::from(a >> 6) | u32::from(*m) << 2 | u32::from(c & 3) << 10,
        _ => 0,
    }
}

/// Si el máximo de la FFT se mueve a paso constante a lo largo de cuatro
/// muestras.
fn barre(datos: &[u8], donde: u8, extension: i8) -> bool {
    // 28 muestras y un resumen en 20 MHz; 64 y dos resúmenes en 40.
    let largo: usize = if extension == 0 { 31 } else { 70 };
    let datos = if extension != 0 && datos.len() % largo == 2 { &datos[2..] } else { datos };
    if datos.len() / largo < 4 {
        return false;
    }
    let (mut control, mut ext) = (donde & EN_CONTROL != 0, donde & EN_EXTENSION != 0);
    if extension < 0 {
        core::mem::swap(&mut control, &mut ext);
    }
    let mut maximos = [0i32; 4];
    for (m, f) in maximos.iter_mut().zip(datos.chunks_exact(largo)) {
        *m = if extension == 0 {
            indice(&f[28..31]) ^ 0x20
        } else {
            let (bajo, alto) = (&f[64..67], &f[67..70]);
            let usar_bajo = if control && ext {
                match (bajo[0] & 0x3f != 0, alto[0] & 0x3f != 0) {
                    (true, true) => magnitud(alto) <= magnitud(bajo),
                    (hay_bajo, _) => hay_bajo,
                }
            } else {
                control
            };
            if usar_bajo { indice(bajo) } else { indice(alto) + 64 }
        };
    }
    let mut anterior = 0;
    for i in 0..3 {
        let delta = maximos[i + 1] - maximos[i];
        if !(1..=10).contains(&delta.abs()) || i > 0 && (delta - anterior).abs() > 2 {
            return false;
        }
        anterior = delta;
    }
    true
}
