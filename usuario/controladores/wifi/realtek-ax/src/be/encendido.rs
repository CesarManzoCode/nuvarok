//! Encender y apagar el MAC del 8922A.

use controlador::fallo::Fallo;
use realtek_wifi::{Camino, Regs, Via};

use crate::encendido::{Paso, ejecutar};

use Paso::{Poner, Poner8, Quitar, Quitar8, Xtal};

const PLAZO: u64 = 3_000_000;
const SISTEMA: u32 = 0x0004;
const OPCIONES_ENLACE: u32 = 0x0074;

/// Funciones de la memoria de paquetes, del MAC común y del primer MAC.
const FUNCIONES_DMAC: u32 = 0x7ef7_cf00;
const FUNCIONES_CMAC_COMUN: u32 = 0x4000_0007;
const FUNCIONES_CMAC: u32 = 0x7000_01ff;

/// Los registros del oscilador que encienden la parte analógica.
const ANALOGICA: [Paso; 3] = [Xtal(0xe0, 0x02, 0x02), Xtal(0xe0, 0x01, 0x01), Poner(0x0018, 0x40)];
const RADIOS: [Paso; 15] = [
    Xtal(0x90, 0x40, 0x40),
    Poner(0x0018, 0x20),
    Xtal(0x90, 0x20, 0x20),
    Xtal(0x90, 0x04, 0x04),
    Xtal(0x90, 0x08, 0x08),
    Xtal(0x90, 0x00, 0x10),
    Xtal(0x80, 0xeb, 0xff),
    Xtal(0x81, 0xeb, 0xff),
    Xtal(0x90, 0x01, 0x01),
    Xtal(0x90, 0x02, 0x02),
    Xtal(0x90, 0x00, 0x80),
    Xtal(0x2d, 0x00, 0x40),
    Xtal(0x2e, 0x00, 0x40),
    Xtal(0xe1, 0x40, 0x60),
    Xtal(0xa1, 0x00, 0x02),
];

/// Deja el chip apagado y con la máquina de encendido en reposo, venga de
/// donde venga (apagado, encendido o dormido).
pub fn reponer<T: Camino + ?Sized>(r: &mut Regs<T>) -> Result<(), Fallo> {
    let fase = "reponer la alimentación";
    let v = r.l32(0x00a0);
    r.e32(0x00a0, (v & 0x00ff_ffff) | 0x0400_0000);
    r.esperar32("esperar la máquina de encendido", 2_000_000, 0x00a0, 0x1ff, 0)?;
    let estado = (r.l32(0x03f0) >> 8) & 0x3;
    r.comprobar(fase)?;
    // Cerrar los registros del enlace antes de apagar.
    r.quitar32(OPCIONES_ENLACE, 0x0100_0000);
    r.esperar32("cerrar los registros del enlace", 2_000_000, OPCIONES_ENLACE, 0x0c00_0000, 0)?;
    r.quitar32(OPCIONES_ENLACE, 0x1000_0000);
    r.esperar32("cerrar los registros del chip", 2_000_000, OPCIONES_ENLACE, 0x8000_0000, 0)?;
    if estado == 2 {
        // Dormido: hay que despertarlo para poder apagarlo.
        r.poner32(0x0090, 0x8);
        r.esperar32("despertar el MAC", 2_000_000, 0x03f0, 0x300, 0x100)?;
    }
    if estado != 0 {
        r.poner32(SISTEMA, 0x1_0000);
        r.poner32(SISTEMA, 0x200);
        r.esperar32("esperar el apagado del MAC", 2_000_000, SISTEMA, 0x200, 0)?;
    }
    if estado == 2 {
        r.quitar32(0x0090, 0x8);
    }
    r.quitar32(SISTEMA, 0x1_0000);
    r.quitar32(SISTEMA, 0x400);
    r.comprobar(fase)
}

