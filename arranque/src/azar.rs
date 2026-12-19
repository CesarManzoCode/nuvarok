//! Semilla aleatoria del arranque y generador de posiciones.
//!
//! La semilla mezcla por XOR tres fuentes independientes: RDSEED o RDRAND (si
//! CPUID los anuncia), el protocolo EFI_RNG (si existe) y la variación del TSC.
//! Como se combinan con XOR antes de una mezcla biyectiva, el resultado es al
//! menos tan impredecible como la mejor de las fuentes.

use crate::cpu;
use crate::uefi::*;
use core::ptr::null;

/// Qué fuentes aportaron a la semilla.
#[derive(Clone, Copy, Default)]
pub struct Fuentes {
    pub rdseed: bool,
    pub rdrand: bool,
    pub rng_uefi: bool,
}

/// Semilla y generador derivado de ella.
pub struct Azar {
    semilla: [u8; 32],
    estado: [u64; 4],
    pub fuentes: Fuentes,
}

/// Mezcla de 64 bits sin pérdida de información (finalizador de SplitMix64).
fn mezclar(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

impl Azar {
    /// Reúne la semilla. `firmware` sirve para pedir bytes a EFI_RNG si existe.
    pub fn reunir(firmware: &Firmware) -> Azar {
        let mut acumulado = [0u64; 4];
        let mut fuentes = Fuentes::default();

        if cpu::tiene_rdseed() {
            for palabra in acumulado.iter_mut() {
                if let Some(v) = cpu::rdseed() {
                    *palabra ^= v;
                    fuentes.rdseed = true;
                }
            }
        }
        acumulado[0] ^= cpu::leer_tsc();

        if cpu::tiene_rdrand() {
            for palabra in acumulado.iter_mut() {
                if let Some(v) = cpu::rdrand() {
                    *palabra ^= v;
                    fuentes.rdrand = true;
                }
            }
        }
        acumulado[1] ^= cpu::leer_tsc();

        if let Some(bytes) = bytes_de_uefi(firmware) {
            for (i, palabra) in acumulado.iter_mut().enumerate() {
                let mut trozo = [0u8; 8];
                trozo.copy_from_slice(&bytes[i * 8..i * 8 + 8]);
                *palabra ^= u64::from_le_bytes(trozo);
            }
            fuentes.rng_uefi = true;
        }
        acumulado[2] ^= cpu::leer_tsc();

        // Variación del TSC: el tiempo que tarda en pasar un cuarto de ms mide jitter.
        for palabra in acumulado.iter_mut() {
            let antes = cpu::leer_tsc();
            let _ = firmware.esperar(10);
            let despues = cpu::leer_tsc();
            *palabra ^= despues.wrapping_sub(antes).rotate_left(17) ^ despues;
        }

        // Cuatro vueltas de mezcla cruzada.
        for _ in 0..4 {
            for i in 0..4 {
                let vecino = acumulado[(i + 1) % 4].rotate_left(23);
                acumulado[i] = mezclar(acumulado[i] ^ vecino);
            }
        }

        let mut semilla = [0u8; 32];
        for (i, palabra) in acumulado.iter().enumerate() {
            semilla[i * 8..i * 8 + 8].copy_from_slice(&palabra.to_le_bytes());
        }
        let mut estado = acumulado;
        if estado == [0; 4] {
            estado = [0x9e37_79b9_7f4a_7c15, 1, 2, 3];
        }
        Azar { semilla, estado, fuentes }
    }

    pub fn semilla(&self) -> [u8; 32] {
        self.semilla
    }

    /// Siguiente número de 64 bits (xoshiro256**).
    pub fn siguiente(&mut self) -> u64 {
        let s = &mut self.estado;
        let resultado = s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = s[1] << 17;
        s[2] ^= s[0];
        s[3] ^= s[1];
        s[1] ^= s[2];
        s[0] ^= s[3];
        s[2] ^= t;
        s[3] = s[3].rotate_left(45);
        resultado
    }

    /// Número en `0..limite` (`limite > 0`).
    pub fn por_debajo_de(&mut self, limite: u64) -> u64 {
        self.siguiente() % limite.max(1)
    }
}

/// 32 bytes del protocolo EFI_RNG, si el firmware lo ofrece.
fn bytes_de_uefi(firmware: &Firmware) -> Option<[u8; 32]> {
    let rng = firmware.localizar_protocolo(&GUID_RNG).ok()? as *mut ProtocoloRng;
    let mut bytes = [0u8; 32];
    // SEGURIDAD: `rng` es la interfaz que entregó el firmware, válida durante los
    // servicios de arranque; el algoritmo nulo pide el predeterminado y `bytes`
    // tiene los 32 bytes que se piden.
    let e = unsafe { ((*rng).obtener_numero)(rng, 0, null(), bytes.len(), bytes.as_mut_ptr()) };
    if e == EXITO { Some(bytes) } else { None }
}
