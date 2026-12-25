//! Lo que la entrada y la salida del invitado hacen con el estado del
//! anfitrión en cualquier fabricante: registros de depuración, eventos que el
//! invitado interceptó y son del anfitrión, y ventana de interrupciones.

use core::arch::asm;

/// Lee DR6 y DR7 del anfitrión.
#[inline]
pub fn leer_depuracion() -> (u64, u64) {
    let dr6: u64;
    let dr7: u64;
    // SEGURIDAD: leer registros de depuración en anillo 0 no tiene efectos.
    unsafe {
        asm!("mov {}, dr6", out(reg) dr6, options(nomem, nostack, preserves_flags));
        asm!("mov {}, dr7", out(reg) dr7, options(nomem, nostack, preserves_flags));
    }
    (dr6, dr7)
}

/// Restaura DR6 y DR7 del anfitrión (la salida apaga los puntos de DR7).
///
/// # Seguridad
/// Los valores son los que tenía esta CPU antes de entrar al invitado.
#[inline]
pub unsafe fn restaurar_depuracion(dr6: u64, dr7: u64) {
    // SEGURIDAD: valores válidos leídos de esta misma CPU.
    unsafe {
        asm!("mov dr6, {}", in(reg) dr6, options(nomem, nostack, preserves_flags));
        asm!("mov dr7, {}", in(reg) dr7, options(nomem, nostack, preserves_flags));
    }
}

/// Entrega al manejador de machine check del anfitrión una #MC que ocurrió en
/// el invitado (la salida la intercepta y no se vuelve a entregar sola).
///
/// # Seguridad
/// Estado del anfitrión completo (GS, TR, IDT) y, en AMD, GIF encendido.
#[inline]
pub unsafe fn entregar_machine_check() {
    // SEGURIDAD: `int 18` entra por la puerta del vector 18 (pila IST3), igual
    // que una #MC del hardware desde el núcleo, sin código de error.
    unsafe { asm!("int 18") };
}

/// Entrega al manejador del anfitrión una NMI que sacó al invitado (en Intel
/// la salida la consume; el `iretq` del manejador termina su bloqueo).
///
/// # Seguridad
/// Estado del anfitrión completo (GS, TR, IDT) e IF = 0.
#[inline]
pub unsafe fn entregar_nmi() {
    // SEGURIDAD: `int 2` entra por la puerta del vector 2, igual que una NMI
    // del hardware desde el núcleo, sin código de error.
    unsafe { asm!("int 2") };
}

/// Abre IF durante una instrucción: se atienden las interrupciones del
/// anfitrión que quedaron pendientes al salir del invitado.
#[inline(always)]
pub fn atender_interrupciones() {
    // SEGURIDAD: el estado del anfitrión está completo (GS, TR, IDT, MSR,
    // XCR0) y sus eventos no están retenidos; `sti` abre IF después de la
    // instrucción siguiente, así que el `nop` es la ventana. Los manejadores
    // no tocan el estado vectorial.
    unsafe { asm!("sti", "nop", "cli") };
}
