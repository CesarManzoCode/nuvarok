//! Las secuencias de encendido y apagado que publica Realtek: una lista de
//! escrituras, esperas y pausas, cada una para ciertas vías y ciertos cortes del
//! chip. Cada paso ocupa 8 bytes: desplazamiento (u16), cortes, vías, base,
//! orden, máscara y valor.

use controlador::espera;
use controlador::fallo::{Causa, Fallo};

use crate::regs::{Camino, Regs, Via};

/// Las órdenes de un paso.
const ESCRIBIR: u8 = 1;
const SONDEAR: u8 = 2;
const PAUSAR: u8 = 3;
/// La base de SDIO se suma a las direcciones de sus registros locales.
const BASE_SDIO: u8 = 3;
const DESPLAZAMIENTO_SDIO: u32 = 0x1025_0000;
/// `REG_SYS_PW_CTRL` y su bit `PFM_WOWL`, que en PCIe se alterna si un sondeo falla.
const CONTROL_ENERGIA: u32 = 0x0004;
const PFM_WOWL: u8 = 1 << 3;
/// Cada sondeo espera como mucho un segundo (20000 lecturas cada 50 µs).
const PLAZO_SONDEO_US: u64 = 1_000_000;

/// Ejecuta `pasos`. `corte` es el número de versión del chip (0 es A);
/// `es_8723d` cambia cómo se alterna `PFM_WOWL` en PCIe.
pub fn ejecutar<T: Camino + ?Sized>(regs: &mut Regs<T>, pasos: &[u8], corte: u8, es_8723d: bool) -> Result<(), Fallo> {
    let mascara_via: u8 = match regs.via() {
        Via::Sdio => 1 << 0,
        Via::Usb => 1 << 1,
        Via::Pcie => 1 << 2,
    };
    let mascara_corte = 1u8.checked_shl(u32::from(corte) + 1).unwrap_or(0x80);
    for (i, p) in pasos.chunks_exact(8).enumerate() {
        let &[d0, d1, cortes, vias, base, orden, mascara, valor] = p else { continue };
        if vias & mascara_via == 0 || cortes & mascara_corte == 0 {
            continue;
        }
        let mut dir = u32::from(u16::from_le_bytes([d0, d1]));
        if base == BASE_SDIO {
            dir |= DESPLAZAMIENTO_SDIO;
        }
        match orden {
            ESCRIBIR => {
                let v = regs.l8(dir);
                regs.e8(dir, (v & !mascara) | (valor & mascara));
            }
            SONDEAR => sondear(regs, dir, mascara, valor & mascara, es_8723d).map_err(|f| f.en(&alloc::format!("paso {}", i)))?,
            // El valor dice la unidad (0 µs, 1 ms) y la dirección, cuánto.
            PAUSAR if valor == 0 => espera::pausa_us(u64::from(u16::from_le_bytes([d0, d1]))),
            PAUSAR => espera::pausa_ms(u64::from(u16::from_le_bytes([d0, d1]))),
            _ => {}
        }
        regs.comprobar("secuencia de encendido")?;
    }
    Ok(())
}

fn sondear<T: Camino + ?Sized>(
    regs: &mut Regs<T>,
    dir: u32,
    mascara: u8,
    esperado: u8,
    es_8723d: bool,
) -> Result<(), Fallo> {
    if regs.esperar8("sondeo de encendido", PLAZO_SONDEO_US, dir, mascara, esperado).is_ok() {
        return Ok(());
    }
    if regs.via() == Via::Pcie {
        let v = regs.l8(CONTROL_ENERGIA);
        if es_8723d {
            regs.e8(CONTROL_ENERGIA, v & !PFM_WOWL);
        }
        regs.e8(CONTROL_ENERGIA, v | PFM_WOWL);
        regs.e8(CONTROL_ENERGIA, v & !PFM_WOWL);
        if es_8723d {
            regs.e8(CONTROL_ENERGIA, v | PFM_WOWL);
        }
    }
    regs.esperar8("sondeo de encendido", PLAZO_SONDEO_US, dir, mascara, esperado)
        .map_err(|f| Fallo::nuevo(Causa::PlazoVencido, f.texto))
}
