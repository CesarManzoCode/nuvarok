//! LC3 (Bluetooth LC3 1.0), propio: tramas de 10 ms a 16, 24, 32 y 48 kHz, un
//! canal por instancia. El codificador no busca el tono (la trama va sin LTPF)
//! ni detecta ataques; el decodificador hace todo, con ocultación de tramas
//! perdidas.

use alloc::vec;
use alloc::vec::Vec;

use super::lc3_bits::{Escritor, Lector};
use super::lc3_espectro::{self as espectro, Reserva};
use super::lc3_sns as sns;
use super::lc3_tablas as t;
use super::lc3_tns as tns;
use super::mat;
use super::mdct::Mdct;

/// Lo que dura una trama, en µs.
pub const DURACION_US: u32 = 10_000;
pub const BYTES_MIN: usize = 20;
pub const BYTES_MAX: usize = 400;

struct Formato {
    /// Índice de la frecuencia: 1 (16 kHz) a 4 (48 kHz).
    sr: usize,
    /// Muestras por trama y rayas que se codifican.
    n: usize,
    ne: usize,
    bandas: &'static [u16; 65],
    mdct: Mdct,
}

impl Formato {
    fn nuevo(frecuencia: u32) -> Option<Formato> {
        let (sr, n, bandas, ventana): (_, _, _, &'static [f32]) = match frecuencia {
            16_000 => (1, 160, &t::BANDAS_16K, &t::VENTANA_16K),
            24_000 => (2, 240, &t::BANDAS_24K, &t::VENTANA_24K),
            32_000 => (3, 320, &t::BANDAS_32K, &t::VENTANA_32K),
            48_000 => (4, 480, &t::BANDAS_48K, &t::VENTANA_48K),
            _ => return None,
        };
        Some(Formato { sr, n, ne: tns::RAYAS[sr], bandas, mdct: Mdct::nueva(n, ventana) })
    }

    fn bits_de_ancho(&self) -> u32 {
        u32::from(self.sr > 0) + u32::from(self.sr > 1) + u32::from(self.sr > 3)
    }
}

/// Muestras por trama a esa frecuencia, si se admite.
pub fn muestras(frecuencia: u32) -> Option<usize> {
    matches!(frecuencia, 16_000 | 24_000 | 32_000 | 48_000).then_some(frecuencia as usize / 100)
}

/// Energía media de cada banda y si casi todo está arriba de la penúltima.
fn energias(bandas: &[u16; 65], x: &[f32]) -> ([f32; 64], bool) {
    let e: [f32; 64] = core::array::from_fn(|b| {
        let tramo = &x[usize::from(bandas[b])..usize::from(bandas[b + 1])];
        tramo.iter().map(|v| v * v).sum::<f32>() / tramo.len().max(1) as f32
    });
    let (abajo, arriba) = (e[..62].iter().sum::<f32>(), e[62..].iter().sum::<f32>());
    (e, arriba > 30.0 * abajo)
}

/// El ancho de banda que de verdad tiene la señal (0 estrecha a 4 completa).
fn ancho_de_banda(sr: usize, e: &[f32; 64]) -> usize {
    /// Por frecuencia: las regiones `(desde, hasta)` donde mirar cada ancho.
    const REGIONES: [&[(usize, usize)]; 4] = [
        &[(53, 64)],
        &[(47, 57), (59, 64)],
        &[(44, 53), (54, 60), (60, 64)],
        &[(41, 50), (51, 56), (57, 61), (61, 64)],
    ];
    let regiones = REGIONES[sr - 1];
    let mut ancho = 0;
    for (bw, &(a, z)) in regiones.iter().enumerate().take(sr) {
        let suma: f32 = e[a..z].iter().sum();
        if suma >= (10 << usize::from(bw == 0)) as f32 * (z - a) as f32 {
            ancho = bw + 1;
        }
    }
    if ancho >= sr {
        return sr;
    }
    let i0 = regiones[ancho].0;
    let l = [4, 4, 3, 1][ancho];
    let caida = [31.622_777, 199.526_23, 100.0, 100.0][ancho];
    let corte = (i0 - l + 1..=i0 + 1).any(|i| e[i - l] > caida * e[i]);
    if corte { ancho } else { sr }
}

