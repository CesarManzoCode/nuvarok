//! Salida directa al puerto serie COM1, sin pasar por la consola.
//!
//! La consola ya configuró el UART (115200 8N1); aquí solo se escriben bytes,
//! sin candados y con tope de espera por byte. Sirve para lo que no cabe en la
//! pantalla (el detalle que solo va al serie) y para los niveles 2 y 3 del
//! pánico anidado, cuando la consola misma pudo ser lo que falló.
//!
//! Respeta `serie=no` y la detección de la consola: si COM1 no está activo no
//! se toca.

use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::cpu::registros::{entrada_puerto_8, salida_puerto_8};

const BASE: u16 = 0x3F8;
const LSR: u16 = 5;
const LSR_THR_VACIO: u8 = 0x20;
/// Sondeos máximos por byte antes de rendirse con ese byte.
const TOPE_ESPERA: u32 = 20_000;
/// Bytes perdidos seguidos tras los cuales se deja de intentar.
const TOPE_PERDIDOS: u32 = 8;

/// Se comprobó que COM1 está activo (la consola lo detectó).
static HABILITADO: AtomicBool = AtomicBool::new(false);
static PERDIDOS_SEGUIDOS: AtomicU32 = AtomicU32::new(0);

/// Habilita la escritura directa. Lo llama el camino de fallos cuando la
/// consola informa que COM1 está activo.
pub fn habilitar(activo: bool) {
    HABILITADO.store(activo, Ordering::Release);
    PERDIDOS_SEGUIDOS.store(0, Ordering::Relaxed);
}

#[allow(unused_unsafe)]
fn leer(registro: u16) -> u8 {
    // SEGURIDAD: leer un registro del UART en 0x3F8..0x3FF no toca memoria ni
    // rompe invariantes del núcleo.
    unsafe { entrada_puerto_8(BASE + registro) }
}

#[allow(unused_unsafe)]
fn escribir_registro(registro: u16, valor: u8) {
    // SEGURIDAD: escribir en el UART en 0x3F8..0x3FF solo afecta a ese aparato,
    // que durante un fallo tiene como único escritor a la CPU dueña del fallo.
    unsafe { salida_puerto_8(BASE + registro, valor) }
}

/// Envía un byte; devuelve `false` si el UART no se vació a tiempo.
fn enviar_byte(byte: u8) -> bool {
    for _ in 0..TOPE_ESPERA {
        if leer(LSR) & LSR_THR_VACIO != 0 {
            escribir_registro(0, byte);
            PERDIDOS_SEGUIDOS.store(0, Ordering::Relaxed);
            return true;
        }
        core::hint::spin_loop();
    }
    PERDIDOS_SEGUIDOS.fetch_add(1, Ordering::Relaxed);
    false
}

fn puede_escribir() -> bool {
    HABILITADO.load(Ordering::Acquire) && PERDIDOS_SEGUIDOS.load(Ordering::Relaxed) < TOPE_PERDIDOS
}

/// Escribe `texto` por COM1 (`\n` sale como `\r\n`).
pub fn escribir(texto: &str) {
    if !puede_escribir() {
        return;
    }
    for &byte in texto.as_bytes() {
        if byte == b'\n' && !enviar_byte(b'\r') {
            return;
        }
        if !enviar_byte(byte) && !puede_escribir() {
            return;
        }
    }
}

/// Escribe `valor` en hexadecimal (16 dígitos) sin usar `core::fmt`.
pub fn escribir_hex(valor: u64) {
    if !puede_escribir() {
        return;
    }
    const DIGITOS: &[u8; 16] = b"0123456789abcdef";
    enviar_byte(b'0');
    enviar_byte(b'x');
    for posicion in (0..16).rev() {
        let digito = ((valor >> (posicion * 4)) & 0xF) as usize;
        enviar_byte(DIGITOS[digito]);
    }
}

/// Escritor de `core::fmt` hacia COM1.
pub struct Escritor;

impl fmt::Write for Escritor {
    fn write_str(&mut self, texto: &str) -> fmt::Result {
        escribir(texto);
        Ok(())
    }
}
