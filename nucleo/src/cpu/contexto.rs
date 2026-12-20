//! Cambio de contexto del núcleo entre hilos.
//!
//! Un hilo dormido en el núcleo se reduce a su `rsp`: en su pila quedan los
//! registros que la convención de llamada obliga a conservar (rbx, rbp,
//! r12–r15) y RFLAGS, más la dirección de retorno de `cambiar`. Los demás
//! registros ya los dio por perdidos el compilador al llamar a `cambiar`.
//! El estado vectorial y las bases FS/GS de usuario no son de este nivel: los
//! guarda `tareas` (el núcleo no usa SSE).
//!
//! Disposición de la pila de un hilo dormido, desde `rsp` hacia arriba:
//! r15, r14, r13, r12, rbx, rbp, rflags, dirección de retorno.
//!
//! Con pila sombra del núcleo (`cpu::pila_sombra`, I-022), un hilo dormido
//! guarda además `ssp`: la dirección de un testigo de restauración en su pila
//! sombra, justo debajo de la entrada con la dirección de retorno de
//! `cambiar`. `cambiar` deja ese testigo con `SAVEPREVSSP` y pasa a la pila
//! sombra del otro hilo con `RSTORSSP`. Un hilo nuevo nace con la dirección
//! de `inicio_hilo` y un testigo de restauración debajo del testigo del
//! supervisor (`pila_sombra::preparar_hilo`).

use core::arch::naked_asm;
use core::ptr;

use super::percpu::DESPL_PILA_SOMBRA;
use super::registros::msr;

/// `rsp` (y `ssp`, con pila sombra) guardados de un hilo dormido en el
/// núcleo. El ensamblador usa los desplazamientos 0 y 8.
#[repr(C)]
#[derive(Debug, Default)]
pub struct ContextoNucleo {
    pub rsp: u64,
    /// Testigo de restauración en la pila sombra del hilo (0 sin pila sombra).
    pub ssp: u64,
}

const _: () = {
    assert!(core::mem::offset_of!(ContextoNucleo, rsp) == 0);
    assert!(core::mem::offset_of!(ContextoNucleo, ssp) == 8);
};

/// RFLAGS con que arranca un hilo nuevo: solo el bit reservado 1. Las
/// interrupciones empiezan apagadas, igual que las deja el planificador al
/// cambiar de hilo; la entrada del hilo las habilita cuando corresponde.
const RFLAGS_INICIALES: u64 = super::registros::rflags::RESERVADO_1;

impl ContextoNucleo {
    /// Contexto de un hilo que todavía no corrió: al cambiar a él empieza en
    /// `entrada(argumento)` sobre la pila que termina en `tope_pila`.
    ///
    /// `token_sombra` es el testigo del supervisor de la pila sombra de esa
    /// pila (`PilaNucleo::token_sombra`), si tiene.
    ///
    /// # Seguridad
    /// `tope_pila` es el tope de una pila del núcleo mapeada y escribible, de
    /// al menos 128 bytes, que nadie más usa (ni su pila sombra).
    pub unsafe fn nuevo(
        tope_pila: u64,
        token_sombra: Option<u64>,
        entrada: extern "C" fn(usize) -> !,
        argumento: usize,
    ) -> ContextoNucleo {
        // Tras `ret` a `inicio_hilo`, rsp queda alineado a 16 y 16 bytes en
        // cero por encima (marco final para recorrer la pila).
        let alineado = tope_pila & !0xF;
        let rsp_tras_retorno = alineado - 16;
        let valores: [u64; 8] = [
            0,                          // r15
            0,                          // r14
            entrada as usize as u64,    // r13
            argumento as u64,           // r12
            0,                          // rbx
            0,                          // rbp
            RFLAGS_INICIALES,           // rflags
            inicio_hilo as *const () as u64, // retorno de `cambiar`
        ];
        let rsp = rsp_tras_retorno - (valores.len() as u64) * 8;
        // SEGURIDAD: la pila es escribible y propia (lo exige la función); se
        // escriben 16 + 64 bytes por debajo del tope alineado.
        unsafe {
            ptr::write_bytes(rsp_tras_retorno as *mut u8, 0, 16);
            ptr::copy_nonoverlapping(valores.as_ptr(), rsp as *mut u64, valores.len());
        }
        // SEGURIDAD: la pila sombra es de esta misma pila, que nadie usa.
        let ssp = match token_sombra {
            Some(token) => unsafe { super::pila_sombra::preparar_hilo(token, inicio_hilo as *const () as u64) },
            None => 0,
        };
        ContextoNucleo { rsp, ssp }
    }
}

