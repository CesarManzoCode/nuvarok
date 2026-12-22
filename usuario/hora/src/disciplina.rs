//! Cómo se lleva el reloj a la hora medida.
//!
//! La primera corrección (al arrancar y al reanudar) puede saltar en cualquier
//! sentido. Después el reloj no vuelve a atrasarse de golpe salvo un desfase
//! enorme: se corrige su velocidad. Solo adelanta de golpe si dos mediciones
//! seguidas lo ven atrasado más que el umbral de salto.

use alloc::vec::Vec;

/// Mediciones con las que se estima la deriva.
const HISTORIAL: usize = 16;
/// Tramo mínimo entre la primera y la última para fiarse de la pendiente.
const TRAMO_MINIMO_NS: i64 = 256_000_000_000;
/// La deriva y la corrección total no pasan de lo que admite el núcleo.
pub const MAX_AJUSTE_PPB: i64 = 500_000;
/// En cuánto tiempo, como poco, se quiere absorber un desfase.
const CONSTANTE_MINIMA_S: i64 = 16;

/// Lo que hay que hacerle al reloj.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Correccion {
    /// Sumarle `ns` de golpe. `enorme`: atrasa o adelanta tanto que hay que avisarlo.
    Saltar { ns: i64, enorme: bool },
    /// Correr a `ppb` durante `duracion_ns` y después a la deriva.
    Ajustar { ppb: i64, duracion_ns: i64 },
}

#[derive(Clone, Copy, Debug)]
pub struct Umbrales {
    pub salto_ns: i64,
    pub enorme_ns: i64,
    pub max_ajuste_ppb: i64,
}

#[derive(Debug)]
pub struct Disciplina {
    /// Todavía no hubo corrección desde el arranque o la reanudación.
    pub primera: bool,
    pub deriva_ppb: i64,
    /// `(instante, desfase_mono)` de las últimas mediciones.
    historial: Vec<(i64, i64)>,
    atrasos_seguidos: u32,
}

impl Default for Disciplina {
    fn default() -> Disciplina {
        Disciplina { primera: true, deriva_ppb: 0, historial: Vec::new(), atrasos_seguidos: 0 }
    }
}

impl Disciplina {
    /// Tras dormir: el monotónico no contó lo dormido y la hora viene del RTC.
    /// La deriva medida sigue valiendo.
    pub fn reiniciar(&mut self) {
        self.primera = true;
        self.historial.clear();
        self.atrasos_seguidos = 0;
    }

    /// Mueve el historial (un segundo intercalar).
    pub fn desplazar(&mut self, ns: i64) {
        for m in &mut self.historial {
            m.1 = m.1.saturating_add(ns);
        }
    }

    /// Anota una medición y vuelve a estimar la deriva: la pendiente, por
    /// mínimos cuadrados, de `desfase_mono` en el tiempo. No depende de las
    /// correcciones que se le hayan hecho al reloj de pared.
    pub fn anotar(&mut self, instante: i64, desfase_mono: i64, salto_ns: i64) {
        if let Some(&(antes, anterior)) = self.historial.last() {
            let esperado = anterior + (i128::from(self.deriva_ppb) * i128::from(instante - antes) / 1_000_000_000) as i64;
            // Una discontinuidad (el servidor cambió su hora) no es deriva.
            if (desfase_mono - esperado).abs() > salto_ns {
                self.historial.clear();
            }
        }
        if self.historial.len() >= HISTORIAL {
            self.historial.remove(0);
        }
        self.historial.push((instante, desfase_mono));
        let (Some(&(t0, o0)), Some(&(t1, _))) = (self.historial.first(), self.historial.last()) else { return };
        if self.historial.len() < 4 || t1 - t0 < TRAMO_MINIMO_NS {
            return;
        }
        let n = self.historial.len() as i128;
        // En milisegundos y nanosegundos: la pendiente sale en partes por millón.
        let x = |t: i64| i128::from((t - t0) / 1_000_000);
        let mx = self.historial.iter().map(|m| x(m.0)).sum::<i128>() / n;
        let my = self.historial.iter().map(|m| i128::from(m.1 - o0)).sum::<i128>() / n;
        let (mut arriba, mut abajo) = (0i128, 0i128);
        for &(t, o) in &self.historial {
            arriba += (x(t) - mx) * (i128::from(o - o0) - my);
            abajo += (x(t) - mx) * (x(t) - mx);
        }
        if abajo != 0 {
            self.deriva_ppb = (arriba * 1000 / abajo).clamp(i128::from(-MAX_AJUSTE_PPB), i128::from(MAX_AJUSTE_PPB)) as i64;
        }
    }

    /// Qué hacer con un desfase de `desfase_ns` (positivo: el reloj va atrasado).
    pub fn corregir(&mut self, desfase_ns: i64, intervalo_s: i64, u: &Umbrales) -> Correccion {
        let grande = desfase_ns.unsigned_abs() > u.salto_ns.unsigned_abs();
        let enorme = desfase_ns.unsigned_abs() > u.enorme_ns.unsigned_abs();
        let primera = core::mem::replace(&mut self.primera, false);
        if grande && desfase_ns > 0 {
            self.atrasos_seguidos += 1;
        } else {
            self.atrasos_seguidos = 0;
        }
        if (primera && grande) || enorme || self.atrasos_seguidos >= 2 {
            self.atrasos_seguidos = 0;
            return Correccion::Saltar { ns: desfase_ns, enorme: enorme && !primera };
        }
        let constante_s = intervalo_s.max(CONSTANTE_MINIMA_S);
        let fase = desfase_ns / constante_s;
        let tope = u.max_ajuste_ppb.clamp(0, MAX_AJUSTE_PPB);
        let ppb = self.deriva_ppb.saturating_add(fase).clamp(-tope, tope);
        // Con la corrección topada, absorber la fase lleva más que la constante.
        let efectiva = ppb - self.deriva_ppb;
        let duracion_ns = if efectiva != 0 && (efectiva > 0) == (desfase_ns > 0) {
            (i128::from(desfase_ns) * 1_000_000_000 / i128::from(efectiva)).min(i128::from(i64::MAX / 4)) as i64
        } else {
            0
        };
        Correccion::Ajustar { ppb, duracion_ns }
    }
}

/// El primer instante (ns desde 1970) del mes siguiente al de `pared`: ahí cae
/// un segundo intercalar anunciado.
pub fn fin_de_mes(pared_ns: i64) -> i64 {
    const DIA: i64 = 86_400_000_000_000;
    let mut medianoche = (pared_ns.div_euclid(DIA) + 1) * DIA;
    while biblioteca::tiempo::FechaHora::desde_ns(medianoche).dia != 1 {
        medianoche += DIA;
    }
    medianoche
}
