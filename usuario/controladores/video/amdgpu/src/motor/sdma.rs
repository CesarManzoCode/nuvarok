//! Motor de copias SDMA 4 a 7. Un chip trae de una a cuatro instancias iguales;
//! trabajan hasta dos: la primera para el servicio y la segunda, con su anillo y
//! sus campanas, para los clientes.

use super::acceso::{Acceso, Rg};
use super::nbio::Puente;
use super::perfil::{Gen, Perfil};
use super::tablas::gc;
use crate::gpu::anillo::{AnilloMotor, LARGO};
use crate::gpu::registros::Reg;
use crate::interfaz::{Anillo, R};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const PLAZO_US: u64 = 1_000_000;
const LECTURA_EN_MEMORIA: u32 = 1 << 12;
const CAMPANA_INDICE: u32 = 0x0fff_fffc;
/// GRBM_SOFT_RESET: la primera instancia.
const REINICIO: u32 = 1 << 23;

/// Una instancia: sus registros son los de la primera, corridos.
pub struct Copiador<'a> {
    pub a: Acceso<'a>,
    pub numero: u32,
    /// Vega 20, que tiene la segunda más lejos que las demás Vega.
    lejos: bool,
}

impl<'a> Copiador<'a> {
    pub fn nuevo(a: Acceso<'a>, p: &Perfil, numero: u32) -> Copiador<'a> {
        Copiador { a, numero, lejos: p.gc == (9, 4, 0) }
    }

    /// El registro de esta instancia que en la primera es `r`.
    pub fn mover(&self, r: Reg) -> Reg {
        // Los del procesador del motor, en RDNA.
        const PROCESADOR: core::ops::RangeInclusive<u32> = 0x5880..=0x589a;
        let Reg(bloque, segmento, lugar) = r;
        let n = self.numero;
        match (self.a.gen_, n) {
            (_, 0) => r,
            (Gen::G9, _) => Reg(bloque, segmento, lugar + if self.lejos { 0x600 } else { 0x200 }),
            _ if segmento == 1 && PROCESADOR.contains(&lugar) => Reg(bloque, segmento, lugar + 0x20 * n),
            _ => Reg(bloque, segmento, lugar + 0x600),
        }
    }

    /// GRBM_SOFT_RESET es de todos: no se corre.
    fn en(&self, r: Rg) -> Reg {
        let propio = r.en(self.a.gen_);
        if r == gc::GRBM_SOFT_RESET { propio } else { self.mover(propio) }
    }

    pub fn leer(&self, r: Rg) -> u32 {
        self.en(r).leer(self.a.regs)
    }

    fn escribir(&self, r: Rg, valor: u32) {
        self.en(r).escribir(self.a.regs, valor);
    }

    fn cambiar(&self, r: Rg, mascara: u32, valor: u32) {
        self.en(r).cambiar(self.a.regs, mascara, valor);
    }

    fn par(&self, baja: Rg, alta: Rg, valor: u64) {
        self.escribir(baja, valor as u32);
        self.escribir(alta, (valor >> 32) as u32);
    }

    fn pausa_us(&self, us: u64) {
        self.a.pausa_us(us);
    }
}

/// Primera campana de la primera instancia, en palabras, y cuántas tiene cada una.
pub fn campanas(p: &Perfil) -> (u32, u32) {
    match (p.gen_, p.gc) {
        (Gen::G9, (9, 4, 0)) => (2 * 0x100, 20),
        (Gen::G9, _) => (2 * 0xf0, 4),
        _ => (2 * 0x100, 20),
    }
}

fn detener_procesador(m: &Copiador) {
    match m.a.gen_ {
        Gen::G12 => m.cambiar(gc::SDMA0_MCU_CNTL, 1, 1),
        _ => m.cambiar(gc::SDMA0_F32_CNTL, 1, 1),
    }
}

/// Suelta el procesador, y sus hilos si estaban en reinicio.
fn soltar_procesador(m: &Copiador) {
    match m.a.gen_ {
        Gen::G12 => m.cambiar(gc::SDMA0_MCU_CNTL, 1 | 1 << 1, 0),
        Gen::G11 => m.cambiar(gc::SDMA0_F32_CNTL, 1 | 1 << 13, 0),
        _ => m.cambiar(gc::SDMA0_F32_CNTL, 1, 0),
    }
}

pub fn parar(m: &Copiador) {
    m.cambiar(gc::SDMA0_GFX_RB_CNTL, 1, 0);
    m.cambiar(gc::SDMA0_GFX_IB_CNTL, 1, 0);
    if m.a.gen_ < Gen::G11 {
        // Turnos entre colas.
        m.cambiar(gc::SDMA0_CNTL, 1 << 18, 0);
    }
    detener_procesador(m);
    m.pausa_us(50);
}

/// Reinicia solo este motor. GFX9 no tiene cómo hacerlo desde aquí.
pub fn reiniciar(m: &Copiador) {
    parar(m);
    match m.a.gen_ {
        Gen::G9 => return,
        Gen::G11 => {
            // Congelar y soltar sus dos hilos.
            m.cambiar(gc::SDMA0_FREEZE, 1 << 4, 1 << 4);
            m.cambiar(gc::SDMA0_F32_CNTL, 1 | 1 << 13, 1 | 1 << 13);
            m.escribir(gc::SDMA0_GFX_PREEMPT, 0);
        }
        Gen::G12 => {
            m.cambiar(gc::SDMA0_MCU_CNTL, 1 | 1 << 1, 1 | 1 << 1);
            m.escribir(gc::SDMA0_GFX_PREEMPT, 0);
        }
        Gen::G10 | Gen::G103 => {}
    }
    let reinicio = REINICIO << m.numero;
    m.pausa_us(100);
    m.cambiar(gc::GRBM_SOFT_RESET, reinicio, reinicio);
    m.leer(gc::GRBM_SOFT_RESET);
    m.pausa_us(100);
    m.cambiar(gc::GRBM_SOFT_RESET, reinicio, 0);
    m.leer(gc::GRBM_SOFT_RESET);
    m.pausa_us(100);
}

/// Lo que cada versión ajusta de su traducción de direcciones y de la L2.
fn ajustar_traduccion(m: &Copiador, p: &Perfil) {
    /// Lecturas que no se quedan en la L2 y escrituras que no pasan por ella.
    const POLITICA: u32 = 2 << 12 | 3 << 14;
    const SIN_LLC: u32 = 1 << 24;
    match m.a.gen_ {
        Gen::G9 => return,
        Gen::G10 | Gen::G103 => m.cambiar(gc::SDMA0_UTCL1_CNTL, 0x3e | 0xe00, 9 << 1 | 3 << 9),
        Gen::G11 | Gen::G12 => {
            // El motor avisa si una cola no avanza en 100 ms.
            m.cambiar(gc::SDMA0_WATCHDOG_CNTL, 0xff, 1);
            m.cambiar(gc::SDMA0_UTCL1_CNTL, 0x1f | 0x600, 9 | 3 << 9);
        }
    }
    let llc = if p.sdma.0 == 6 || (p.sdma.0, p.sdma.1) == (5, 2) { SIN_LLC } else { 0 };
    let v = m.leer(gc::SDMA0_UTCL1_PAGE) & 0xff_0fff;
    m.escribir(gc::SDMA0_UTCL1_PAGE, v | POLITICA | llc);
}

pub fn arrancar(m: &Copiador, p: &Perfil, puente: &Puente, anillo: &AnilloMotor) -> R<String> {
    parar(m);
    anillo.vaciar();
    if (p.sdma.0, p.sdma.1) == (5, 2) {
        reiniciar(m);
    }
    super::dorados::copias(m, p)?;
    let (primera, cuantas) = campanas(p);
    let campana = primera + m.numero * cuantas;

    if m.a.gen_ == Gen::G9 {
        soltar_procesador(m);
        // Turnos entre colas, traducción de direcciones y avisos.
        m.cambiar(gc::SDMA0_CNTL, 1 << 18 | 1 << 1 | 1, 1 << 18 | 1 << 1 | 1);
        m.escribir(gc::SDMA0_UTCL1_TIMEOUT, 0x0080_0080);
    }
    if m.a.gen_ <= Gen::G103 {
        m.escribir(gc::SDMA0_SEM_WAIT_FAIL_TIMER_CNTL, 0);
    }

    // Tamaño y punteros.
    let mut bits = 0x3e | LECTURA_EN_MEMORIA;
    let mut control = (LARGO / 4).ilog2() << 1 | LECTURA_EN_MEMORIA;
    if m.a.gen_ >= Gen::G11 {
        // El manejador es quien manda en la cola, y el procesador del motor (no
        // el anillo) mira el puntero en memoria.
        bits |= 1 << 23 | 1 << 8 | 1 << 11;
        control |= 1 << 23 | 1 << 11;
    }
    m.cambiar(gc::SDMA0_GFX_RB_CNTL, bits, control);
    for r in [gc::SDMA0_GFX_RB_RPTR, gc::SDMA0_GFX_RB_RPTR_HI, gc::SDMA0_GFX_RB_WPTR, gc::SDMA0_GFX_RB_WPTR_HI] {
        m.escribir(r, 0);
    }
    m.par(gc::SDMA0_GFX_RB_WPTR_POLL_ADDR_LO, gc::SDMA0_GFX_RB_WPTR_POLL_ADDR_HI, anillo.direccion_escritura());
    if m.a.gen_ <= Gen::G103 {
        // GFX9 recibe el puntero solo por campana.
        let sondear = if m.a.gen_ == Gen::G9 { 0 } else { 1 << 2 };
        m.cambiar(gc::SDMA0_GFX_RB_WPTR_POLL_CNTL, 1 << 2, sondear);
    }
    m.par(gc::SDMA0_GFX_RB_RPTR_ADDR_LO, gc::SDMA0_GFX_RB_RPTR_ADDR_HI, anillo.direccion_lectura() & !3);
    m.par(gc::SDMA0_GFX_RB_BASE, gc::SDMA0_GFX_RB_BASE_HI, anillo.direccion() >> 8);

    // Mientras este bit esté en 1, el motor no toma un puntero a medio escribir.
    m.escribir(gc::SDMA0_GFX_MINOR_PTR_UPDATE, 1);
    m.escribir(gc::SDMA0_GFX_RB_WPTR, 0);
    m.escribir(gc::SDMA0_GFX_RB_WPTR_HI, 0);
    m.cambiar(gc::SDMA0_GFX_DOORBELL, 1 << 28, 1 << 28);
    m.cambiar(gc::SDMA0_GFX_DOORBELL_OFFSET, CAMPANA_INDICE, campana << 2);
    puente.abrir_copias(m.a.regs, m.numero, campana, if m.numero == 0 && m.a.gen_ >= Gen::G11 { cuantas * p.copiadores } else { cuantas });
    m.escribir(gc::SDMA0_GFX_MINOR_PTR_UPDATE, 0);

    match m.a.gen_ {
        Gen::G9 => {}
        // Avisos, traducción de direcciones y soltar una orden a la mitad, con
        // turnos entre colas.
        Gen::G10 | Gen::G103 => {
            const BITS: u32 = 1 | 1 << 1 | 1 << 5 | 1 << 18;
            m.cambiar(gc::SDMA0_CNTL, BITS, BITS);
        }
        Gen::G11 => m.cambiar(gc::SDMA0_CNTL, 1 | 1 << 28, 1 | 1 << 28),
        Gen::G12 => m.cambiar(gc::SDMA0_CNTL, 1, 1),
    }
    ajustar_traduccion(m, p);
    if m.a.gen_ != Gen::G9 {
        soltar_procesador(m);
    }
    m.cambiar(gc::SDMA0_GFX_RB_CNTL, 1, 1);
    m.cambiar(gc::SDMA0_GFX_IB_CNTL, 1, 1);

    let valla = anillo.enviar_directo(Vec::new())?;
    anillo.esperar(valla, PLAZO_US)?;
    Ok(format!("instancia {}, SDMA {}.{}.{} en marcha (valla {})", m.numero, p.sdma.0, p.sdma.1, p.sdma.2, valla.0))
}
