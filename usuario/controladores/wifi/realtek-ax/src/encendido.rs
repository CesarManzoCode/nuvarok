//! Encender y apagar el MAC de cada chip 802.11ax: listas de pasos sobre los
//! registros de encendido y el oscilador (registro `0x270`).

use alloc::format;

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::{Camino, Regs, Via};

use crate::chip::Chip;

#[derive(Clone, Copy)]
pub enum Paso {
    /// Encender bits de un registro de 32.
    Poner(u32, u32),
    Quitar(u32, u32),
    Escribir(u32, u32),
    /// (registro, máscara, valor sin desplazar).
    Campo(u32, u32, u32),
    Poner8(u32, u8),
    Quitar8(u32, u8),
    /// Un byte con máscara: (registro, máscara, valor ya en su sitio).
    Mascara8(u32, u8, u8),
    /// Esperar (registro, máscara, valor).
    Esperar(u32, u32, u32),
    Esperar8(u32, u8, u8),
    /// Registro del oscilador: (número, valor, máscara).
    Xtal(u8, u8, u8),
    Pausa(u64),
}

use Paso::*;

/// Escribe un registro del oscilador de cuarzo.
pub fn xtal<T: Camino + ?Sized>(r: &mut Regs<T>, numero: u8, valor: u8, mascara: u8) -> Result<(), Fallo> {
    let orden = u32::from(numero) | u32::from(valor) << 8 | u32::from(mascara) << 16 | 1 << 31;
    r.e32(0x0270, orden);
    let libre = espera::hasta(50_000, || r.l32(0x0270) & (1 << 31) == 0);
    r.comprobar("escribir en el oscilador")?;
    if libre {
        Ok(())
    } else {
        Err(Fallo::nuevo(Causa::PlazoVencido, format!("el oscilador no aceptó el registro {:#04x}", numero)))
    }
}

/// Lee un registro del oscilador.
pub fn xtal_leer<T: Camino + ?Sized>(r: &mut Regs<T>, numero: u8) -> Result<u8, Fallo> {
    r.e32(0x0270, u32::from(numero) | 1 << 24 | 1 << 31);
    let libre = espera::hasta(50_000, || r.l32(0x0270) & (1 << 31) == 0);
    let v = r.l32(0x0270);
    r.comprobar("leer del oscilador")?;
    if libre {
        Ok((v >> 8) as u8)
    } else {
        Err(Fallo::nuevo(Causa::PlazoVencido, format!("el oscilador no respondió el registro {:#04x}", numero)))
    }
}

pub fn ejecutar<T: Camino + ?Sized>(r: &mut Regs<T>, pasos: &[Paso], fase: &str) -> Result<(), Fallo> {
    for paso in pasos {
        match *paso {
            Poner(d, b) => r.poner32(d, b),
            Quitar(d, b) => r.quitar32(d, b),
            Escribir(d, v) => r.e32(d, v),
            Campo(d, m, v) => r.poner_campo32(d, m, v),
            Poner8(d, b) => r.poner8(d, b),
            Quitar8(d, b) => r.quitar8(d, b),
            Mascara8(d, m, v) => {
                let x = r.l8(d);
                r.e8(d, (x & !m) | (v & m));
            }
            Esperar(d, m, v) => r.esperar32(fase, 20_000, d, m, v)?,
            Esperar8(d, m, v) => r.esperar8(fase, 2_000_000, d, m, v)?,
            Xtal(n, v, m) => xtal(r, n, v, m)?,
            Pausa(us) => espera::pausa_us(us),
        }
    }
    r.comprobar(fase)
}

/// Bits de reparto de reloj y funciones que se encienden al final.
const FUNCIONES_DMAC: u32 = 0x7fff_8000;
const FUNCIONES_CMAC: u32 = 0x7000_803f;
/// Arranque del MAC, común a todos.
const PREPARAR: [Paso; 5] =
    [Quitar(0x0004, 0x1800), Poner(0x0004, 0x4_0000), Poner(0x0090, 0x2), Quitar(0x0004, 0x8000), Quitar(0x0004, 0x400)];