pub fn encender<T: Camino + ?Sized>(r: &mut Regs<T>, corte: u8) -> Result<(), Fallo> {
    let fase = "encender el MAC";
    let pcie = r.via() == Via::Pcie;
    ejecutar(
        r,
        &[
            Quitar(SISTEMA, 0x1800),
            Poner(SISTEMA, 0x4_0000),
            Poner(0x0090, 0x2),
            Quitar(SISTEMA, 0x8000),
            Quitar(SISTEMA, 0x400),
        ],
        fase,
    )?;
    r.esperar32("esperar la alimentación del chip", PLAZO, SISTEMA, 0x2_0000, 0x2_0000)?;
    ejecutar(r, &[Poner(SISTEMA, 0x1_0000), Poner(0x0094, 0x3000), Poner(SISTEMA, 0x100)], fase)?;
    r.esperar32("esperar el encendido del MAC", PLAZO, SISTEMA, 0x100, 0)?;
    ejecutar(
        r,
        &[Quitar(0x0244, 0x1000_0000), Poner8(0x0016, 0x0c), Quitar(0x0084, 0x30_0000), Poner8(0x0088, 0x01)],
        fase,
    )?;
    if pcie {
        r.poner32(OPCIONES_ENLACE, 0x0100_0000);
        r.esperar32("abrir los registros del enlace", PLAZO, OPCIONES_ENLACE, 0x0800_0000, 0x0800_0000)?;
        r.esperar32("abrir los registros del enlace", PLAZO, OPCIONES_ENLACE, 0x0400_0000, 0)?;
    }
    r.poner32(OPCIONES_ENLACE, 0x1000_0000);
    r.esperar32("abrir los registros del chip", PLAZO, OPCIONES_ENLACE, 0x8000_0000, 0x8000_0000)?;
    if pcie {
        r.quitar32(0x0070, 0x1000);
    }
    ejecutar(r, &ANALOGICA, fase)?;
    ejecutar(r, &RADIOS, fase)?;
    if corte != 0 {
        ejecutar(r, &[Poner(0x00cc, 0x4), Poner(0x0000, 0x100), Quitar(0x0000, 0x8000), Paso::Pausa(1000)], fase)?;
        ejecutar(r, &[Quitar(0x0000, 0x4000), Quitar(0x00cc, 0x4)], fase)?;
    }
    let dmac = if pcie { FUNCIONES_DMAC | 0x80 } else { FUNCIONES_DMAC };
    ejecutar(
        r,
        &[
            Poner(0x8400, dmac),
            Poner(0xe000, FUNCIONES_CMAC_COMUN),
            Poner(0x1_0000, FUNCIONES_CMAC),
            Poner(0x0084, 0x3),
        ],
        fase,
    )
}

pub fn apagar<T: Camino + ?Sized>(r: &mut Regs<T>) -> Result<(), Fallo> {
    let fase = "apagar el MAC";
    let via = r.via();
    let pcie = via == Via::Pcie;
    ejecutar(
        r,
        &[
            Xtal(0x90, 0x10, 0x10),
            Xtal(0x90, 0x00, 0x08),
            Xtal(0x90, 0x00, 0x04),
            Xtal(0x80, 0xc6, 0xff),
            Xtal(0x81, 0xc6, 0xff),
            Xtal(0x90, 0x80, 0x80),
            Xtal(0x90, 0x00, 0x02),
            Xtal(0x90, 0x00, 0x01),
            Xtal(0xe0, 0x02, 0xff),
            Xtal(0xe0, 0x00, 0xff),
            Poner(0x0084, 0x30_0000),
            Quitar8(0x0016, 0x0c),
            Poner(SISTEMA, 0x1_0000),
            Quitar8(0x0084, 0x03),
            Quitar(0x0018, 0x20),
            Xtal(0x90, 0x00, 0x20),
            Quitar(0x0018, 0x40),
            Xtal(0x90, 0x00, 0x40),
        ],
        fase,
    )?;
    if pcie {
        r.quitar32(OPCIONES_ENLACE, 0x0100_0000);
        r.esperar32("cerrar los registros del enlace", PLAZO, OPCIONES_ENLACE, 0x0800_0000, 0)?;
        r.esperar32("cerrar los registros del enlace", PLAZO, OPCIONES_ENLACE, 0x0400_0000, 0)?;
    }
    r.quitar32(OPCIONES_ENLACE, 0x1000_0000);
    r.esperar32("cerrar los registros del chip", PLAZO, OPCIONES_ENLACE, 0x8000_0000, 0)?;
    r.poner32(SISTEMA, 0x200);
    r.esperar32("esperar el apagado del MAC", PLAZO, SISTEMA, 0x200, 0)?;
    if pcie {
        r.e32(0x0090, 0x0000_a1b2);
    } else if via == Via::Usb {
        r.quitar32(SISTEMA, 0x4000_0000);
    }
    r.quitar32(SISTEMA, 0x40_0000);
    if pcie {
        r.poner32(SISTEMA, 0x400);
    } else if via == Via::Usb {
        let v = r.l32(SISTEMA);
        r.e32(SISTEMA, (v & !0x1000) | 0x800);
    }
    r.e32(0x01f4, 0);
    r.comprobar(fase)
}