pub struct Codificador {
    f: Formato,
    historia: Vec<f32>,
    reserva: Reserva,
}

impl Codificador {
    pub fn nuevo(frecuencia: u32) -> Option<Codificador> {
        let f = Formato::nuevo(frecuencia)?;
        let historia = vec![0.0; f.mdct.historia()];
        Some(Codificador { f, historia, reserva: Reserva::default() })
    }

    /// Muestras que espera cada trama.
    pub fn muestras(&self) -> usize {
        self.f.n
    }

    /// Una trama en `salida`, cuyo largo es el de la trama (20 a 400 bytes).
    /// Las muestras que falten son silencio.
    pub fn codificar(&mut self, pcm: &[i16], salida: &mut [u8]) -> bool {
        let bytes = salida.len();
        if !(BYTES_MIN..=BYTES_MAX).contains(&bytes) {
            return false;
        }
        let f = &self.f;
        let entrada: Vec<f32> = (0..f.n).map(|i| pcm.get(i).map_or(0.0, |&v| v.into())).collect();
        let mut x = vec![0.0; f.n];
        f.mdct.directa(&mut self.historia, &entrada, &mut x);
        let x = &mut x[..f.ne];
        let (e, casi_nyquist) = energias(f.bandas, x);
        let ancho = ancho_de_banda(f.sr, &e);
        let (lado_sns, factores) = sns::analizar(f.sr, &e);
        sns::moldear(&factores, false, f.bandas, x);
        let lado_tns = tns::analizar(ancho, casi_nyquist, bytes, x);
        let presupuesto = 8 * bytes as i32
            - espectro::bits_propios(f.ne, bytes)
            - f.bits_de_ancho() as i32
            - 1 // sin tono
            - 38 // SNS
            - tns::bits(&lado_tns)
            - 8 // ganancia
            - 3; // ruido
        let lado = espectro::analizar(f.sr, bytes, presupuesto, &mut self.reserva, x);
        let mut s = Escritor::nuevo(bytes);
        s.bits(ancho as u32, f.bits_de_ancho());
        espectro::escribir_lado(&lado, f.ne, &mut s);
        tns::escribir(&lado_tns, &mut s);
        s.bit(0);
        sns::escribir(&lado_sns, &mut s);
        espectro::escribir(f.sr, bytes, tns::RAYAS[ancho], &lado, x, &mut s);
        s.terminar(salida);
        true
    }
}

/// El posfiltro de tono (LTPF) de una trama.
#[derive(Clone, Copy)]
struct Tono {
    /// Periodo en cuartos de muestra.
    periodo: usize,
    /// Numerador y denominador, ya con su ganancia.
    num: [f32; 12],
    den: [f32; 12],
}

pub struct Decodificador {
    f: Formato,
    memoria: Vec<f32>,
    /// El último espectro moldeado, para ocultar lo que se pierda.
    espectro: Vec<f32>,
    semilla: u32,
    seguidas: u32,
    atenuacion: f32,
    /// Lo que ya salió (dos tramas), y la cola de lo que entró al posfiltro.
    salidas: Vec<f32>,
    cola: [f32; 11],
    tono: Option<Tono>,
}

struct Trama {
    ancho: usize,
    lado_tns: tns::Tns,
    lado_sns: sns::Sns,
    tono: Option<(bool, u32)>,
}

