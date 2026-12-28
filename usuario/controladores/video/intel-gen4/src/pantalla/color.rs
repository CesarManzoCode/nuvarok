//! La matriz de color de la tubería: en Ironlake a Broadwell, la CSC de la
//! tubería (coeficientes en signo, exponente y mantisa) que además cada plano
//! tiene que pedir; en Valleyview, la corrección de gama amplia; en Cherryview,
//! la de la unidad CGM. i965 y G4x no tienen. Registros y formatos, de i915
//! (I-089).

use crate::chip::{Arquitectura, Chip, Plataforma};
use crate::mmio::Mmio;

/// Desde Ironlake: cada plano pide la matriz con este bit de su control.
pub const PLANO_CON_MATRIZ: u32 = 1 << 24;

const CSC: usize = 0x4_9010;
const CSC_MODO: usize = 0x18;
const CSC_ANTES: usize = 0x20;
const CSC_DESPUES: usize = 0x30;
/// TRANSCONF: la corrección de Valleyview.
const WGC_ENCENDIDA: u32 = 1 << 15;
const CGM: usize = 0x6_7900;
const CGM_MODO: usize = 0x6_7a00;

const UNO: u64 = 1 << 32;

pub fn sirve(chip: &Chip) -> bool {
    !matches!(chip.plataforma, Plataforma::I965 | Plataforma::G4x)
}

/// Desde Ironlake hasta Broadwell, sin contar los Atom: hay que marcar los planos.
pub fn por_plano(chip: &Chip) -> bool {
    chip.arquitectura() != Arquitectura::Gmch
}

/// Un coeficiente en coma fija de 32 bits de fracción, en el formato de la CSC:
/// signo, exponente y 9 bits de mantisa.
fn flotante(v: i64) -> u32 {
    let signo = u32::from(v < 0) << 15;
    let a = v.unsigned_abs().min(4 * UNO - 1);
    let (exponente, fraccion) = if a < UNO / 8 {
        (3, 12)
    } else if a < UNO / 4 {
        (2, 11)
    } else if a < UNO / 2 {
        (1, 10)
    } else if a < UNO {
        (0, 9)
    } else if a < 2 * UNO {
        (7, 8)
    } else {
        (6, 7)
    };
    let mantisa = ((a >> (32 - fraccion - 3)).saturating_add(4).min(0xfff) as u32) & 0xff8;
    signo | exponente << 12 | mantisa
}

/// En complemento a dos con `enteros` bits (con el signo) y `fraccion`.
fn complemento(v: i64, enteros: u32, fraccion: u32) -> u32 {
    let a = ((v.unsigned_abs() >> (32 - fraccion - 1)).saturating_add(1) >> 1) as i64;
    let c = if v < 0 { -a } else { a };
    let tope = 1i64 << (enteros + fraccion - 1);
    (c.clamp(-tope, tope - 1) as u32) & ((1u32 << (enteros + fraccion)) - 1)
}

/// Carga (o quita, con `None`) la matriz de la tubería `t`. En las que la piden
/// por plano hay que marcar además los planos (`por_plano`).
pub fn cargar(chip: &Chip, regs: &Mmio, t: usize, m: Option<&[i64; 9]>) {
    match chip.plataforma {
        Plataforma::I965 | Plataforma::G4x => {}
        Plataforma::Valleyview => {
            let trans = chip.transcodificador(t);
            let conf = chip.tuberia(t) + 8;
            let Some(m) = m else {
                regs.cambiar(conf, WGC_ENCENDIDA, 0);
                return;
            };
            let c = m.map(|v| complemento(v, 2, 10));
            let base = trans + 0xb0;
            regs.escribir(base, c[1] << 16 | c[0]);
            regs.escribir(base + 0x4, c[2]);
            regs.escribir(base + 0x8, c[4] << 16 | c[3]);
            regs.escribir(base + 0xc, c[5]);
            regs.escribir(base + 0x10, c[7] << 16 | c[6]);
            regs.escribir(base + 0x14, c[8]);
            regs.cambiar(conf, 0, WGC_ENCENDIDA);
        }
        Plataforma::Cherryview => {
            let salto = 0x2000 * t;
            let Some(m) = m else {
                regs.cambiar(CGM_MODO + salto, 1 << 1, 0);
                return;
            };
            let c = m.map(|v| complemento(v, 4, 12));
            for k in 0..4 {
                regs.escribir(CGM + salto + 4 * k, c[2 * k + 1] << 16 | c[2 * k]);
            }
            regs.escribir(CGM + salto + 16, c[8]);
            regs.cambiar(CGM_MODO + salto, 0, 1 << 1);
        }
        _ => {
            let base = CSC + 0x100 * t;
            let Some(m) = m else {
                // Sin planos que la pidan no hace nada.
                regs.escribir(base + CSC_MODO, 0);
                return;
            };
            let c = m.map(flotante);
            for k in 0..3 {
                regs.escribir(base + CSC_ANTES + 4 * k, 0);
                if chip.plataforma >= Plataforma::IvyBridge {
                    regs.escribir(base + CSC_DESPUES + 4 * k, 0);
                }
                regs.escribir(base + 8 * k, c[3 * k] << 16 | c[3 * k + 1]);
                regs.escribir(base + 8 * k + 4, c[3 * k + 2] << 16);
            }
            // Antes de la gama; Ironlake y Sandy Bridge dicen además que la
            // entrada no es YUV.
            let modo = if chip.plataforma < Plataforma::IvyBridge { 1 << 1 | 1 } else { 1 << 1 };
            regs.escribir(base + CSC_MODO, modo);
        }
    }
}
