//! Quién pone los relojes de la pantalla en las gráficas que no son Renoir ni
//! Cezanne: las integradas, por el buzón del BIOS de video; las tarjetas, por
//! el buzón que su procesador de energía guarda para la pantalla, y las que
//! además lo necesitan, con el divisor de la propia pantalla (I-087).

use alloc::format;

use super::generacion::{FuenteRelojes, Generacion};
use super::vista::TAL_CUAL;
use crate::base::registros::Mmio;
use crate::interfaz::{Bloque, Falla, R, Registros, RegistrosAbsolutos as _};

/// Los relojes que se piden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reloj {
    /// DISPCLK: composición de la pantalla.
    Composicion,
    /// DPPCLK: tuberías de píxeles.
    Tuberias,
    /// DCFCLK mínimo: lectura de la memoria.
    Lectura,
    /// DCFCLK mínimo en reposo profundo.
    Reposo,
    /// PHYCLK: reloj del enlace, con el que se fija la tensión.
    Enlace,
}

const PLAZO_US: u64 = 2_000_000;

/// Los tres registros de un buzón: orden, argumento y respuesta.
#[derive(Clone, Copy)]
enum Buzon {
    /// En el primer segmento del procesador de energía; con la orden, si no
    /// está ahí, por el índice (dirección en palabras).
    Mp1 { orden: u32, dato: u32, respuesta: u32, orden_indirecta: Option<u32> },
    /// Direcciones absolutas, en palabras.
    Absoluto,
}

const BUZON_BIOS: Buzon = Buzon::Mp1 { orden: 0x283, dato: 0x293, respuesta: 0x29b, orden_indirecta: None };
const BUZON_315: Buzon = Buzon::Mp1 { orden: 0, dato: 0x265, respuesta: 0x266, orden_indirecta: Some(0x3b1_050c / 4) };
/// El general de Raven y de Navi 1x: el de la pantalla no existe en ellas.
const BUZON_GENERAL: Buzon = Buzon::Mp1 { orden: 0x282, dato: 0x292, respuesta: 0x29a, orden_indirecta: None };

/// Lo que aguantan las tuberías de Raven.
const DPPCLK_MAXIMO_MHZ: u32 = 720;

const DAL_ORDEN: u32 = 0x1628a;
const DAL_DATO: u32 = 0x16273;
const DAL_RESPUESTA: u32 = 0x16274;

impl Buzon {
    fn respuesta(self, regs: &dyn Registros) -> u32 {
        match self {
            Buzon::Mp1 { respuesta, .. } => regs.leer(Bloque::Mp1, 0, respuesta),
            Buzon::Absoluto => regs.leer_absoluto(DAL_RESPUESTA),
        }
    }

    fn esperar(self, regs: &dyn Registros, que: &str) -> R<u32> {
        let mut pasado = 0;
        loop {
            match self.respuesta(regs) {
                0 | u32::MAX if pasado < PLAZO_US => {}
                0 | u32::MAX => return Err(Falla::nueva(format!("el procesador de energía no responde a «{que}» en {PLAZO_US} us"))),
                v => return Ok(v),
            }
            regs.pausa_us(10);
            pasado += 10;
        }
    }

    fn mandar(self, regs: &dyn Registros, que: &str, mensaje: u32, argumento: u32) -> R<u32> {
        // Es uno solo: primero termina el mensaje anterior.
        self.esperar(regs, que)?;
        match self {
            Buzon::Mp1 { orden, dato, respuesta, orden_indirecta } => {
                regs.escribir(Bloque::Mp1, 0, respuesta, 0);
                regs.escribir(Bloque::Mp1, 0, dato, argumento);
                match orden_indirecta {
                    // Por el índice la escritura puede perderse: se comprueba.
                    Some(palabra) => {
                        for _ in 0..10 {
                            regs.escribir_absoluto(palabra, mensaje);
                            if regs.leer_absoluto(palabra) == mensaje {
                                break;
                            }
                        }
                    }
                    None => regs.escribir(Bloque::Mp1, 0, orden, mensaje),
                }
            }
            Buzon::Absoluto => {
                regs.escribir_absoluto(DAL_RESPUESTA, 0);
                regs.escribir_absoluto(DAL_DATO, argumento);
                regs.escribir_absoluto(DAL_ORDEN, mensaje);
            }
        }
        match self.esperar(regs, que)? {
            1 => Ok(match self {
                Buzon::Mp1 { dato, .. } => regs.leer(Bloque::Mp1, 0, dato),
                Buzon::Absoluto => regs.leer_absoluto(DAL_DATO),
            }),
            r => Err(Falla::nueva(format!(
                "el procesador de energía respondió {r:#x} a «{que}» ({mensaje:#x}, argumento {argumento:#x})"
            ))),
        }
    }
}