const PEDIR_MAC: [Paso; 8] = [
    Poner(0x0004, 0x1_0000),
    Poner(0x0004, 0x100),
    Esperar(0x0004, 0x100, 0),
    Poner8(0x0088, 1),
    Quitar8(0x0088, 1),
    Poner8(0x0088, 1),
    Quitar8(0x0088, 1),
    Poner8(0x0088, 1),
];
const ESPERAR_RELOJ: [Paso; 1] = [Esperar(0x0004, 0x2_0000, 0x2_0000)];
const AISLAR: [Paso; 7] = [
    Poner(0x00cc, 0x4),
    Poner(0x0000, 0x100),
    Quitar(0x0000, 0x8000),
    Pausa(1000),
    Quitar(0x0000, 0x4000),
    Quitar(0x00cc, 0x4),
    Pausa(1),
];
/// Lo analógico del oscilador para la radio.
const ANALOGICO: [Paso; 5] =
    [Xtal(0x90, 0x04, 0x04), Xtal(0x90, 0x08, 0x08), Xtal(0x90, 0x00, 0x10), Xtal(0x90, 0x01, 0x01), Xtal(0x90, 0x02, 0x02)];
const RADIO_EXTERNA: [Paso; 4] = [Poner(0x0018, 0x40), Xtal(0x90, 0x40, 0x40), Poner(0x0018, 0x20), Xtal(0x90, 0x20, 0x20)];
const FUNCIONES: [Paso; 2] = [Poner(0x8400, FUNCIONES_DMAC), Poner(0xc000, FUNCIONES_CMAC)];

/// Secuencia del 8852A, que no tiene función de encendido propia.
const A_ENCENDER: [Paso; 9] = [
    Mascara8(0x0005, 0x18, 0),
    Mascara8(0x0005, 0x80, 0),
    Mascara8(0x0005, 0x04, 0),
    Esperar8(0x0006, 0x02, 0x02),
    Mascara8(0x0006, 0x01, 0x01),
    Mascara8(0x0005, 0x01, 0x01),
    Esperar8(0x0005, 0x01, 0),
    Mascara8(0x0088, 0x01, 0x01),
    Mascara8(0x0088, 0x01, 0),
];
const A_ENCENDER_2: [Paso; 10] = [
    Mascara8(0x0088, 0x01, 0x01),
    Mascara8(0x0088, 0x01, 0),
    Mascara8(0x0088, 0x01, 0x01),
    Mascara8(0x0083, 0x40, 0),
    Mascara8(0x0080, 0x20, 0x20),
    Mascara8(0x0024, 0x1f, 0),
    Mascara8(0x02a0, 0x02, 0x02),
    Mascara8(0x02a2, 0xe0, 0),
    Pausa(1),
    Pausa(1),
];
const A_APAGAR: [Paso; 7] = [
    Mascara8(0x02f0, 0xff, 0),
    Mascara8(0x02f1, 0xff, 0),
    Mascara8(0x0006, 0x01, 0x01),
    Mascara8(0x0002, 0x03, 0),
    Mascara8(0x0082, 0x03, 0),
    Mascara8(0x0005, 0x02, 0x02),
    Esperar8(0x0005, 0x02, 0),
];

/// Antes de encender: el MAC no debe estar ya encendido, y por USB se sale del
/// modo de arranque.
fn preparar<T: Camino + ?Sized>(r: &mut Regs<T>, chip: Chip, corte: u8) -> Result<(), Fallo> {
    if r.via() == Via::Usb && r.l32(0x0040) & (1 << 19) != 0 {
        r.quitar32(0x0004, 1 << 8);
        r.quitar32(0x00f4, 1 << 10);
        r.quitar32(0x0040, 1 << 19);
        r.quitar32(0x001c, 1 << 6);
    }
    if chip.es_be() {
        return crate::be::encendido::reponer(r);
    }
    let estado = (r.l32(0x03f0) >> 8) & 0x3;
    r.comprobar("preparar el encendido")?;
    if estado == 1 {
        // Quedó encendido (por el arranque o por otro sistema).
        apagar(r, chip, corte)?;
    }
    Ok(())
}

