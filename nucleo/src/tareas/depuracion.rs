//! Registros de depuración de los hilos (DR0–DR3, DR6, DR7).
//!
//! Un hilo con registros de depuración (`HiloEscribirEstado` con
//! `ESTADO_DEPURACION`) los tiene cargados solo mientras corre en usuario:
//! se cargan en la última parte de la vuelta a usuario y DR7 se apaga en
//! cada entrada al núcleo, así el núcleo nunca se detiene en los puntos de
//! un programa (ni al copiar memoria de usuario).
//!
//! Se aceptan solo puntos locales (L0–L3) sobre direcciones de usuario, con
//! tipo y largo válidos; nunca GD ni los habilitados globales.

use core::arch::asm;

use comun::arranque::disposicion::USUARIO_FIN;
use comun::llamadas::{Error, RegistrosDepuracion};

/// Bits de DR7 que un programa puede poner: L0–L3 y los campos R/W y LEN.
const DR7_PERMITIDOS: u64 = 0b0101_0101 | 0xFFFF_0000;
/// Bit reservado de DR7 que vale 1.
const DR7_RESERVADO_1: u64 = 1 << 10;
/// Bits de DR6 que un programa puede leer y escribir.
const DR6_PERMITIDOS: u64 = 0b1111 | (1 << 13) | (1 << 14) | (1 << 15) | (1 << 16);
/// Valor de DR6 sin nada pendiente.
const DR6_REPOSO: u64 = 0xFFFF_0FF0;

/// Comprueba registros pedidos por un programa y los deja en su forma
/// canónica.
pub fn validar(r: &RegistrosDepuracion) -> Result<RegistrosDepuracion, Error> {
    if r.dr7 & !(DR7_PERMITIDOS | DR7_RESERVADO_1) != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let direcciones = [r.dr0, r.dr1, r.dr2, r.dr3];
    for (i, &dir) in direcciones.iter().enumerate() {
        let habilitado = r.dr7 & (1 << (i * 2)) != 0;
        if !habilitado {
            continue;
        }
        if dir >= USUARIO_FIN {
            return Err(Error::DireccionInvalida);
        }
        let campo = (r.dr7 >> (16 + i * 4)) & 0xF;
        let tipo = campo & 0b11;
        let largo = campo >> 2;
        // Tipo 2 (E/S) no se admite; ejecución exige largo 1.
        if tipo == 0b10 || (tipo == 0b00 && largo != 0) {
            return Err(Error::ArgumentoInvalido);
        }
        let bytes: u64 = match largo {
            0 => 1,
            1 => 2,
            2 => 8,
            _ => 4,
        };
        if dir % bytes != 0 || dir + bytes > USUARIO_FIN {
            return Err(Error::ArgumentoInvalido);
        }
    }
    Ok(RegistrosDepuracion {
        dr0: r.dr0,
        dr1: r.dr1,
        dr2: r.dr2,
        dr3: r.dr3,
        dr6: DR6_REPOSO | (r.dr6 & DR6_PERMITIDOS),
        dr7: (r.dr7 & DR7_PERMITIDOS) | DR7_RESERVADO_1,
    })
}

/// Carga los registros de un hilo (interrupciones apagadas, justo antes de
/// volver a usuario).
pub(super) fn cargar(r: &RegistrosDepuracion) {
    // SEGURIDAD: valores validados por `validar` (direcciones de usuario,
    // solo bits locales permitidos); escribir registros de depuración no
    // toca memoria ni la pila.
    unsafe {
        asm!("mov dr7, {}", in(reg) 0u64, options(nomem, nostack, preserves_flags));
        asm!("mov dr0, {}", in(reg) r.dr0, options(nomem, nostack, preserves_flags));
        asm!("mov dr1, {}", in(reg) r.dr1, options(nomem, nostack, preserves_flags));
        asm!("mov dr2, {}", in(reg) r.dr2, options(nomem, nostack, preserves_flags));
        asm!("mov dr3, {}", in(reg) r.dr3, options(nomem, nostack, preserves_flags));
        asm!("mov dr6, {}", in(reg) r.dr6, options(nomem, nostack, preserves_flags));
        asm!("mov dr7, {}", in(reg) r.dr7, options(nomem, nostack, preserves_flags));
    }
}

/// Apaga los puntos de depuración (al entrar al núcleo).
pub(super) fn apagar() {
    // SEGURIDAD: DR7 = 0 deshabilita todos los puntos; no toca memoria.
    unsafe { asm!("mov dr7, {}", in(reg) 0u64, options(nomem, nostack, preserves_flags)) };
}

/// DR6 actual (para quien atiende la excepción de depuración).
pub fn leer_dr6() -> u64 {
    let valor: u64;
    // SEGURIDAD: leer DR6 no tiene efectos.
    unsafe { asm!("mov {}, dr6", out(reg) valor, options(nomem, nostack, preserves_flags)) };
    valor
}
