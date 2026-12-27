//! Las variantes y el reloj de píxel de cada una: qué divisores y en qué orden
//! se escriben.

/// Cada G200 de servidor tiene su PLL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variante {
    SeA,
    SeB,
    Ev,
    Wb,
    Eh,
    Er,
    Ew3,
    Eh3,
}

impl Variante {
    pub fn de(modelo: u16) -> Option<Variante> {
        Some(match modelo {
            0x0522 => Variante::SeA,
            0x0524 => Variante::SeB,
            0x0530 => Variante::Ev,
            0x0532 => Variante::Wb,
            0x0533 => Variante::Eh,
            0x0534 => Variante::Er,
            0x0536 => Variante::Ew3,
            0x0538 => Variante::Eh3,
            _ => return None,
        })
    }

    pub fn se(self) -> bool {
        matches!(self, Variante::SeA | Variante::SeB)
    }

    /// Bits de datos y de reloj del DDC en el registro de entrada y salida.
    pub fn lineas_ddc(self) -> (u8, u8) {
        match self {
            Variante::SeA | Variante::SeB | Variante::Ev | Variante::Wb | Variante::Ew3 => (1 << 0, 1 << 1),
            Variante::Eh | Variante::Er | Variante::Eh3 => (1 << 1, 1 << 0),
        }
    }
}

/// Divisores ya como se usan (sin restar uno).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Divisores {
    pub m: u32,
    pub n: u32,
    pub p: u32,
    pub s: u32,
}

impl Divisores {
    /// Los tres bytes de los registros: M, N y P.
    pub fn bytes(&self, variante: Variante, revision_se: u32) -> (u8, u8, u8) {
        let (m, n, p) = (self.m.wrapping_sub(1), self.n.wrapping_sub(1), self.p.wrapping_sub(1));
        let mut xm = m;
        let mut xp = (self.s << 3) | p;
        match variante {
            v if v.se() && revision_se >= 4 => xm |= 1 << 7,
            Variante::SeA | Variante::SeB | Variante::Eh | Variante::Eh3 => xm |= (n & (1 << 8)) >> 1,
            Variante::Wb | Variante::Ew3 => {
                xm |= (n & (1 << 8)) >> 1;
                xp |= (n & (0x3 << 9)) >> 3;
            }
            Variante::Ev | Variante::Er => {}
        }
        (xm as u8, n as u8, xp as u8)
    }
}

/// El mejor de los candidatos `(obtenido, divisores)`.
fn mejor(reloj: u32, candidatos: impl Iterator<Item = (u32, Divisores)>) -> Option<(u32, Divisores)> {
    candidatos.map(|(c, d)| (c.abs_diff(reloj), d)).min_by_key(|x| x.0)
}

fn d(m: u32, n: u32, p: u32, s: u32) -> Divisores {
    Divisores { m, n, p, s }
}

/// Los divisores para `reloj` kHz, o `None` si la PLL no llega.
pub fn calcular(variante: Variante, revision_se: u32, reloj: u32) -> Option<Divisores> {
    if reloj == 0 || reloj > 1_000_000 {
        return None;
    }
    let dentro = |f: u64, min: u64, max: u64| f >= min && f <= max;
    let en = |x: u32, min: u64, max: u64| dentro(u64::from(reloj) * u64::from(x), min, max);
    match variante {
        v if v.se() && revision_se >= 4 => {
            let r = reloj.max(25_000).saturating_mul(2);
            let ps = [16u32, 14, 12, 10, 8, 6, 4, 2, 1];
            let c = ps.iter().filter(|&&p| dentro(u64::from(r) * u64::from(p), 800_000, 1_600_000)).flat_map(|&p| {
                (50..=256u32).flat_map(move |n| (1..=32u32).map(move |m| (25_000 * n / (m * p), d(m, n, p, 0))))
            });
            mejor(r, c).filter(|x| x.0 <= r / 200).map(|x| x.1)
        }
        Variante::SeA | Variante::SeB => {
            let c = [8u32, 4, 2, 1].iter().filter(|&&p| en(p, 160_000, 320_000)).flat_map(|&p| {
                (17..256u32).flat_map(move |n| (1..32u32).map(move |m| (25_000 * n / (m * p), d(m, n, p, 0))))
            });
            mejor(reloj, c).filter(|x| x.0 <= reloj / 200).map(|x| x.1)
        }
        Variante::Ev => {
            let c = (1..=16u32).rev().filter(|&p| en(p, 150_000, 550_000)).flat_map(|p| {
                (1..257u32).flat_map(move |n| (1..17u32).map(move |m| (50_000 * n / (m * p), d(m, n, p, 0))))
            });
            mejor(reloj, c).map(|x| x.1)
        }
        Variante::Eh => {
            let c = [16u32, 8, 4, 2, 1].iter().filter(|&&p| en(p, 400_000, 800_000)).flat_map(|&p| {
                (1..33u32).flat_map(move |m| (17..257u32).map(move |n| (33_333 * n / (m * p), d(m, n, p, 0))))
            });
            mejor(reloj, c).map(|x| x.1)
        }
        Variante::Eh3 => {
            let c = (6..=150u32).rev().filter(|&m| en(m, 1_500_000, 3_000_000)).flat_map(|m| {
                (60..=120u32).rev().map(move |n| (25_000 * n / m, d(m + 1, n + 1, 1, 0)))
            });
            mejor(reloj, c).map(|x| x.1)
        }
        Variante::Er => {
            const DIV: [u32; 4] = [1, 2, 4, 8];
            let c = (0..4u32).flat_map(move |r| {
                (5..129u32).flat_map(move |n| {
                    let vco = 48_000 * (n + 1) / (r + 1);
                    (0..4u32).rev().filter(move |_| (1_056_000..=1_488_000).contains(&vco)).flat_map(move |m| {
                        (5..33u32).map(move |o| (vco / (DIV[m as usize % 4] * (o + 1)), d((m | (o << 3)) + 1, n + 1, r + 1, r)))
                    })
                })
            });
            mejor(reloj, c).map(|x| x.1)
        }
        Variante::Wb => {
            let c = (1..9u32).filter(|&p| en(p, 150_000, 550_000)).flat_map(|p| {
                (1..17u32).flat_map(move |m| (1..151u32).map(move |n| (48_000 * n / (m * p), d(m, n, p, 0))))
            });
            mejor(reloj, c).map(|x| x.1)
        }
        Variante::Ew3 => {
            let c = (1..8u32).flat_map(move |p| {
                (1..=p).filter(move |&q| en(p * q, 400_000, 800_000)).flat_map(move |q| {
                    (1..26u32).flat_map(move |m| (32..2048u32).map(move |n| (25_000 * n / (m * p * q), d(m + 1, n + 1, p + 1, q))))
                })
            });
            mejor(reloj, c).map(|x| x.1)
        }
    }
}