/// Enciende el MAC. `calibrado` dice si la memoria de fábrica ya trae la
/// calibración de potencia; `None` si aún no se ha leído.
pub fn encender<T: Camino + ?Sized>(r: &mut Regs<T>, chip: Chip, corte: u8, calibrado: Option<bool>) -> Result<(), Fallo> {
    if r.via() == Via::Sdio {
        // El apagado dejó el bus suspendido.
        ejecutar(r, &[Mascara8(0x1086, 0x01, 0), Esperar8(0x1086, 0x02, 0x02)], "sacar al chip de la suspensión del bus")?;
    }
    preparar(r, chip, corte)?;
    let pcie = r.via() == Via::Pcie;
    let fase = "encender el MAC";
    match chip {
        Chip::R8852a => {
            if pcie && corte == 1 {
                ejecutar(r, &[Mascara8(0x00c6, 0x40, 0x40)], fase)?;
            }
            ejecutar(r, &A_ENCENDER, fase)?;
            if r.via() == Via::Usb && (corte == 1 || corte == 2) {
                ejecutar(r, &[Mascara8(0x106d, 0x40, 0)], fase)?;
            }
            ejecutar(r, &A_ENCENDER_2, fase)?;
            if pcie {
                ejecutar(r, &[Mascara8(0x0071, 0x10, 0)], fase)?;
                if corte == 0 {
                    ejecutar(r, &[Mascara8(0x0010, 0x04, 0x04)], fase)?;
                }
            }
            if corte == 0 {
                ejecutar(r, &[Mascara8(0x02a0, 0xc0, 0)], fase)?;
            }
        }
        Chip::R8852b => {
            r.e16(0x0228, 0x4f42);
            ejecutar(r, &PREPARAR, fase)?;
            ejecutar(r, &ESPERAR_RELOJ, fase)?;
            ejecutar(r, &[Poner(0x0020, 0x80_0000), Esperar(0x0020, 0x80_0000, 0x80_0000)], fase)?;
            // La regulación digital; la placa de tipo 5 usa otra.
            ejecutar(r, &[Campo(0x0400, 0x3, 0x1), Campo(0x0400, 0x30, 0x3)], fase)?;
            ejecutar(r, &PEDIR_MAC, fase)?;
            if pcie {
                ejecutar(r, &[Quitar(0x0070, 0x1000)], fase)?;
            }
            ejecutar(r, &RADIO_EXTERNA, fase)?;
            ejecutar(r, &ANALOGICO, fase)?;
            ejecutar(r, &[Xtal(0x90, 0, 0x80), Xtal(0xa1, 0, 0x02), Xtal(0x24, 0, 0x70), Xtal(0x26, 0, 0x0f)], fase)?;
            ejecutar(r, &AISLAR, fase)?;
            if calibrado == Some(false) {
                ejecutar(r, &[Campo(0x0200, 0xf, 0x9), Campo(0x0200, 0x3c0_0000, 0xa)], fase)?;
                if corte == 1 && pcie {
                    ejecutar(r, &[Poner(0x00cc, 0x4)], fase)?;
                    let v = r.l16(0x007a);
                    r.e16(0x007a, (v & !0xf) | 0xa);
                    ejecutar(r, &[Quitar(0x00cc, 0x4)], fase)?;
                }
            }
            ejecutar(r, &FUNCIONES, fase)?;
            ejecutar(r, &[Campo(0x02d8, 0xf0, 0x1)], fase)?;
        }
        Chip::R8852bt => {
            ejecutar(r, &[Poner(0x0218, 0x1_0000)], fase)?;
            ejecutar(r, &PREPARAR, fase)?;
            ejecutar(r, &[Campo(0x0200, 0xe000, 0x7)], fase)?;
            ejecutar(r, &ESPERAR_RELOJ, fase)?;
            ejecutar(r, &PEDIR_MAC, fase)?;
            ejecutar(r, &[Quitar(0x0070, 0x1000)], fase)?;
            ejecutar(r, &RADIO_EXTERNA, fase)?;
            ejecutar(r, &ANALOGICO, fase)?;
            ejecutar(r, &[Xtal(0x90, 0, 0x80), Xtal(0xa1, 0, 0x02), Xtal(0x24, 0, 0x70), Xtal(0x26, 0, 0x0f)], fase)?;
            ejecutar(r, &AISLAR, fase)?;
            if calibrado == Some(false) {
                ejecutar(r, &[Campo(0x0200, 0xf, 0x9), Campo(0x0200, 0x3c0_0000, 0xa)], fase)?;
            }
            ejecutar(r, &FUNCIONES, fase)?;
            ejecutar(r, &[Campo(0x02d8, 0xf0, 0x1)], fase)?;
        }
        Chip::R8851b => {
            ejecutar(r, &PREPARAR, fase)?;
            ejecutar(r, &ESPERAR_RELOJ, fase)?;
            ejecutar(r, &PEDIR_MAC, fase)?;
            if pcie {
                ejecutar(r, &[Quitar(0x0070, 0x1000)], fase)?;
            }
            ejecutar(r, &ANALOGICO, fase)?;
            ejecutar(
                r,
                &[Xtal(0x90, 0, 0x80), Xtal(0xa1, 0, 0x02), Xtal(0x24, 0, 0x70), Xtal(0x26, 0, 0x0f), Xtal(0x15, 0, 0x10)],
                fase,
            )?;
            ejecutar(r, &AISLAR, fase)?;
            if pcie {
                ejecutar(r, &[Poner(0x02e4, 0x8_0400)], fase)?;
            }
            ejecutar(r, &[Quitar(0x0274, 0x1)], fase)?;
            if corte != 0 {
                ejecutar(r, &[Poner(0x0204, 0x8), Poner(0x0224, 0x8)], fase)?;
            }
            ejecutar(r, &FUNCIONES, fase)?;
            ejecutar(r, &[Campo(0x02d8, 0xf0, 0x1)], fase)?;
        }
        Chip::R8852c => {
            if (r.l32(0x00f4) >> 3) & 0x7 == 0x3 || !pcie {
                ejecutar(r, &[Poner(0x0218, 0x1_0000)], fase)?;
            }
            ejecutar(r, &PREPARAR, fase)?;
            ejecutar(r, &[Campo(0x0200, 0xe000, 0x7)], fase)?;
            ejecutar(r, &ESPERAR_RELOJ, fase)?;
            ejecutar(r, &PEDIR_MAC, fase)?;
            if pcie {
                ejecutar(r, &[Quitar(0x0070, 0x1000)], fase)?;
            }
            ejecutar(r, &[Quitar(0x0080, 0x4000_0000), Poner(0x0080, 0x20), Quitar(0x0024, 0x1f)], fase)?;
            ejecutar(r, &RADIO_EXTERNA, fase)?;
            ejecutar(r, &ANALOGICO, fase)?;
            ejecutar(r, &[Xtal(0x90, 0, 0x80), Xtal(0x24, 0x10, 0x70), Xtal(0x26, 0, 0x0f)], fase)?;
            ejecutar(r, &AISLAR, fase)?;
            if pcie {
                ejecutar(r, &[Poner(0x02e4, 0x7_0000)], fase)?;
            }
            ejecutar(r, &[Poner(0x8400, FUNCIONES_DMAC | 0x4000), Poner(0xc000, FUNCIONES_CMAC)], fase)?;
            ejecutar(r, &[Campo(0x02dc, 0x0f00_0000, 0x1)], fase)?;
        }
        Chip::R8922a => return crate::be::encendido::encender(r, corte),
        Chip::R8922d => return crate::be::d::encendido::encender(r, corte),
    }
    Ok(())
}

