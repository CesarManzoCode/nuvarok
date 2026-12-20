//! Puerto serie COM1 (UART 16550) como salida adicional de la consola.
//!
//! Detección por registro de borrador y por bucle interno, como describe
//! I-007; 115200 baudios, 8 bits, sin paridad, 1 parada. Sin interrupciones:
//! todo es por sondeo, con tope de intentos para no colgarse nunca si el
//! puerto no existe o se atasca.

use crate::cpu::registros::{entrada_puerto_8, salida_puerto_8};

/// Base de E/S de COM1.
const BASE: u16 = 0x3F8;

// Registros (desplazamiento sobre la base).
const THR_RBR_DLL: u16 = 0;
const IER_DLM: u16 = 1;
const IIR_FCR: u16 = 2;
const LCR: u16 = 3;
const MCR: u16 = 4;
const LSR: u16 = 5;
const SCR: u16 = 7;

const LSR_DATO_LISTO: u8 = 0x01;
const LSR_THR_VACIO: u8 = 0x20;

/// Intentos de sondeo antes de rendirse en una espera. A 115200 baudios el FIFO
/// completo se vacía en unos 1,4 ms; este tope es muy superior y aún acotado.
const TOPE_ESPERA: u32 = 50_000;
/// Bytes que caben en el FIFO de un 16550A.
const TAMANO_FIFO: u8 = 16;

#[allow(unused_unsafe)]
fn leer(registro: u16) -> u8 {
    // SEGURIDAD: leer un registro del UART en 0x3F8..0x3FF no toca memoria ni
    // rompe invariantes del núcleo; si no hay UART, el bus devuelve 0xFF.
    unsafe { entrada_puerto_8(BASE + registro) }
}

#[allow(unused_unsafe)]
fn escribir(registro: u16, valor: u8) {
    // SEGURIDAD: escribir en los registros del UART en 0x3F8..0x3FF solo
    // afecta a ese aparato; la consola es su único dueño.
    unsafe { salida_puerto_8(BASE + registro, valor) }
}

/// Estado del puerto serie.
pub struct Serie {
    activo: bool,
    fifo: bool,
}

impl Serie {
    pub const AUSENTE: Serie = Serie { activo: false, fifo: false };

    pub fn activo(&self) -> bool {
        self.activo
    }

    /// Detecta y configura COM1. Devuelve el estado resultante; si no hay UART
    /// queda inactivo y no se vuelve a tocar.
    pub fn iniciar() -> Serie {
        // Sin interrupciones del UART.
        escribir(IER_DLM, 0x00);

        // 1. Registro de borrador: un puerto ausente no guarda lo escrito.
        escribir(SCR, 0x5A);
        if leer(SCR) != 0x5A {
            return Serie::AUSENTE;
        }
        escribir(SCR, 0xA5);
        if leer(SCR) != 0xA5 {
            return Serie::AUSENTE;
        }

        // Velocidad: divisor 1 = 115200 baudios; luego 8N1.
        escribir(LCR, 0x80);
        escribir(THR_RBR_DLL, 0x01);
        escribir(IER_DLM, 0x00);
        escribir(LCR, 0x03);
        // Activar y vaciar los FIFO.
        escribir(IIR_FCR, 0xC7);

        // 2. Bucle interno: lo enviado debe volver por la recepción.
        escribir(MCR, 0x10);
        escribir(THR_RBR_DLL, 0xAE);
        let mut recibido = false;
        for _ in 0..TOPE_ESPERA {
            if leer(LSR) & LSR_DATO_LISTO != 0 {
                recibido = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !recibido || leer(THR_RBR_DLL) != 0xAE {
            escribir(MCR, 0x00);
            return Serie::AUSENTE;
        }

        // Salir del bucle interno: DTR, RTS y OUT2.
        escribir(MCR, 0x0B);

        // 3. FIFO de un 16550A: IIR bits 7:6 = 11.
        let fifo = leer(IIR_FCR) & 0xC0 == 0xC0;

        // Vaciar cualquier dato pendiente de recepción.
        for _ in 0..TAMANO_FIFO {
            if leer(LSR) & LSR_DATO_LISTO == 0 {
                break;
            }
            let _ = leer(THR_RBR_DLL);
        }
        Serie { activo: true, fifo }
    }

    /// Envía los bytes (convirtiendo `\n` en `\r\n`). Si una espera agota el
    /// tope, el puerto se da por perdido y se desactiva.
    pub fn enviar(&mut self, bytes: &[u8]) {
        if !self.activo {
            return;
        }
        // Huecos que se sabe libres en el FIFO desde la última lectura de LSR.
        let mut huecos: u8 = 0;
        for &byte in bytes {
            if byte == b'\n' && !self.enviar_uno(b'\r', &mut huecos) {
                return;
            }
            if !self.enviar_uno(byte, &mut huecos) {
                return;
            }
        }
    }

    /// Envía un byte. `false` si el puerto se atascó y quedó desactivado.
    fn enviar_uno(&mut self, byte: u8, huecos: &mut u8) -> bool {
        if *huecos == 0 {
            let mut listo = false;
            for _ in 0..TOPE_ESPERA {
                if leer(LSR) & LSR_THR_VACIO != 0 {
                    listo = true;
                    break;
                }
                core::hint::spin_loop();
            }
            if !listo {
                self.activo = false;
                return false;
            }
            // THR vacío con FIFO significa FIFO entero vacío.
            *huecos = if self.fifo { TAMANO_FIFO } else { 1 };
        }
        escribir(THR_RBR_DLL, byte);
        *huecos -= 1;
        true
    }
}

/// Un byte recibido, si el UART tiene uno. Sin espera. Solo se llama con COM1
/// detectado (sin UART el bus devolvería `0xFF` como dato listo).
pub fn recibir() -> Option<u8> {
    if leer(LSR) & LSR_DATO_LISTO != 0 {
        Some(leer(THR_RBR_DLL))
    } else {
        None
    }
}

/// Envía bytes tal cual, esperando con tope a que el transmisor se vacíe
/// antes de cada uno. Devuelve `false` si una espera agotó el tope (el puerto
/// está atascado o ausente). Solo se llama con COM1 detectado.
pub fn enviar_crudo(bytes: &[u8]) -> bool {
    for &byte in bytes {
        let mut listo = false;
        for _ in 0..TOPE_ESPERA {
            if leer(LSR) & LSR_THR_VACIO != 0 {
                listo = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !listo {
            return false;
        }
        escribir(THR_RBR_DLL, byte);
    }
    true
}
