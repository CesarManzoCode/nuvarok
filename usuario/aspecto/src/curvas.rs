//! Curvas de Bézier y resorte, con la tabla calculada al prepararlas.

/// La salida en 129 puntos del tiempo, en 65536 = 1.
#[derive(Clone, Debug)]
pub struct Curva {
    tabla: [i32; 129],
}

/// Un punto de la Bézier cúbica de 0 a 1 en `s` (Q16).
fn bezier(a: i64, b: i64, s: i64) -> i64 {
    let r = 65536 - s;
    let t1 = (((3 * r * r) >> 16) * s) >> 16;
    let t2 = (((3 * r * s) >> 16) * s) >> 16;
    let t3 = (((s * s) >> 16) * s) >> 16;
    (t1 * a + t2 * b + t3 * 65536) >> 16
}

impl Curva {
    pub fn lineal() -> Curva {
        Curva { tabla: core::array::from_fn(|i| i as i32 * 512) }
    }

    /// Puntos de control `x1, y1, x2, y2` en 65536 = 1; las x, de 0 a 1.
    pub fn bezier(puntos: [i32; 4]) -> Curva {
        let x1 = i64::from(puntos[0].clamp(0, 65536));
        let x2 = i64::from(puntos[2].clamp(0, 65536));
        let y1 = i64::from(puntos[1].clamp(-655_360, 655_360));
        let y2 = i64::from(puntos[3].clamp(-655_360, 655_360));
        let tabla = core::array::from_fn(|i| {
            let t = i as i64 * 512;
            // x crece con s: se busca el s que da este tiempo.
            let (mut bajo, mut alto) = (0, 65536);
            while alto - bajo > 1 {
                let medio = (bajo + alto) / 2;
                if bezier(x1, x2, medio) < t { bajo = medio } else { alto = medio }
            }
            if i == 0 { 0 } else if i == 128 { 65536 } else { bezier(y1, y2, alto) as i32 }
        });
        Curva { tabla }
    }

    /// Un resorte que parte de 0 hacia 1: `rigidez` y `freno` referidos a la
    /// duración entera.
    pub fn resorte(rigidez: i32, freno: i32) -> Curva {
        let (k, c) = (i64::from(rigidez.clamp(1, 2000)), i64::from(freno.clamp(0, 500)));
        const UNO: i64 = 1 << 24;
        let (mut x, mut v) = (0i64, 0i64);
        let mut tabla = [0; 129];
        for i in 1..=1024 {
            v += (k * (UNO - x) - c * v) / 1024;
            x += v / 1024;
            if i % 8 == 0 {
                tabla[i / 8] = (x >> 8).clamp(-655_360, 655_360) as i32;
            }
        }
        tabla[128] = 65536;
        Curva { tabla }
    }

    /// Las curvas que tienen nombre de fábrica.
    pub fn de_fabrica(nombre: &str) -> Option<Curva> {
        let m = |v: i32| v * 65536 / 100;
        Some(match nombre {
            "lineal" => Curva::lineal(),
            "suave" => Curva::bezier([m(25), m(10), m(25), m(100)]),
            "entrar" => Curva::bezier([m(42), 0, m(100), m(100)]),
            "salir" => Curva::bezier([0, 0, m(58), m(100)]),
            "entrar_y_salir" => Curva::bezier([m(42), 0, m(58), m(100)]),
            "resorte" => Curva::resorte(200, 14),
            _ => return None,
        })
    }

    /// La salida en el tiempo `t` (0 a 65536); puede pasarse de 0 o de 65536.
    pub fn valor(&self, t: u32) -> i32 {
        let t = t.min(65536);
        let (i, f) = ((t / 512) as usize, (t % 512) as i32);
        if i >= 128 {
            return self.tabla[128];
        }
        self.tabla[i] + (((self.tabla[i + 1] - self.tabla[i]) * f) >> 9)
    }
}