/// Pide un reloj de al menos `khz`. Devuelve el que quedó, en kHz, o el pedido
/// si el aparato no lo dice.
pub fn pedir(regs: &dyn Registros, reloj: Reloj, khz: u32) -> R<u32> {
    let g = regs.generacion();
    let mhz = khz.div_ceil(1000);
    let quedo = match g.relojes {
        FuenteRelojes::Smu10 => match reloj {
            Reloj::Composicion | Reloj::Tuberias => {
                if mhz > DPPCLK_MAXIMO_MHZ {
                    return Err(Falla::nueva(format!(
                        "no soportado: {mhz} MHz de reloj de tuberías; esta generación llega a {DPPCLK_MAXIMO_MHZ} con una por pantalla"
                    )));
                }
                // Son uno solo: nunca por debajo del mayor de los dos, ni de
                // los 100 MHz con que la SMU se cuelga.
                let (disp, dpp) = g.concedidos();
                let mhz = mhz.max(disp.max(dpp).div_ceil(1000)).max(100);
                let quedo = match BUZON_BIOS.mandar(regs, "reloj de pantalla", 4, mhz)? {
                    0 => mhz,
                    v => v,
                }
                .saturating_mul(1000);
                g.anotar_concedido(0, quedo);
                g.anotar_concedido(1, quedo);
                return Ok(quedo);
            }
            Reloj::Lectura => {
                // La memoria y la lectura, a la par.
                BUZON_GENERAL.mandar(regs, "reloj mínimo de la memoria", 0x12, mhz)?;
                BUZON_GENERAL.mandar(regs, "reloj mínimo de lectura", 0x20, mhz)?;
                khz
            }
            Reloj::Reposo => {
                BUZON_GENERAL.mandar(regs, "reloj de reposo", 0x24, mhz)?;
                khz
            }
            // La tensión la sube con los demás.
            Reloj::Enlace => return Ok(khz),
        },
        // Los pone `v2_1::doce` al encender, con las órdenes del BIOS de video.
        FuenteRelojes::Atom => return Ok(khz),
        // La 2.1 tiene su propio camino (`smu::v12`).
        FuenteRelojes::Smu12 => return Err(Falla::nueva("los relojes de esta gráfica los pone la SMU 12")),
        FuenteRelojes::Buzon | FuenteRelojes::BuzonIndirecto => {
            let mensaje = match reloj {
                Reloj::Composicion => 4,
                Reloj::Tuberias => 6,
                Reloj::Lectura => 7,
                Reloj::Reposo => 8,
                // Van Gogh y la 3.1.5 no lo tienen: la tensión sube sola.
                Reloj::Enlace if matches!(g.version, (3, 0, 1) | (3, 1, 5)) => return Ok(khz),
                Reloj::Enlace => 9,
            };
            let buzon = if g.relojes == FuenteRelojes::Buzon { BUZON_BIOS } else { BUZON_315 };
            match buzon.mandar(regs, &format!("reloj {reloj:?}"), mensaje, mhz)? {
                0 => khz,
                v => v.saturating_mul(1000),
            }
        }
        FuenteRelojes::Divisor => {
            // Números de reloj de la SMU 11 en Navi 1x.
            let cual = match reloj {
                Reloj::Composicion => 6,
                Reloj::Tuberias => 7,
                Reloj::Lectura => 5,
                Reloj::Enlace => 8,
                Reloj::Reposo => return Ok(khz),
            };
            BUZON_GENERAL.mandar(regs, &format!("reloj {reloj:?}"), 0x1c, cual << 16 | mhz)?;
            dividir(regs, g, reloj, khz)?
        }
        FuenteRelojes::Tarjeta(composicion, tuberias, lectura) => {
            let fijar = |cual: u32, mhz: u32| Buzon::Absoluto.mandar(regs, &format!("reloj {reloj:?}"), 9, cual << 16 | mhz);
            match reloj {
                Reloj::Reposo => {
                    Buzon::Absoluto.mandar(regs, "reloj de reposo", 0xd, mhz)?;
                    khz
                }
                Reloj::Lectura => {
                    fijar(lectura, mhz)?;
                    khz
                }
                // Solo la 3.0 tiene un reloj de enlace que pedir.
                Reloj::Enlace => {
                    if g.version.1 == 0 && g.version.0 == 3 {
                        fijar(11, mhz)?;
                    }
                    khz
                }
                _ => {
                    fijar(if reloj == Reloj::Composicion { composicion } else { tuberias }, mhz)?;
                    // En la 4.1 el divisor lo pone el procesador de energía.
                    if g.version.0 == 3 { dividir(regs, g, reloj, khz)? } else { khz }
                }
            }
        }
    };
    match reloj {
        Reloj::Composicion => g.anotar_concedido(0, quedo),
        Reloj::Tuberias => g.anotar_concedido(1, quedo),
        _ => {}
    }
    Ok(quedo)
}