impl Decodificador {
    pub fn nuevo(frecuencia: u32) -> Option<Decodificador> {
        let f = Formato::nuevo(frecuencia)?;
        let (n, ne, h) = (f.n, f.ne, f.mdct.historia());
        Some(Decodificador {
            f,
            memoria: vec![0.0; h],
            espectro: vec![0.0; ne],
            semilla: 24607,
            seguidas: 1,
            atenuacion: 1.0,
            salidas: vec![0.0; 2 * n],
            cola: [0.0; 11],
            tono: None,
        })
    }

    pub fn muestras(&self) -> usize {
        self.f.n
    }

    fn leer(&self, datos: &[u8], x: &mut [f32]) -> Option<Trama> {
        let f = &self.f;
        let bytes = datos.len();
        if !(BYTES_MIN..=BYTES_MAX).contains(&bytes) {
            return None;
        }
        let mut l = Lector::nuevo(datos);
        let ancho = l.bits(f.bits_de_ancho()) as usize;
        if ancho > f.sr {
            return None;
        }
        let lado = espectro::leer_lado(&mut l, f.ne)?;
        let lado_tns = tns::leer(&mut l, ancho, bytes)?;
        let hay_tono = l.bit() != 0;
        let lado_sns = sns::leer(&mut l)?;
        let tono = hay_tono.then(|| (l.bit() != 0, l.bits(9)));
        let bien = espectro::leer(f.sr, bytes, tns::RAYAS[ancho], &lado, &mut l, x);
        (bien && !l.mal && l.quedan() >= 0).then_some(Trama { ancho, lado_tns, lado_sns, tono })
    }

    /// Una trama a `pcm` (de `muestras()`). `None` si se perdió. Devuelve
    /// `false` si hubo que ocultarla.
    pub fn decodificar(&mut self, datos: Option<&[u8]>, pcm: &mut [i16]) -> bool {
        let (n, ne) = (self.f.n, self.f.ne);
        let mut x = vec![0.0; n];
        let trama = datos.and_then(|d| Some((self.leer(d, &mut x[..ne])?, d.len())));
        match &trama {
            Some((t, _)) => {
                self.seguidas = 1;
                self.atenuacion = 1.0;
                tns::sintetizar(&t.lado_tns, t.ancho, &mut x[..ne]);
                sns::moldear(&sns::sintetizar(&t.lado_sns), true, self.f.bandas, &mut x[..ne]);
                self.espectro.copy_from_slice(&x[..ne]);
            }
            None => {
                // Lo último, con signos al azar y cada vez más bajo.
                self.atenuacion *= match self.seguidas {
                    0..4 => 1.0,
                    4..8 => 0.9,
                    _ => 0.85,
                };
                self.seguidas = self.seguidas.saturating_add(1);
                x.fill(0.0);
                for (s, &v) in x.iter_mut().zip(&self.espectro) {
                    self.semilla = (16831 + self.semilla * 12821) & 0xffff;
                    *s = self.atenuacion * if self.semilla & 0x8000 != 0 { -v } else { v };
                }
            }
        }
        let mut y = vec![0.0; n];
        self.f.mdct.inversa(&mut self.memoria, &x, &mut y);
        let tono = trama.as_ref().and_then(|(t, bytes)| self.tono_de(t.tono?, *bytes));
        self.posfiltrar(&mut y, tono);
        for (s, v) in pcm.iter_mut().zip(&y) {
            *s = mat::piso(v + 0.5).clamp(i16::MIN.into(), i16::MAX.into()) as i16;
        }
        trama.is_some()
    }

