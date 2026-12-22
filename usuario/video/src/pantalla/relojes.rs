//! Los relojes de la pantalla: el de proceso (DISPCLK), el de las tuberías
//! (DPPCLK) y el mínimo de memoria los maneja el procesador de energía por su
//! buzón del BIOS de video; el de píxel de DP sale de un divisor propio.

use super::registros::*;
use crate::interfaz::{Bloque, R};

/// Buzón del procesador de energía para la pantalla (segmento 0 de MP1). Es
/// otro que el de `gpu`: no se estorban.
const BUZON_MENSAJE: u32 = 0x283;
const BUZON_DATO: u32 = 0x293;
const BUZON_RESPUESTA: u32 = 0x29b;

const PEDIR_DISPCLK: u32 = 4;
const PEDIR_DPPCLK: u32 = 7;
const PEDIR_MINIMO_DATOS: u32 = 8;
const PEDIR_MINIMO_DORMIDO: u32 = 9;
const PEDIR_VOLTAJE_FISICO: u32 = 0xa;

/// Reloj de referencia de DP de esta familia.
pub const REFERENCIA_DP_KHZ: u32 = 600_000;
/// El oscilador del que sale DISPCLK.
const OSCILADOR_KHZ: u64 = 3_600_000;
/// Reloj de datos que se pide como mínimo con la pantalla encendida.
const DATOS_MINIMO_KHZ: u32 = 400_000;

/// Manda un mensaje y devuelve el dato con que contesta.
fn mensaje(p: Puerto, cual: u32, dato: u32) -> R<u32> {
    let mp1 = Bloque::Mp1;
    let listo = |cuando: &str| -> R<u32> {
        let mut pasado = 0;
        loop {
            let v = p.regs.leer(mp1, 0, BUZON_RESPUESTA);
            if v != 0 {
                return Ok(v);
            }
            if pasado >= 200_000 {
                return Err(falla!("procesador de energía: {} el mensaje {} (dato {}) la respuesta sigue en 0 tras {} us", cuando, cual, dato, pasado));
            }
            p.pausa(10);
            pasado += 10;
        }
    };
    listo("antes de")?;
    p.regs.escribir(mp1, 0, BUZON_RESPUESTA, 0);
    p.regs.escribir(mp1, 0, BUZON_DATO, dato);
    p.regs.escribir(mp1, 0, BUZON_MENSAJE, cual);
    let r = listo("tras")?;
    if r != 1 {
        let causa = match r {
            0xff => "falló",
            0xfe => "no lo conoce",
            0xfd => "le falta un requisito",
            0xfc => "está ocupado",
            _ => "respuesta desconocida",
        };
        return Err(falla!("procesador de energía: mensaje {} con dato {}: {} ({:#x})", cual, dato, causa, r));
    }
    Ok(p.regs.leer(mp1, 0, BUZON_DATO))
}

/// El divisor que codifica un identificador de 7 bits, en cuartos.
fn divisor(id: u32) -> u64 {
    u64::from(match id {
        0x08..=0x3f => id,
        0x40..=0x5f => 64 + 2 * (id - 0x40),
        0x60..=0x7d => 128 + 4 * (id - 0x60),
        0x7e | 0x7f => 248 + 264 * (id - 0x7e),
        _ => return 0,
    })
}

/// DISPCLK y DPPCLK que hay ahora, en kHz (0 si el divisor no se entiende).
pub fn actuales(p: Puerto) -> (u32, u32) {
    let v = p.lr(DISPCLK_DIVISOR);
    let de = |id: u32| (4 * OSCILADOR_KHZ).checked_div(divisor(id)).unwrap_or(0) as u32;
    (de(v & 0x7f), de(v >> 24 & 0x7f))
}

/// Sube DISPCLK y DPPCLK para `pixel_khz` si hace falta (nunca los baja) y
/// asegura el mínimo de memoria.
pub fn asegurar(p: Puerto, pixel_khz: u32, dormido_khz: u32) -> R<()> {
    let hace_falta = (u64::from(pixel_khz) * 101 / 100) as u32;
    let (disp, dpp) = actuales(p);
    if disp < hace_falta {
        poner_disp(p, hace_falta)?;
    }
    if dpp < hace_falta {
        mensaje(p, PEDIR_DPPCLK, hace_falta.div_ceil(1000))?;
    }
    mensaje(p, PEDIR_MINIMO_DATOS, DATOS_MINIMO_KHZ / 1000)?;
    mensaje(p, PEDIR_MINIMO_DORMIDO, dormido_khz.div_ceil(1000))?;
    let (disp, dpp) = actuales(p);
    if disp < pixel_khz || dpp < pixel_khz {
        return Err(falla!(
            "los relojes de pantalla quedaron en {} y {} kHz y el modo pide {} (divisores {:#x})",
            disp, dpp, pixel_khz, p.lr(DISPCLK_DIVISOR)
        ));
    }
    Ok(())
}

pub fn poner_disp(p: Puerto, khz: u32) -> R<()> {
    mensaje(p, PEDIR_DISPCLK, khz.div_ceil(1000)).map(drop)
}

pub fn poner_dpp(p: Puerto, khz: u32) -> R<()> {
    mensaje(p, PEDIR_DPPCLK, khz.div_ceil(1000)).map(drop)
}

/// Avisa el reloj del enlace para que el voltaje lo aguante.
pub fn voltaje_enlace(p: Puerto, khz: u32) -> R<()> {
    mensaje(p, PEDIR_VOLTAJE_FISICO, khz.div_ceil(1000)).map(drop)
}

/// La tubería `i` recibe el DPPCLK entero.
pub fn dpp_entero(p: Puerto, i: usize) {
    p.er(DPPCLK_DTO + i as u32, 0xff | 0xff << 16);
    p.cr(DPPCLK_DTO_CONTROL, 1 << (4 * i), 1 << (4 * i));
}

/// Genera el reloj de píxel de `otg` desde la referencia de DP: fase/módulo en Hz.
pub fn pixel_dp(p: Puerto, otg: usize, khz: u32) {
    p.er(inst(DTO_FASE, PASO_RELOJ_OTG, otg), khz * 1000);
    p.er(inst(DTO_MODULO, PASO_RELOJ_OTG, otg), REFERENCIA_DP_KHZ * 1000);
    p.cr(inst(RELOJ_PIXEL, PASO_RELOJ_OTG, otg), DTO_HABILITADO, DTO_HABILITADO);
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