/// Lo que se pide del reloj de alta velocidad: alcanza para cuatro puntos por
/// ciclo de cualquier modo que quepa en una tubería.
const RAPIDO_MHZ: u32 = 600;

/// Enciende el reloj de alta velocidad (DTBCLK) y dice a cuánto quedó, en kHz,
/// o lo suelta. En las tarjetas se queda: su buzón no tiene cómo pararlo.
pub fn rapido(regs: &dyn Registros, si: bool) -> R<u32> {
    let g = regs.generacion();
    let que = "reloj de alta velocidad";
    let (buzon, mensaje) = match (g.version, g.relojes) {
        ((3, 1, 5), _) => (BUZON_315, 0x0a),
        ((3, 1, 6), _) => (BUZON_BIOS, 0x15),
        (_, FuenteRelojes::Buzon) if g.desde((3, 1, 2)) => (BUZON_BIOS, 0x17),
        (_, FuenteRelojes::Tarjeta(..)) if g.desde((3, 2, 0)) => {
            if !si {
                return Ok(0);
            }
            let cual = if g.version.0 == 4 { 10 } else { 12 };
            // Contesta lo que puso, en MHz.
            return match Buzon::Absoluto.mandar(regs, que, 9, cual << 16 | RAPIDO_MHZ)? {
                0 => Err(Falla::nueva("el procesador de energía no dio el reloj de alta velocidad")),
                mhz @ 1..100_000 => Ok(mhz * 1000),
                khz => Ok(khz),
            };
        }
        _ => return Err(Falla::nueva("no soportado: esta gráfica no tiene reloj de alta velocidad")),
    };
    buzon.mandar(regs, que, mensaje, u32::from(si))?;
    Ok(if si { RAPIDO_MHZ * 1000 } else { 0 })
}

/// Antes de encender: que el procesador de energía no trate la pantalla como
/// apagada.
pub fn pantallas(regs: &dyn Registros, cuantas: u32) -> R<()> {
    match regs.generacion().relojes {
        FuenteRelojes::Smu12 => crate::smu::v12::pantallas_encendidas(regs, cuantas),
        FuenteRelojes::Smu10 => BUZON_GENERAL.mandar(regs, "cantidad de pantallas", 0x18, cuantas).map(drop),
        FuenteRelojes::Buzon => BUZON_BIOS.mandar(regs, "salir del reposo de pantalla", 0x12, 0).map(drop),
        FuenteRelojes::BuzonIndirecto => BUZON_315.mandar(regs, "salir del reposo de pantalla", 0x12, 0).map(drop),
        FuenteRelojes::Atom => Ok(()),
        // Navi 1x cuenta las pantallas con otro mensaje de su SMU, que solo
        // sirve para ahorrar.
        FuenteRelojes::Divisor => Ok(()),
        FuenteRelojes::Tarjeta(..) => Buzon::Absoluto.mandar(regs, "cantidad de pantallas", 0xe, cuantas).map(drop),
    }
}

/// `DENTIST_DISPCLK_CNTL`: divisor de DISPCLK (6:0), de DPPCLK (30:24) y sus
/// avisos de terminado (19 y 20). Está en el mismo lugar en todas.
const DIVISORES: u32 = 0x64;
const SEGMENTO: usize = 1 | TAL_CUAL;

/// El divisor que codifica un identificador de 7 bits, en cuartos.
pub fn divisor(id: u32) -> u32 {
    match id {
        0x08..=0x3f => id,
        0x40..=0x5f => 64 + 2 * (id - 0x40),
        0x60..=0x7d => 128 + 4 * (id - 0x60),
        0x7e | 0x7f => 248 + 264 * (id - 0x7e),
        _ => 0,
    }
}

/// El identificador del mayor divisor que no pasa de `cuartos`: el reloj queda
/// igual o por encima de lo pedido.
fn identificador(cuartos: u32) -> u32 {
    (0x08..=0x7f).rev().find(|&id| divisor(id) <= cuartos).unwrap_or(0x08)
}