/// Los pasos con que termina el apagado de los chips AX.
fn dormir<T: Camino + ?Sized>(r: &mut Regs<T>) -> Result<(), Fallo> {
    if r.via() == Via::Pcie {
        r.poner32(0x0004, 0x400);
    } else {
        let v = r.l32(0x0004);
        r.e32(0x0004, (v & !0x1000) | 0x800);
    }
    if r.via() == Via::Sdio {
        ejecutar(r, &SUSPENDER_SDIO, "suspender el bus SDIO")?;
    }
    r.comprobar("dejar el MAC dormido")
}

/// Pide la suspensión del bus SDIO, lo último del apagado.
const SUSPENDER_SDIO: [Paso; 2] = [Mascara8(0x1086, 0x01, 0x01), Esperar8(0x1086, 0x02, 0)];
const APAGAR_ANALOGICO: [Paso; 3] = [Xtal(0x90, 0x10, 0x10), Xtal(0x90, 0, 0x08), Xtal(0x90, 0, 0x04)];
const APAGAR_RADIO: [Paso; 3] = [Xtal(0x90, 0x80, 0x80), Xtal(0x90, 0, 0x02), Xtal(0x90, 0, 0x01)];
const APAGAR_DOMINIOS: [Paso; 3] = [Poner(0x0004, 0x1_0000), Quitar(0x02f0, 0x2_0000), Quitar8(0x0002, 0x03)];
const APAGAR_EXTERNA: [Paso; 4] = [Quitar(0x0018, 0x20), Xtal(0x90, 0, 0x20), Quitar(0x0018, 0x40), Xtal(0x90, 0, 0x40)];
const SOLTAR_MAC: [Paso; 2] = [Poner(0x0004, 0x200), Esperar(0x0004, 0x200, 0)];