/// Guarda el contexto actual en `de` y continúa el de `a`. Vuelve cuando otro
/// hilo cambie de nuevo a `de`.
///
/// # Seguridad
/// - `de` es escribible; `a` tiene un contexto válido (guardado por `cambiar`
///   o creado por `ContextoNucleo::nuevo`) de un hilo que no está corriendo.
/// - La pila de `a` está mapeada en el espacio de direcciones actual.
/// - Quien llama mantiene las demás invariantes del planificador (pila del
///   núcleo del TSS, hilo actual, interrupciones apagadas durante el cambio).
#[unsafe(naked)]
pub unsafe extern "C" fn cambiar(de: *mut ContextoNucleo, a: *const ContextoNucleo) {
    naked_asm!(
        "pushfq",
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov [rdi], rsp",
        // Pila sombra: RSTORSSP pasa a la del otro hilo (su testigo de
        // restauración) y SAVEPREVSSP deja uno en esta, debajo de la entrada
        // con la dirección de retorno de `cambiar`.
        "cmp byte ptr gs:[{sombra}], 0",
        "je 2f",
        "xor eax, eax",
        "rdsspq rax",
        "mov rcx, [rsi + 8]",
        "rstorssp [rcx]",
        "saveprevssp",
        "sub rax, 8",
        "mov [rdi + 8], rax",
        "2:",
        "mov rsp, [rsi]",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "popfq",
        "ret",
        sombra = const DESPL_PILA_SOMBRA,
    )
}

/// Primer cambio de cada CPU: abandona el contexto de arranque y continúa el
/// de `a`. Si la pila sombra del núcleo está elegida, la enciende aquí
/// (S_CET.SH_STK_EN) y entra en la pila sombra de `a` con `RSTORSSP`; el
/// testigo de «SSP anterior» que deja (el contexto de arranque no tiene pila
/// sombra) se saca con `INCSSPQ`.
///
/// # Seguridad
/// Como `cambiar`; además CR4.CET y `PL0_SSP` ya están puestos (si hay pila
/// sombra), las interrupciones apagadas y nada del contexto actual debe
/// sobrevivir.
#[unsafe(naked)]
pub unsafe extern "C" fn cambiar_primero(a: *const ContextoNucleo) -> ! {
    naked_asm!(
        "cmp byte ptr [rip + {elegida}], 0",
        "je 2f",
        "mov ecx, {s_cet}",
        "mov eax, 1",
        "xor edx, edx",
        "wrmsr",
        "mov byte ptr gs:[{sombra}], 1",
        "mov rcx, [rdi + 8]",
        "rstorssp [rcx]",
        "mov eax, 1",
        "incsspq rax",
        "2:",
        "mov rsp, [rdi]",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "popfq",
        "ret",
        elegida = sym super::pila_sombra::NUCLEO_ELEGIDA,
        s_cet = const msr::S_CET,
        sombra = const DESPL_PILA_SOMBRA,
    )
}

/// Primera instrucción de un hilo nuevo: llama a `entrada(argumento)`, que
/// llegan en r13 y r12. `entrada` no vuelve; si volviera, `ud2` lo hace visible.
#[unsafe(naked)]
unsafe extern "C" fn inicio_hilo() -> ! {
    naked_asm!("mov rdi, r12", "xor ebp, ebp", "call r13", "ud2")
}
