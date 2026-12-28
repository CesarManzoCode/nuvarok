//! Encender y apagar el MAC del 8922D.

use controlador::fallo::Fallo;
use realtek_wifi::{Camino, Regs};

use super::{AID_7102, CID_7025, CID_7090, silicio};
use crate::encendido::{Paso, ejecutar};

use Paso::{Escribir, Pausa, Poner, Poner8, Quitar, Quitar8, Xtal};

const PLAZO: u64 = 3_000_000;
const SISTEMA: u32 = 0x0004;
const OPCIONES_ENLACE: u32 = 0x0074;

/// Funciones de la memoria de paquetes, del MAC común y del primer MAC.
const FUNCIONES_DMAC: u32 = 0x7fff_4f80;
const FUNCIONES_CMAC_COMUN: u32 = 0x4000_0007;
const FUNCIONES_CMAC: u32 = 0x7000_01ff;

/// Lo analógico del oscilador y las dos cadenas de radio.
const ANALOGICA: [Paso; 17] = [
    Xtal(0x00, 0x10, 0x10),
    Poner(0x0018, 0x60),
    Xtal(0x90, 0x40, 0x40),
    Xtal(0x90, 0x20, 0x20),
    Xtal(0x90, 0x04, 0x04),
    Xtal(0x90, 0x08, 0x08),
    Xtal(0x90, 0x00, 0x10),
    Xtal(0x80, 0xeb, 0xff),
    Xtal(0x81, 0xeb, 0xff),
    Xtal(0x90, 0x01, 0x01),
    Xtal(0x90, 0x02, 0x02),
    Xtal(0x90, 0x00, 0x80),
    Xtal(0x24, 0x00, 0x70),
    Xtal(0xa1, 0x00, 0x02),
    // La alimentación de la memoria de fábrica, aislada.
    Poner(0x00cc, 0x4),
    Poner(0x0000, 0x100),
    Quitar(0x0000, 0x8000),
];

pub fn encender<T: Camino + ?Sized>(r: &mut Regs<T>, corte: u8) -> Result<(), Fallo> {
    let fase = "encender el MAC del 8922D";
    // Aquí solo se miran `cid` y `aid`; la variante de una palabra no cambia nada.
    let s = silicio(r, false)?;
    // Los dos primeros cortes de una de las variantes fuerzan la modulación de
    // los reguladores.
    if s.cid == CID_7025 && corte <= 1 {
        ejecutar(r, &[Poner(0x0204, 0x100), Poner(0x0224, 0x100)], fase)?;
    }
    let mut v = r.l32(SISTEMA);
    v &= !(0x800 | 0x1000 | 0x400);
    v |= 0x4_0000;
    if s.cid != CID_7090 {
        v &= !0x8000;
    }
    r.e32(SISTEMA, v);
    ejecutar(r, &[Poner(0x0090, 0x2), Quitar(0x019c, 0x1000_0000)], fase)?;
    r.esperar32("esperar la alimentación del chip", PLAZO, SISTEMA, 0x2_0000, 0x2_0000)?;
    ejecutar(r, &[Poner(SISTEMA, 0x1_0000), Poner(0x0094, 0x3000)], fase)?;
    if s.aid == AID_7102 {
        ejecutar(r, &[Xtal(0x10, 0x00, 0x20), Pausa(1), Xtal(0x10, 0x00, 0x40)], fase)?;
    }
    ejecutar(r, &[Poner(SISTEMA, 0x100)], fase)?;
    r.esperar32("esperar el encendido del MAC", PLAZO, SISTEMA, 0x100, 0)?;
    ejecutar(r, &[Poner8(0x0088, 0x01), Poner(OPCIONES_ENLACE, 0x0100_0000)], fase)?;
    r.esperar32("abrir los registros del enlace", PLAZO, OPCIONES_ENLACE, 0x0800_0000, 0x0800_0000)?;
    r.esperar32("abrir los registros del enlace", PLAZO, OPCIONES_ENLACE, 0x0400_0000, 0)?;
    r.poner32(OPCIONES_ENLACE, 0x1000_0000);
    r.esperar32("abrir los registros del chip", PLAZO, OPCIONES_ENLACE, 0x8000_0000, 0x8000_0000)?;
    r.quitar32(0x0070, 0x1000);
    ejecutar(r, &ANALOGICA, fase)?;
    ejecutar(
        r,
        &[
            Pausa(1000),
            Quitar(0x0000, 0x4000),
            Quitar(0x00cc, 0x4),
            Poner(0x8400, FUNCIONES_DMAC),
            Poner(0xe000, FUNCIONES_CMAC_COMUN),
            Poner(0x1_0000, FUNCIONES_CMAC),
            Poner(0x0084, 0x3),
        ],
        fase,
    )
}

pub fn apagar<T: Camino + ?Sized>(r: &mut Regs<T>) -> Result<(), Fallo> {
    let fase = "apagar el MAC del 8922D";
    ejecutar(
        r,
        &[
            Xtal(0x90, 0x10, 0x10),
            Xtal(0x90, 0x00, 0x08),
            Xtal(0x90, 0x00, 0x04),
            Xtal(0x80, 0x00, 0x01),
            Xtal(0x81, 0x00, 0x01),
            Xtal(0x90, 0x80, 0x80),
            Xtal(0x90, 0x00, 0x02),
            Xtal(0x90, 0x00, 0x01),
            Poner(SISTEMA, 0x1_0000),
            Quitar8(0x0084, 0x03),
            Quitar(0x0018, 0x20),
            Xtal(0x90, 0x00, 0x20),
            Quitar(0x0018, 0x40),
            Xtal(0x90, 0x00, 0x40),
            Quitar(OPCIONES_ENLACE, 0x0100_0000),
        ],
        fase,
    )?;
    r.esperar32("cerrar los registros del enlace", PLAZO, OPCIONES_ENLACE, 0x0800_0000, 0)?;
    r.esperar32("cerrar los registros del enlace", PLAZO, OPCIONES_ENLACE, 0x0400_0000, 0)?;
    r.quitar32(OPCIONES_ENLACE, 0x1000_0000);
    r.esperar32("cerrar los registros del chip", PLAZO, OPCIONES_ENLACE, 0x8000_0000, 0)?;
    r.poner32(SISTEMA, 0x200);
    r.esperar32("esperar el apagado del MAC", PLAZO, SISTEMA, 0x200, 0)?;
    ejecutar(r, &[Escribir(0x0090, 0x0001_5002), Quitar(SISTEMA, 0x40_0000), Poner(SISTEMA, 0x400), Escribir(0x01f4, 0)], fase)
}