/// El final del apagado, según el bus.
fn cerrar<T: Camino + ?Sized>(r: &mut Regs<T>, fase: &str) -> Result<(), Fallo> {
    match r.via() {
        Via::Pcie => r.e32(0x0090, 0x1_a0b2),
        Via::Usb => r.quitar32(0x0004, 0x1000_0000),
        Via::Sdio => r.quitar32(0x0004, 0x5000_0000),
    }
    r.comprobar(fase)
}

pub fn apagar<T: Camino + ?Sized>(r: &mut Regs<T>, chip: Chip, corte: u8) -> Result<(), Fallo> {
    let fase = "apagar el MAC";
    match chip {
        Chip::R8852a => {
            ejecutar(r, &A_APAGAR, fase)?;
            if r.via() == Via::Usb && (corte == 1 || corte == 2) {
                ejecutar(r, &[Mascara8(0x106d, 0x40, 0x40)], fase)?;
            }
            if r.via() == Via::Pcie {
                ejecutar(r, &[Mascara8(0x0091, 0x01, 0), Mascara8(0x0092, 0x10, 0x10), Mascara8(0x0005, 0x04, 0x04)], fase)?;
            } else if r.via() == Via::Sdio {
                ejecutar(r, &[Mascara8(0x0007, 0x50, 0), Mascara8(0x0005, 0x18, 0x08)], fase)?;
                ejecutar(r, &SUSPENDER_SDIO, fase)?;
            } else {
                ejecutar(r, &[Mascara8(0x0007, 0x10, 0)], fase)?;
                if corte >= 2 {
                    ejecutar(r, &[Mascara8(0x0005, 0x18, 0x08)], fase)?;
                }
            }
        }
        Chip::R8852b | Chip::R8852bt => {
            if chip == Chip::R8852b {
                r.e16(0x0228, 0x4f42);
            }
            ejecutar(r, &APAGAR_ANALOGICO, fase)?;
            ejecutar(r, &[Xtal(0x80, 0, 0x01), Xtal(0x81, 0, 0x01)], fase)?;
            ejecutar(r, &APAGAR_RADIO, fase)?;
            ejecutar(r, &APAGAR_DOMINIOS, fase)?;
            ejecutar(r, &APAGAR_EXTERNA, fase)?;
            ejecutar(r, &SOLTAR_MAC, fase)?;
            cerrar(r, fase)?;
            ejecutar(r, &[Poner(0x0010, 0x400), Campo(0x0200, 0x6_0000, 0x3)], fase)?;
            dormir(r)?;
        }
        Chip::R8851b => {
            ejecutar(r, &APAGAR_ANALOGICO, fase)?;
            ejecutar(r, &[Xtal(0x80, 0, 0x01)], fase)?;
            ejecutar(r, &APAGAR_RADIO, fase)?;
            ejecutar(r, &[Poner(0x0274, 0x1)], fase)?;
            ejecutar(r, &APAGAR_DOMINIOS, fase)?;
            ejecutar(r, &SOLTAR_MAC, fase)?;
            cerrar(r, fase)?;
            if corte == 0 {
                ejecutar(r, &[Poner(0x0004, 0xa000_0000), Poner(0x0090, 0x2_0200)], fase)?;
            } else {
                ejecutar(r, &[Poner(0x0204, 0x8), Poner(0x0224, 0x8)], fase)?;
            }
            dormir(r)?;
        }
        Chip::R8852c => {
            ejecutar(r, &APAGAR_ANALOGICO, fase)?;
            ejecutar(r, &[Xtal(0x80, 0, 0x01), Xtal(0x81, 0, 0x01)], fase)?;
            ejecutar(r, &APAGAR_RADIO, fase)?;
            ejecutar(r, &APAGAR_DOMINIOS, fase)?;
            ejecutar(r, &[Quitar(0x0080, 0x3_0000)], fase)?;
            ejecutar(r, &APAGAR_EXTERNA, fase)?;
            ejecutar(r, &SOLTAR_MAC, fase)?;
            cerrar(r, fase)?;
            ejecutar(r, &[Quitar(0x0004, 0x40_0000), Poner(0x0010, 0x400), Campo(0x0200, 0x6_0000, 0x3)], fase)?;
            dormir(r)?;
        }
        Chip::R8922a => return crate::be::encendido::apagar(r),
        Chip::R8922d => return crate::be::d::encendido::apagar(r),
    }
    Ok(())
}
