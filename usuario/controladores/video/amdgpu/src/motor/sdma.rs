//! Motor de copias SDMA 4 a 7. Trabaja solo la primera instancia, con su
//! anillo propio; las demás se dejan detenidas.

use super::acceso::Acceso;
use super::nbio::Puente;
use super::perfil::{Gen, Perfil};
use super::tablas::gc;
use crate::gpu::anillo::{AnilloMotor, LARGO};
use crate::interfaz::{Anillo, R};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const PLAZO_US: u64 = 1_000_000;
const LECTURA_EN_MEMORIA: u32 = 1 << 12;
const CAMPANA_INDICE: u32 = 0x0fff_fffc;
/// GRBM_SOFT_RESET: la primera instancia.
const REINICIO: u32 = 1 << 23;

/// Primera campana del anillo, en palabras, y cuántas son del SDMA.
pub fn campanas(p: &Perfil) -> (u32, u32) {
    match (p.gen_, p.gc) {
        (Gen::G9, (9, 4, 0)) => (2 * 0x100, 20),
        (Gen::G9, _) => (2 * 0xf0, 4),
        _ => (2 * 0x100, 20),
    }
}

fn detener_procesador(a: &Acceso) {
    match a.gen_ {
        Gen::G12 => a.cambiar(gc::SDMA0_MCU_CNTL, 1, 1),
        _ => a.cambiar(gc::SDMA0_F32_CNTL, 1, 1),
    }
}

/// Suelta el procesador, y sus hilos si estaban en reinicio.
fn soltar_procesador(a: &Acceso) {
    match a.gen_ {
        Gen::G12 => a.cambiar(gc::SDMA0_MCU_CNTL, 1 | 1 << 1, 0),
        Gen::G11 => a.cambiar(gc::SDMA0_F32_CNTL, 1 | 1 << 13, 0),
        _ => a.cambiar(gc::SDMA0_F32_CNTL, 1, 0),
    }
}

pub fn parar(a: &Acceso) {
    a.cambiar(gc::SDMA0_GFX_RB_CNTL, 1, 0);
    a.cambiar(gc::SDMA0_GFX_IB_CNTL, 1, 0);
    if a.gen_ < Gen::G11 {
        // Turnos entre colas.
        a.cambiar(gc::SDMA0_CNTL, 1 << 18, 0);
    }
    detener_procesador(a);
    a.pausa_us(50);
}

/// Reinicia solo este motor. GFX9 no tiene cómo hacerlo desde aquí.
pub fn reiniciar(a: &Acceso) {
    parar(a);
    match a.gen_ {
        Gen::G9 => return,
        Gen::G11 => {
            // Congelar y soltar sus dos hilos.
            a.cambiar(gc::SDMA0_FREEZE, 1 << 4, 1 << 4);
            a.cambiar(gc::SDMA0_F32_CNTL, 1 | 1 << 13, 1 | 1 << 13);
            a.escribir(gc::SDMA0_GFX_PREEMPT, 0);
        }
        Gen::G12 => {
            a.cambiar(gc::SDMA0_MCU_CNTL, 1 | 1 << 1, 1 | 1 << 1);
            a.escribir(gc::SDMA0_GFX_PREEMPT, 0);
        }
        Gen::G10 | Gen::G103 => {}
    }
    a.pausa_us(100);
    a.cambiar(gc::GRBM_SOFT_RESET, REINICIO, REINICIO);
    a.leer(gc::GRBM_SOFT_RESET);
    a.pausa_us(100);
    a.cambiar(gc::GRBM_SOFT_RESET, REINICIO, 0);
    a.leer(gc::GRBM_SOFT_RESET);
    a.pausa_us(100);
}

/// Lo que cada versión ajusta de su traducción de direcciones y de la L2.
fn ajustar_traduccion(a: &Acceso, p: &Perfil) {
    /// Lecturas que no se quedan en la L2 y escrituras que no pasan por ella.
    const POLITICA: u32 = 2 << 12 | 3 << 14;
    const SIN_LLC: u32 = 1 << 24;
    match a.gen_ {
        Gen::G9 => return,
        Gen::G10 | Gen::G103 => a.cambiar(gc::SDMA0_UTCL1_CNTL, 0x3e | 0xe00, 9 << 1 | 3 << 9),
        Gen::G11 | Gen::G12 => {
            // El motor avisa si una cola no avanza en 100 ms.
            a.cambiar(gc::SDMA0_WATCHDOG_CNTL, 0xff, 1);
            a.cambiar(gc::SDMA0_UTCL1_CNTL, 0x1f | 0x600, 9 | 3 << 9);
        }
    }
    let llc = if p.sdma.0 == 6 || (p.sdma.0, p.sdma.1) == (5, 2) { SIN_LLC } else { 0 };
    let v = a.leer(gc::SDMA0_UTCL1_PAGE) & 0xff_0fff;
    a.escribir(gc::SDMA0_UTCL1_PAGE, v | POLITICA | llc);
}

