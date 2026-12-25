//! Esperar al hardware, siempre con un plazo.

use biblioteca::hilo;
use biblioteca::tiempo::monotonico;

use crate::fallo::Fallo;

/// Microsegundos que se espera dando vueltas antes de empezar a dormir.
const GIRO_US: u64 = 50;

/// Espera hasta `plazo_us` microsegundos a que `listo()` sea cierto. Da vueltas
/// lo que tarda un registro rápido y después duerme entre lecturas, cada vez un
/// poco más. Devuelve si se cumplió; mira una última vez al vencer.
pub fn hasta(plazo_us: u64, mut listo: impl FnMut() -> bool) -> bool {
    let inicio = monotonico();
    let mut pausa_us = 10u64;
    loop {
        if listo() {
            return true;
        }
        let pasado = u64::try_from(monotonico().saturating_sub(inicio)).unwrap_or(0) / 1000;
        if pasado >= plazo_us {
            return listo();
        }
        if pasado < GIRO_US {
            core::hint::spin_loop();
        } else {
            hilo::dormir_ns(pausa_us.min(plazo_us.saturating_sub(pasado)).max(1).saturating_mul(1000));
            pausa_us = pausa_us.saturating_mul(2).min(1000);
        }
    }
}

/// Como `hasta`, con un `Fallo` de plazo que dice qué se esperaba.
pub fn exigir(que: &str, plazo_us: u64, listo: impl FnMut() -> bool) -> Result<(), Fallo> {
    if hasta(plazo_us, listo) { Ok(()) } else { Err(Fallo::plazo(que)) }
}

/// Espera a que `leer()` cumpla `valor & mascara == esperado` y devuelve lo
/// leído. Al vencer, el fallo trae el último valor.
pub fn bits(que: &str, plazo_us: u64, mascara: u32, esperado: u32, mut leer: impl FnMut() -> u32) -> Result<u32, Fallo> {
    let mut ultimo = 0;
    let bien = hasta(plazo_us, || {
        ultimo = leer();
        ultimo & mascara == esperado
    });
    if bien {
        return Ok(ultimo);
    }
    Err(Fallo::plazo(&alloc::format!(
        "{} (quedó en {:#010x}; se esperaba {:#x} en los bits {:#x})",
        que, ultimo, esperado, mascara
    )))
}

/// Una pausa que pide el hardware: exacta si es corta, durmiendo si es larga.
pub fn pausa_us(us: u64) {
    if us > GIRO_US {
        hilo::dormir_ns(us.saturating_mul(1000));
        return;
    }
    let inicio = monotonico();
    while u64::try_from(monotonico().saturating_sub(inicio)).unwrap_or(u64::MAX) < us.saturating_mul(1000) {
        core::hint::spin_loop();
    }
}

pub fn pausa_ms(ms: u64) {
    pausa_us(ms.saturating_mul(1000));
}
