//! Los relojes de la pantalla: el de proceso (DISPCLK), el de las tuberías
//! (DPPCLK) y el mínimo de memoria los maneja el procesador de energía por su
//! buzón del BIOS de video. Los de las demás generaciones, `dcn::relojes`.

use super::registros::*;
use crate::dcn::generacion::FuenteRelojes;
use crate::dcn::relojes::{self as generales, Reloj, divisor};
use crate::smu::v12::{self as smu, RelojPantalla};
use crate::interfaz::{Bloque, R};

/// El oscilador del que sale DISPCLK.
const OSCILADOR_KHZ: u64 = 3_600_000;
/// Reloj de datos que se pide como mínimo con la pantalla encendida.
const DATOS_MINIMO_KHZ: u32 = 400_000;

/// Los contadores de relojes de pantalla están en la segunda instancia del
/// bloque de relojes, a esta distancia de la primera.
const CONTADORES: u32 = 0x200;
/// Frecuencia medida de DISPCLK y de DPPCLK, en unidades de 100 kHz.
const CUENTA_DISPCLK: u32 = CONTADORES + 0x8a;
const CUENTA_DPPCLK: u32 = CONTADORES + 0x8b;
/// Lo que se espera a que un reloj pedido se vea en su contador.
const PLAZO_RELOJ_US: u64 = 20_000;

/// Los pone la SMU 12 (Renoir y Cezanne).
fn de_smu12(p: Puerto) -> bool {
    p.g.relojes == FuenteRelojes::Smu12
}

/// DISPCLK y DPPCLK que hay ahora, en kHz (0 si no se pueden saber). Los mide
/// la gráfica; el divisor de DISPCLK (el que deja la SMU, bits 14:8) solo
/// sirve de respaldo.
pub fn actuales(p: Puerto) -> (u32, u32) {
    if !de_smu12(p) {
        return generales::actuales(p.regs);
    }
    let cuenta = |r| match p.regs.leer(Bloque::Clka, 0, r) {
        v @ 1..=0xffff => v * 100,
        _ => 0,
    };
    let disp = match cuenta(CUENTA_DISPCLK) {
        0 => (4 * OSCILADOR_KHZ).checked_div(u64::from(divisor(p.lr(DISPCLK_DIVISOR) >> 8 & 0x7f))).unwrap_or(0) as u32,
        khz => khz,
    };
    (disp, cuenta(CUENTA_DPPCLK))
}

/// Dos lecturas del mismo reloj: la cuenta baila en su última cifra.
pub fn parecidos(a: u32, b: u32) -> bool {
    a.abs_diff(b) <= a.max(b) / 200
}

/// Sube DISPCLK y DPPCLK para `pixel_khz` si hace falta (nunca los baja) y
/// asegura el mínimo de memoria. `pixel_khz` cubre todo lo que está encendido:
/// un reloj que no se puede leer se pide para eso, nunca para menos.
pub fn asegurar(p: Puerto, pixel_khz: u32, dormido_khz: u32) -> R<()> {
    if p.g.relojes == FuenteRelojes::Atom {
        // Los sube `doce::relojes` al encender la salida.
        return Ok(());
    }
    let hace_falta = (u64::from(pixel_khz) * 101 / 100) as u32;
    let (disp, dpp) = actuales(p);
    let memoria = || -> R<()> {
        if de_smu12(p) {
            smu::reloj_pantalla(p.regs, RelojPantalla::LecturaMinimo, DATOS_MINIMO_KHZ)?;
            smu::reloj_pantalla(p.regs, RelojPantalla::LecturaReposo, dormido_khz)?;
        } else {
            generales::pedir(p.regs, Reloj::Lectura, DATOS_MINIMO_KHZ.max(dormido_khz.saturating_mul(3) / 2))?;
            generales::pedir(p.regs, Reloj::Reposo, dormido_khz)?;
        }
        Ok(())
    };
    // En Raven es la lectura la que trae la tensión para los otros dos.
    let primero = p.g.relojes == FuenteRelojes::Smu10;
    if primero {
        memoria()?;
    }
    if disp < hace_falta {
        poner_disp(p, hace_falta)?;
    }
    if dpp < hace_falta {
        poner_dpp(p, hace_falta)?;
    }
    if !primero {
        memoria()?;
    }
    let mut pasado = 0;
    loop {
        let (disp, dpp) = actuales(p);
        if disp >= pixel_khz && dpp >= pixel_khz {
            return Ok(());
        }
        if pasado >= PLAZO_RELOJ_US {
            return Err(falla!(
                "los relojes de pantalla quedaron en {} y {} kHz y el modo pide {} (divisores {:#x})",
                disp, dpp, pixel_khz, p.lr(DISPCLK_DIVISOR)
            ));
        }
        p.pausa(100);
        pasado += 100;
    }
}

pub fn poner_disp(p: Puerto, khz: u32) -> R<()> {
    if !de_smu12(p) {
        return generales::pedir(p.regs, Reloj::Composicion, khz).map(drop);
    }
    smu::reloj_pantalla(p.regs, RelojPantalla::Composicion, khz).map(drop)
}

pub fn poner_dpp(p: Puerto, khz: u32) -> R<()> {
    if !de_smu12(p) {
        return generales::pedir(p.regs, Reloj::Tuberias, khz).map(drop);
    }
    smu::reloj_pantalla(p.regs, RelojPantalla::Tuberias, khz).map(drop)
}

/// Avisa el reloj del enlace para que el voltaje lo aguante.
pub fn voltaje_enlace(p: Puerto, khz: u32) -> R<()> {
    if !de_smu12(p) {
        return generales::pedir(p.regs, Reloj::Enlace, khz).map(drop);
    }
    smu::reloj_pantalla(p.regs, RelojPantalla::Enlace, khz).map(drop)
}

/// Contador libre de 100 MHz de la gráfica.
pub fn contador(p: Puerto) -> u64 {
    const ALTA: u32 = 0x25;
    const BAJA: u32 = 0x26;
    let l = |r| p.regs.leer(Bloque::Smuio, 1, r);
    loop {
        let (a, b, c) = (l(ALTA), l(BAJA), l(ALTA));
        if a == c {
            return u64::from(a) << 32 | u64::from(b);
        }
    }
}
