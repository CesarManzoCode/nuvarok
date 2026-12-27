//! La MDCT de bajo retardo de LC3 (tramas de 10 ms): ventana, plegado y una
//! DCT-IV de N puntos con una FFT compleja de N/2 (factores 2, 3 y 5).

use alloc::vec;
use alloc::vec::Vec;

use super::mat;

#[derive(Clone, Copy, Default)]
struct C {
    re: f32,
    im: f32,
}

impl C {
    fn giro(angulo: f32) -> C {
        C { re: mat::coseno(angulo), im: mat::seno(angulo) }
    }

    fn por(self, o: C) -> C {
        C { re: self.re * o.re - self.im * o.im, im: self.re * o.im + self.im * o.re }
    }
}

pub struct Mdct {
    n: usize,
    /// Muestras del final de la ventana que son cero.
    ceros: usize,
    ventana: &'static [f32],
    antes: Vec<C>,
    despues: Vec<C>,
    /// `e^(-2πik/(N/2))`.
    giros: Vec<C>,
}

/// FFT de `sal.len()` puntos de `ent[0], ent[paso], …`, por factores.
fn fft(ent: &[C], paso: usize, sal: &mut [C], giros: &[C]) {
    let n = sal.len();
    if n <= 1 {
        if let (Some(s), Some(e)) = (sal.first_mut(), ent.first()) {
            *s = *e;
        }
        return;
    }
    let p = [2usize, 3, 5].into_iter().find(|p| n.is_multiple_of(*p)).unwrap_or(n);
    let m = n / p;
    for r in 0..p {
        fft(&ent[r * paso..], paso * p, &mut sal[r * m..(r + 1) * m], giros);
    }
    let salto = giros.len() / n;
    let mut t = [C::default(); 5];
    for k in 0..m {
        for (r, v) in t.iter_mut().enumerate().take(p) {
            *v = sal[r * m + k].por(giros[(r * k * salto) % giros.len()]);
        }
        for q in 0..p {
            let mut a = C::default();
            for (r, v) in t.iter().enumerate().take(p) {
                let x = v.por(giros[(r * q * m * salto) % giros.len()]);
                a = C { re: a.re + x.re, im: a.im + x.im };
            }
            sal[q * m + k] = a;
        }
    }
}

impl Mdct {
    /// `n` es múltiplo de 16 y sus factores son 2, 3 y 5; la ventana mide
    /// `2n - 3n/8`.
    pub fn nueva(n: usize, ventana: &'static [f32]) -> Mdct {
        let pi = mat::PI;
        let antes = (0..n / 2).map(|i| C::giro(-pi * (4 * i + 1) as f32 / (4 * n) as f32)).collect();
        let despues = (0..n / 2).map(|i| C::giro(-pi * i as f32 / n as f32)).collect();
        let giros = (0..n / 2).map(|i| C::giro(-2.0 * pi * i as f32 / (n / 2) as f32)).collect();
        Mdct { n, ceros: 3 * n / 8, ventana, antes, despues, giros }
    }

    /// Muestras de historia que se guardan entre tramas.
    pub fn historia(&self) -> usize {
        self.n - self.ceros
    }

    /// DCT-IV con la escala √(2/N).
    fn dct4(&self, u: &[f32], y: &mut [f32]) {
        let n = self.n;
        let z: Vec<C> = (0..n / 2).map(|i| C { re: u[2 * i], im: u[n - 1 - 2 * i] }.por(self.antes[i])).collect();
        let mut f = vec![C::default(); n / 2];
        fft(&z, 1, &mut f, &self.giros);
        let escala = mat::raiz(2.0 / n as f32);
        for (k, v) in f.iter().enumerate() {
            let v = v.por(self.despues[k]);
            y[2 * k] = v.re * escala;
            y[n - 1 - 2 * k] = -v.im * escala;
        }
    }

    /// De `n` muestras nuevas (y la historia) a `n` coeficientes.
    pub fn directa(&self, historia: &mut [f32], x: &[f32], sal: &mut [f32]) {
        let n = self.n;
        let h = self.historia();
        // t = historia ++ nuevas; la ventana es cero desde 2n - ceros.
        let t = |i: usize| -> f32 {
            let v = if i < h { historia[i] } else { x.get(i - h).copied().unwrap_or(0.0) };
            v * self.ventana.get(i).copied().unwrap_or(0.0)
        };
        let medio = n / 2;
        let u: Vec<f32> = (0..n)
            .map(|m| {
                if m < medio {
                    -(t(3 * medio - 1 - m) + t(3 * medio + m))
                } else {
                    t(m - medio) - t(3 * medio - 1 - m)
                }
            })
            .collect();
        self.dct4(&u, sal);
        historia.copy_from_slice(&x[n - h..n]);
    }

    /// De `n` coeficientes a `n` muestras, sumando lo que quedó de la trama
    /// anterior.
    pub fn inversa(&self, memoria: &mut [f32], x: &[f32], sal: &mut [f32]) {
        let n = self.n;
        let medio = n / 2;
        let mut y = vec![0.0; n];
        self.dct4(x, &mut y);
        let t = |i: usize| -> f32 {
            let v = if i < medio {
                y[i + medio]
            } else if i < 3 * medio {
                -y[3 * medio - 1 - i]
            } else {
                -y[i - 3 * medio]
            };
            // La ventana de síntesis es la de análisis al revés.
            v * self.ventana.get(2 * n - 1 - i).copied().unwrap_or(0.0)
        };
        let h = self.historia();
        for (i, s) in sal.iter_mut().enumerate().take(n) {
            let previo = if i < h { memoria[i] } else { 0.0 };
            *s = previo + t(self.ceros + i);
        }
        for (i, m) in memoria.iter_mut().enumerate().take(h) {
            *m = t(n + self.ceros + i);
        }
    }
}
