//! Los efectos de fuerza guardados aquí y sumados en una sola fuerza, para los
//! volantes que solo la reciben así.

use alloc::vec::Vec;

use biblioteca::tiempo::Instante;
use controlador::familias::entrada::{Efecto, Envolvente, Forma, efecto};
use controlador::{Causa, Fallo};

pub const RANURAS: u16 = 16;
const TOPE: i64 = 32767;

#[derive(Clone, Copy)]
struct Ranura {
    efecto: Efecto,
    /// Desde cuándo suena y cuántas veces se repite.
    sonando: Option<(Instante, u8)>,
}

#[derive(Default)]
pub struct Mezcla {
    ranuras: Vec<Option<Ranura>>,
}

/// Seno de un ángulo en centésimas de grado, de -32767 a 32767 (aproximación
/// de Bhaskara).
fn seno(centesimas: i64) -> i64 {
    let a = centesimas.rem_euclid(36000);
    let (x, signo) = if a < 18000 { (a, 1) } else { (a - 18000, -1) };
    let p = x * (18000 - x);
    signo * 4 * p * TOPE / (405_000_000 - p)
}

/// El nivel de una onda en la fase dada.
fn onda(cual: u32, fase: i64) -> i64 {
    let f = fase.rem_euclid(36000);
    match cual {
        efecto::CUADRADA => {
            if f < 18000 {
                TOPE
            } else {
                -TOPE
            }
        }
        efecto::TRIANGULAR => match f {
            0..9000 => f * TOPE / 9000,
            9000..27000 => (18000 - f) * TOPE / 9000,
            _ => (f - 36000) * TOPE / 9000,
        },
        efecto::SIERRA_SUBE => f * 2 * TOPE / 36000 - TOPE,
        efecto::SIERRA_BAJA => TOPE - f * 2 * TOPE / 36000,
        _ => seno(f),
    }
}

/// La magnitud (sin signo) tras la envolvente, a `t` ms de empezar.
fn envolver(e: Envolvente, magnitud: i64, t: i64, duracion: i64) -> i64 {
    let ataque = i64::from(e.ataque_ms);
    if ataque > 0 && t < ataque {
        let desde = i64::from(e.ataque_nivel);
        return desde + (magnitud - desde) * t / ataque;
    }
    let caida = i64::from(e.caida_ms);
    if caida > 0 && duracion > 0 && t > duracion - caida {
        let hasta = i64::from(e.caida_nivel);
        return hasta + (magnitud - hasta) * (duracion - t).max(0) / caida;
    }
    magnitud
}

/// La fuerza de un efecto a `t` ms de empezar una repetición.
fn fuerza(e: &Efecto, t: i64) -> i64 {
    let duracion = i64::from(e.duracion_ms);
    let con_signo = |nivel: i64| envolver(e.envolvente, nivel.abs(), t, duracion) * nivel.signum();
    match e.forma {
        Forma::Constante { nivel } => con_signo(i64::from(nivel)),
        Forma::Rampa { inicio, fin } => {
            let (a, b) = (i64::from(inicio), i64::from(fin));
            con_signo(a + (b - a) * t / duracion.max(1))
        }
        Forma::Periodica { onda: cual, magnitud, desplazamiento, fase, periodo_ms } => {
            let periodo = i64::from(periodo_ms.max(1));
            let en = (t % periodo) * 36000 / periodo + i64::from(fase);
            let m = i64::from(magnitud);
            i64::from(desplazamiento) + envolver(e.envolvente, m.abs(), t, duracion) * m.signum() * onda(cual, en) / TOPE
        }
        Forma::Condicion { .. } => 0,
    }
}

impl Mezcla {
    pub fn cargar(&mut self, e: &Efecto, ranura: Option<u16>) -> Result<u16, Fallo> {
        if let Some(r) = ranura {
            let puesta = self.ranuras.get_mut(usize::from(r)).and_then(Option::as_mut);
            let Some(p) = puesta else {
                return Err(Fallo::nuevo(Causa::Argumento, "esa ranura de efecto no está reservada"));
            };
            p.efecto = *e;
            return Ok(r);
        }
        let nueva = Some(Ranura { efecto: *e, sonando: None });
        if let Some(n) = self.ranuras.iter().position(Option::is_none) {
            self.ranuras[n] = nueva;
            return Ok(n as u16);
        }
        if self.ranuras.len() >= usize::from(RANURAS) {
            return Err(Fallo::nuevo(Causa::Lleno, "demasiados efectos guardados"));
        }
        self.ranuras.push(nueva);
        Ok((self.ranuras.len() - 1) as u16)
    }

    fn ranura(&mut self, r: u16) -> Result<&mut Option<Ranura>, Fallo> {
        self.ranuras
            .get_mut(usize::from(r))
            .filter(|p| p.is_some())
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "no hay un efecto en esa ranura"))
    }

    pub fn reproducir(&mut self, r: u16, veces: u8) -> Result<(), Fallo> {
        if let Some(p) = self.ranura(r)? {
            p.sonando = (veces > 0).then(|| (Instante::ahora(), veces));
        }
        Ok(())
    }

    pub fn borrar(&mut self, r: u16) -> Result<(), Fallo> {
        *self.ranura(r)? = None;
        Ok(())
    }

    pub fn parar(&mut self) {
        self.ranuras.iter_mut().flatten().for_each(|r| r.sonando = None);
    }

    /// Las condiciones (resorte, amortiguador…) que están sonando.
    pub fn condiciones(&self) -> impl Iterator<Item = &Efecto> {
        let sonando = self.ranuras.iter().flatten().filter(|r| r.sonando.is_some());
        sonando.map(|r| &r.efecto).filter(|e| matches!(e.forma, Forma::Condicion { .. }))
    }

    pub fn suena(&self) -> bool {
        self.ranuras.iter().flatten().any(|r| r.sonando.is_some())
    }

    /// La suma de todo lo que suena ahora en el eje del volante, y deja de
    /// sonar lo que ya terminó.
    pub fn total(&mut self, ahora: Instante) -> i16 {
        let mut total = 0i64;
        for r in self.ranuras.iter_mut().flatten() {
            let Some((desde, veces)) = r.sonando else { continue };
            let t = ahora.como_ns().saturating_sub(desde.como_ns()) / 1_000_000;
            let espera = i64::from(r.efecto.retardo_ms);
            let duracion = i64::from(r.efecto.duracion_ms);
            let vuelta = espera + duracion;
            if duracion > 0 && t >= vuelta * i64::from(veces) {
                r.sonando = None;
                continue;
            }
            let en = if duracion > 0 { t % vuelta.max(1) } else { t };
            if en < espera {
                continue;
            }
            // La dirección se proyecta sobre el eje (9000 es de lleno).
            total += fuerza(&r.efecto, en - espera) * seno(i64::from(r.efecto.direccion)) / TOPE;
        }
        total.clamp(-TOPE, TOPE) as i16
    }
}