    fn tono_de(&self, (activo, indice): (bool, u32), bytes: usize) -> Option<Tono> {
        let sr = self.f.sr;
        // A muchos bytes por trama el posfiltro no se usa.
        let g_idx = (bytes * 8 / 80).max(3 + sr) - (3 + sr);
        if !activo || g_idx >= 4 {
            return None;
        }
        let p = indice as usize;
        let periodo_12k8 = if p >= 440 {
            (p - 283) << 2
        } else if p >= 380 {
            (((p >> 1) - 63) << 2) + ((p & 1) << 1)
        } else {
            (((p >> 2) + 32) << 2) + (p & 3)
        };
        let periodo = (periodo_12k8 * self.f.n + 64) / 128;
        let fase = periodo % 4;
        let (num, den): (&[f32], &[f32]) = match sr {
            1 => (&t::LTPF_NUM_16K[g_idx], &t::LTPF_DEN_16K[fase]),
            2 => (&t::LTPF_NUM_24K[g_idx], &t::LTPF_DEN_24K[fase]),
            3 => (&t::LTPF_NUM_32K[g_idx], &t::LTPF_DEN_32K[fase]),
            _ => (&t::LTPF_NUM_48K[g_idx], &t::LTPF_DEN_48K[fase]),
        };
        let g = 0.4 - 0.05 * g_idx as f32;
        let mut tono = Tono { periodo, num: [0.0; 12], den: [0.0; 12] };
        for (d, &v) in tono.num.iter_mut().zip(num) {
            *d = 0.85 * g * v;
        }
        for (d, &v) in tono.den.iter_mut().zip(den) {
            *d = g * v;
        }
        Some(tono)
    }

    /// Aplica el posfiltro a la trama, con su transición en los primeros 2,5 ms
    /// cuando cambia.
    fn posfiltrar(&mut self, y: &mut [f32], nuevo: Option<Tono>) {
        let n = y.len();
        let w = [4, 4, 6, 8, 12][self.f.sr];
        let cuarto = n / 4;
        let base = self.salidas.len();
        // La entrada sin filtrar, con sus `w - 1` anteriores delante.
        let mut entrada = Vec::from(&self.cola[..w - 1]);
        entrada.extend_from_slice(y);
        self.cola[..w - 1].copy_from_slice(&y[n - (w - 1)..]);
        let mut buf = core::mem::take(&mut self.salidas);
        buf.extend_from_slice(y);
        // Un filtro sobre `[a, a + largo)` con la mezcla que va de `g0` a `g1`.
        let filtrar = |buf: &mut [f32], x: &[f32], a: usize, largo: usize, t: &Tono, g0: f32, g1: f32| {
            let periodo = t.periodo / 4;
            for i in 0..largo {
                let mezcla = g0 + (g1 - g0) * i as f32 / largo as f32;
                let mut suma = 0.0;
                for m in 0..w {
                    let entra = x[w - 1 + i - m];
                    let salio = (base + a + i + w / 2)
                        .checked_sub(periodo + 1 + m)
                        .and_then(|j| buf.get(j).copied())
                        .unwrap_or(0.0);
                    suma += t.num[m] * entra - t.den[m] * salio;
                }
                buf[base + a + i] = x[w - 1 + i] - mezcla * suma;
            }
        };
        let previo = self.tono;
        match (previo, nuevo) {
            (None, Some(t)) => filtrar(&mut buf, &entrada, 0, cuarto, &t, 0.0, 1.0),
            (Some(p), None) => filtrar(&mut buf, &entrada, 0, cuarto, &p, 1.0, 0.0),
            (Some(p), Some(t)) if p.periodo == t.periodo => filtrar(&mut buf, &entrada, 0, cuarto, &t, 1.0, 1.0),
            (Some(p), Some(t)) => {
                // Se quita el viejo y sobre lo que queda entra el nuevo.
                filtrar(&mut buf, &entrada, 0, cuarto, &p, 1.0, 0.0);
                let intermedia = Vec::from(&buf[base - (w - 1)..base + cuarto]);
                filtrar(&mut buf, &intermedia, 0, cuarto, &t, 0.0, 1.0);
            }
            (None, None) => {}
        }
        if let Some(t) = nuevo {
            filtrar(&mut buf, &entrada[cuarto..], cuarto, n - cuarto, &t, 1.0, 1.0);
        }
        y.copy_from_slice(&buf[base..]);
        buf.drain(..n);
        self.salidas = buf;
        self.tono = nuevo;
    }
}
