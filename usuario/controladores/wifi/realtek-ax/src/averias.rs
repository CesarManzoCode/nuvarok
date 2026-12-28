//! Los fallos que el chip avisa de sí mismo. Según su nivel, el firmware lo
//! arregla solo, pide reiniciar el envío y la recepción (se conserva la
//! asociación) o solo queda arrancar entero.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::Regs;

use crate::anillos::Entrega;
use crate::chip::Chip;
use crate::transporte::Bus;

/// Lo que el equipo le dice al firmware: la orden y su disparo.
const AL_CHIP_DISPARO: u32 = 0x0160;
const AL_CHIP: u32 = 0x0168;
/// Lo que el firmware avisa: que hay algo y qué es.
const DEL_CHIP_HAY: u32 = 0x0164;
const DEL_CHIP: u32 = 0x016c;

/// Órdenes del equipo durante el reinicio del envío y la recepción.
const PARADO: u32 = 0x1;
const REANUDADO: u32 = 0x2;
const PREPARADO: u32 = 0x000a;

/// Avisos del firmware.
const LEVE_MAC0: u32 = 0x0001;
const LEVE_MAC1: u32 = 0x0002;
const LEVE_HECHO: u32 = 0x0003;
const LEVE_A_REINICIO: u32 = 0x0010;
const PREVIO: u32 = 0x0999;
const REINICIO: u32 = 0x1000;
const MAC_REINICIADO: u32 = 0x1001;
const TODO_RECUPERADO: u32 = 0x1002;
const REINICIO_FALLIDO: u32 = 0x1010;
const GRAVE: u32 = 0x2000;

/// Plazo de cada paso del firmware.
const PLAZO_US: u64 = 1_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Nivel {
    /// El chip lo arregla solo.
    Leve,
    /// Avisa de que va a pedir el reinicio.
    Previo,
    /// Pide reiniciar el envío y la recepción.
    Reiniciar,
    /// Solo se arregla arrancando entero.
    Entero,
    /// Un aviso que no toca ahora o no se conoce.
    Suelto,
}

fn nivel(codigo: u32) -> Nivel {
    // Los cuatro bits altos dicen que cayó el procesador del firmware (una
    // excepción, una comprobación suya o el vigilante del bus).
    if matches!(codigo >> 28, 1..=3) {
        return Nivel::Entero;
    }
    match codigo {
        LEVE_MAC0 | LEVE_MAC1 | LEVE_HECHO => Nivel::Leve,
        PREVIO => Nivel::Previo,
        REINICIO | LEVE_A_REINICIO => Nivel::Reiniciar,
        REINICIO_FALLIDO => Nivel::Entero,
        c if c >= GRAVE => Nivel::Entero,
        _ => Nivel::Suelto,
    }
}

/// El aviso pendiente del firmware, si lo hay, dándolo por recogido.
pub fn aviso(r: &mut Regs<Bus>, chip: Chip) -> Option<(Nivel, u32)> {
    let hay = r.l32(DEL_CHIP_HAY);
    if hay == 0 || hay == u32::MAX {
        return None;
    }
    let codigo = r.l32(DEL_CHIP);
    if chip.es_be() {
        r.e32(DEL_CHIP, 0);
    }
    r.e32(DEL_CHIP_HAY, 0);
    Some((nivel(codigo), codigo))
}

/// Lo que dicen los registros de error, para mostrarlo entero.
pub fn retrato(r: &mut Regs<Bus>, chip: Chip, codigo: u32) -> String {
    let cmac = if chip.es_be() { 0x1_0164 } else { 0xc164 };
    format!(
        "aviso {codigo:#010x}, estado {:#010x}, MAC de datos {:#010x}, MAC de radio {:#010x}",
        r.l32(0x8424),
        r.l32(0x8524),
        r.l32(cmac)
    )
}

/// Que los errores del MAC lleguen al procesador del chip, que es quien los
/// trata y avisa.
pub fn habilitar(r: &mut Regs<Bus>, be: bool) {
    if be {
        r.e32(0x8520, !(1 << 21));
        r.e32(0x1_0160, u32::MAX);
        r.e32(0x1_4160, u32::MAX);
    } else {
        r.e32(0x8520, u32::MAX);
        r.e32(0xc160, u32::MAX);
    }
}

fn decir(r: &mut Regs<Bus>, orden: u32, disparar: bool) {
    // El firmware recoge la orden anterior antes de la siguiente. Los que la
    // toman por aviso no borran el disparo: pasado el plazo se escribe igual.
    espera::hasta(100_000, || r.l32(AL_CHIP_DISPARO) == 0);
    r.e32(AL_CHIP, orden);
    if disparar {
        r.e32(AL_CHIP_DISPARO, 1);
    }
}

/// Espera a que el firmware diga `esperado`; los leves que lleguen entre medias
/// se dejan pasar y uno grave corta la espera.
fn esperar(r: &mut Regs<Bus>, chip: Chip, esperado: &[u32]) -> Result<(), Fallo> {
    let mut visto = None;
    espera::hasta(PLAZO_US, || match aviso(r, chip) {
        Some((n, codigo)) if esperado.contains(&codigo) || n == Nivel::Entero => {
            visto = Some(codigo);
            true
        }
        _ => false,
    });
    match visto {
        Some(c) if esperado.contains(&c) => Ok(()),
        Some(c) => Err(Fallo::protocolo(format!("el firmware avisó de un fallo grave ({c:#010x}) mientras se recuperaba"))),
        None => Err(Fallo::nuevo(Causa::PlazoVencido, "el firmware no avanzó en la recuperación")),
    }
}

/// El reinicio del envío y la recepción que pide el firmware, sin apagar el
/// chip ni perder la asociación. Con `previo` el firmware lo anunció antes y
/// sigue él solo cada paso, sin que se le dispare.
pub fn reiniciar(r: &mut Regs<Bus>, chip: Chip, previo: bool, entregas: &mut Vec<Entrega>) -> Result<(), Fallo> {
    if previo {
        decir(r, PREPARADO, true);
        esperar(r, chip, &[REINICIO, LEVE_A_REINICIO])?;
    }
    Bus::detener_para_reinicio(r, chip, entregas)?;
    decir(r, PARADO, !previo);
    esperar(r, chip, &[MAC_REINICIADO])?;
    Bus::reanudar_tras_reinicio(r, chip)?;
    decir(r, REANUDADO, !previo);
    esperar(r, chip, &[TODO_RECUPERADO])?;
    habilitar(r, chip.es_be());
    r.comprobar("recuperar el chip de un fallo")
}
