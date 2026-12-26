//! Aceleración del puntero, en enteros: lo que no llega a una cuenta se guarda
//! para el siguiente movimiento.

use crate::config::Config;

/// Cuentas por milímetro de dedo sobre un panel, con ganancia 1.
const CUENTAS_POR_MM: i64 = 12;

/// Lo que se lleva de un puntero entre movimientos, en milésimas de cuenta.
#[derive(Clone, Copy, Debug, Default)]
pub struct Acumulador {
    x: i64,
    y: i64,
}

/// Raíz entera, para la longitud de un desplazamiento.
pub fn raiz(v: u64) -> u64 {
    v.isqrt()
}

/// La ganancia, en milésimas, según la velocidad: lineal entre los puntos.
fn curva(velocidad: i64, puntos: &[(i64, i64)]) -> i64 {
    let mut antes = puntos.first().copied().unwrap_or((0, 1000));
    for &(v, g) in puntos {
        if velocidad <= v {
            let tramo = (v - antes.0).max(1);
            return antes.1 + (g - antes.1) * (velocidad - antes.0).max(0) / tramo;
        }
        antes = (v, g);
    }
    antes.1
}

impl Acumulador {
    fn sacar(&mut self, x: i64, y: i64) -> (i32, i32) {
        self.x = self.x.saturating_add(x);
        self.y = self.y.saturating_add(y);
        let (cx, cy) = (self.x / 1000, self.y / 1000);
        self.x -= cx * 1000;
        self.y -= cy * 1000;
        (cx.clamp(-32767, 32767) as i32, cy.clamp(-32767, 32767) as i32)
    }

    /// Un movimiento de `dx`, `dy` micrómetros de dedo hecho en `dt_us`.
    pub fn panel(&mut self, dx: i32, dy: i32, dt_us: u32, config: &Config) -> (i32, i32) {
        let (dx, dy) = (i64::from(dx), i64::from(dy));
        let largo = raiz((dx.saturating_mul(dx)).saturating_add(dy.saturating_mul(dy)) as u64) as i64;
        // Micrómetros por milisegundo son milímetros por segundo.
        let velocidad = largo.saturating_mul(1000) / i64::from(dt_us.clamp(1000, 100_000));
        let ganancia = if config.panel_aceleracion {
            curva(velocidad, &[(0, 600), (40, 1000), (150, 1800), (400, 3000)])
        } else {
            1000
        };
        // Un micrómetro por `CUENTAS_POR_MM` es una milésima de cuenta.
        let factor = ganancia * i64::from(config.panel_velocidad);
        let escalar = |d: i64| d.saturating_mul(CUENTAS_POR_MM).saturating_mul(factor) / 1_000_000;
        self.sacar(escalar(dx), escalar(dy))
    }

    /// Las cuentas de un ratón: sin aceleración ni cambio de velocidad salen
    /// como entran.
    pub fn raton(&mut self, dx: i32, dy: i32, dt_us: u32, config: &Config) -> (i32, i32) {
        if !config.raton_aceleracion && config.raton_velocidad == 1000 {
            return (dx, dy);
        }
        let (dx, dy) = (i64::from(dx), i64::from(dy));
        let largo = raiz((dx.saturating_mul(dx)).saturating_add(dy.saturating_mul(dy)) as u64) as i64;
        // Cuentas por segundo.
        let velocidad = largo.saturating_mul(1_000_000) / i64::from(dt_us.clamp(1000, 100_000));
        let ganancia = if config.raton_aceleracion {
            curva(velocidad, &[(0, 1000), (400, 1000), (1600, 1800), (4000, 2500)])
        } else {
            1000
        };
        let factor = ganancia * i64::from(config.raton_velocidad);
        let escalar = |d: i64| d.saturating_mul(factor) / 1000;
        self.sacar(escalar(dx), escalar(dy))
    }
}