pub fn arrancar(a: &Acceso, p: &Perfil, puente: &Puente, anillo: &AnilloMotor) -> R<String> {
    parar(a);
    anillo.vaciar();
    if (p.sdma.0, p.sdma.1) == (5, 2) {
        reiniciar(a);
    }
    super::dorados::copias(a, p)?;
    let (campana, cuantas) = campanas(p);

    if a.gen_ == Gen::G9 {
        soltar_procesador(a);
        // Turnos entre colas, traducción de direcciones y avisos.
        a.cambiar(gc::SDMA0_CNTL, 1 << 18 | 1 << 1 | 1, 1 << 18 | 1 << 1 | 1);
        a.escribir(gc::SDMA0_UTCL1_TIMEOUT, 0x0080_0080);
    }
    if a.gen_ <= Gen::G103 {
        a.escribir(gc::SDMA0_SEM_WAIT_FAIL_TIMER_CNTL, 0);
    }

    // Tamaño y punteros.
    let mut bits = 0x3e | LECTURA_EN_MEMORIA;
    let mut control = (LARGO / 4).ilog2() << 1 | LECTURA_EN_MEMORIA;
    if a.gen_ >= Gen::G11 {
        // El manejador es quien manda en la cola, y el procesador del motor (no
        // el anillo) mira el puntero en memoria.
        bits |= 1 << 23 | 1 << 8 | 1 << 11;
        control |= 1 << 23 | 1 << 11;
    }
    a.cambiar(gc::SDMA0_GFX_RB_CNTL, bits, control);
    for r in [gc::SDMA0_GFX_RB_RPTR, gc::SDMA0_GFX_RB_RPTR_HI, gc::SDMA0_GFX_RB_WPTR, gc::SDMA0_GFX_RB_WPTR_HI] {
        a.escribir(r, 0);
    }
    a.par(gc::SDMA0_GFX_RB_WPTR_POLL_ADDR_LO, gc::SDMA0_GFX_RB_WPTR_POLL_ADDR_HI, anillo.direccion_escritura());
    if a.gen_ <= Gen::G103 {
        // GFX9 recibe el puntero solo por campana.
        let sondear = if a.gen_ == Gen::G9 { 0 } else { 1 << 2 };
        a.cambiar(gc::SDMA0_GFX_RB_WPTR_POLL_CNTL, 1 << 2, sondear);
    }
    a.par(gc::SDMA0_GFX_RB_RPTR_ADDR_LO, gc::SDMA0_GFX_RB_RPTR_ADDR_HI, anillo.direccion_lectura() & !3);
    a.par(gc::SDMA0_GFX_RB_BASE, gc::SDMA0_GFX_RB_BASE_HI, anillo.direccion() >> 8);

    // Mientras este bit esté en 1, el motor no toma un puntero a medio escribir.
    a.escribir(gc::SDMA0_GFX_MINOR_PTR_UPDATE, 1);
    a.escribir(gc::SDMA0_GFX_RB_WPTR, 0);
    a.escribir(gc::SDMA0_GFX_RB_WPTR_HI, 0);
    a.cambiar(gc::SDMA0_GFX_DOORBELL, 1 << 28, 1 << 28);
    a.cambiar(gc::SDMA0_GFX_DOORBELL_OFFSET, CAMPANA_INDICE, campana << 2);
    puente.abrir_copias(a.regs, campana, cuantas);
    a.escribir(gc::SDMA0_GFX_MINOR_PTR_UPDATE, 0);

    match a.gen_ {
        Gen::G9 => {}
        // Avisos, traducción de direcciones y soltar una orden a la mitad, con
        // turnos entre colas.
        Gen::G10 | Gen::G103 => {
            const BITS: u32 = 1 | 1 << 1 | 1 << 5 | 1 << 18;
            a.cambiar(gc::SDMA0_CNTL, BITS, BITS);
        }
        Gen::G11 => a.cambiar(gc::SDMA0_CNTL, 1 | 1 << 28, 1 | 1 << 28),
        Gen::G12 => a.cambiar(gc::SDMA0_CNTL, 1, 1),
    }
    ajustar_traduccion(a, p);
    if a.gen_ != Gen::G9 {
        soltar_procesador(a);
    }
    a.cambiar(gc::SDMA0_GFX_RB_CNTL, 1, 1);
    a.cambiar(gc::SDMA0_GFX_IB_CNTL, 1, 1);

    let valla = anillo.enviar_directo(Vec::new())?;
    anillo.esperar(valla, PLAZO_US)?;
    Ok(format!("SDMA {}.{}.{} en marcha (valla {})", p.sdma.0, p.sdma.1, p.sdma.2, valla.0))
}