fn dividir(regs: &dyn Registros, g: &Generacion, reloj: Reloj, khz: u32) -> R<u32> {
    let (lado, aviso) = match reloj {
        Reloj::Composicion => (0, 1 << 19),
        Reloj::Tuberias => (24, 1 << 20),
        _ => return Ok(khz),
    };
    let oscilador = 4 * u64::from(g.oscilador_khz);
    let nuevo = identificador((oscilador / u64::from(khz.max(1))) as u32);
    let actual = regs.leer(Bloque::Dmu, SEGMENTO, DIVISORES) >> lado & 0x7f;
    // Solo se sube: si el que hay ya da más, se queda.
    let queda = if divisor(actual) != 0 && divisor(actual) <= divisor(nuevo) { actual } else { nuevo };
    if queda != actual {
        // Pasar del divisor más lento a otro desordena los píxeles de lo que
        // esté encendido, y nadie deja algo encendido tan lento.
        if actual == 0x7f && lado == 0 && encendidas(regs, g) {
            return Err(Falla::nueva("el reloj de pantalla está al mínimo con una salida encendida: no se puede subir sin romperla"));
        }
        regs.cambiar(Bloque::Dmu, SEGMENTO, DIVISORES, 0x7f << lado, queda << lado);
        regs.esperar("cambiar el divisor de la pantalla", Bloque::Dmu, SEGMENTO, DIVISORES, aviso, aviso, 100_000)?;
    }
    Ok((oscilador / u64::from(divisor(queda).max(1))) as u32)
}

/// Alguna salida corre (`OTG_CONTROL` bit 16).
fn encendidas(regs: &dyn Registros, g: &Generacion) -> bool {
    use super::v2_1::vista::tiempos_en_marcha;
    (0..g.tuberias).filter(|&i| g.sirve(i)).any(|i| tiempos_en_marcha(regs, i))
}

/// DISPCLK y DPPCLK medidos o, donde no hay contador, los últimos concedidos;
/// 0 el que no se sabe.
pub fn actuales(regs: &dyn Registros) -> (u32, u32) {
    let g = regs.generacion();
    let cuenta = |v: u32| if (1..=0xffff).contains(&v) { v * 100 } else { 0 };
    match g.version {
        (2, 0, _) | (3, 0, 0 | 2 | 3) => {
            let v = regs.leer(Bloque::Dmu, SEGMENTO, DIVISORES);
            let khz = |id: u32| (4 * u64::from(g.oscilador_khz)).checked_div(u64::from(divisor(id & 0x7f))).unwrap_or(0) as u32;
            (khz(v), khz(v >> 24))
        }
        (3, 0, 1) => {
            let l = |r| cuenta(regs.leer(Bloque::Clka, TAL_CUAL, r));
            (l(0x4a7), l(0x4a8))
        }
        (3, 2, _) => (cuenta(regs.leer_absoluto(0x16ee7)), cuenta(regs.leer_absoluto(0x16ee8))),
        (3, 5, _) | (3, 6, _) => (cuenta(regs.leer_absoluto(0x16efb)), cuenta(regs.leer_absoluto(0x16efc))),
        _ => g.concedidos(),
    }
}

/// El oscilador del que salen los relojes de pantalla, en kHz: el que se lee,
/// o el de siempre en esa versión si lo leído no tiene sentido.
pub fn oscilador(regs: &Mmio, g: &Generacion) -> u32 {
    let v = match g.version {
        (2, 0, _) => regs.leer_directo(Bloque::Clka, 3, 0x0e),
        (3, 2, _) => regs.leer_absoluto(0x16e37),
        _ => 0,
    };
    // Nueve bits enteros y dieciséis de fracción, por 100 MHz.
    let khz = (u64::from(v & 0x1ff) << 16 | u64::from(v >> 16)) * 100_000 >> 16;
    if (2_000_000..=6_000_000).contains(&khz) { khz as u32 } else { g.oscilador_khz }
}

/// La referencia de DisplayPort: en Navi 1x sale del mismo oscilador por su
/// propio divisor.
pub fn referencia_dp(regs: &Mmio, g: &Generacion) -> u32 {
    if !matches!(g.version, (2, 0, _)) {
        return g.ref_dp_khz;
    }
    let cuartos = divisor(regs.leer_directo(Bloque::Clka, 3, 0x54) & 0x7f);
    let khz = (4 * u64::from(g.oscilador_khz)).checked_div(u64::from(cuartos)).unwrap_or(0);
    if (400_000..=1_000_000).contains(&khz) { khz as u32 } else { g.ref_dp_khz }
}
