//! Tocar la memoria del programa sin confiar en sus direcciones. Cada rutina
//! está en un rango de reparo: un fallo que el núcleo no resuelve sale con
//! cuánto faltaba. Entonces se le pregunta a `memoria`, como si el fallo fuera
//! del programa (crecer la pila, copiar al escribir, alternar W y X), y se
//! sigue donde quedó.

use alloc::sync::Arc;
use core::arch::global_asm;
use core::cell::RefCell;

use biblioteca as nv;
use nv::hilo::Local;

use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::memoria::fallos;
use crate::usuario;

global_asm!(
    ".pushsection .text.nv_linux_copia, \"ax\"",
    ".balign 16",
    // (rdi destino, rsi origen, rdx largo) -> rax = lo que faltó.
    "nv_linux_copiar:",
    "mov rcx, rdx",
    "nv_linux_copiar_a:",
    "rep movsb",
    "nv_linux_copiar_b:",
    "xor eax, eax",
    "ret",
    // Un `rep` puede parar antes del primer byte malo: el resto, de uno en uno.
    "nv_linux_copiar_c:",
    "test rcx, rcx",
    "jz nv_linux_copiar_b",
    "nv_linux_copiar_d:",
    "mov al, [rsi]",
    "mov [rdi], al",
    "nv_linux_copiar_e:",
    "inc rsi",
    "inc rdi",
    "dec rcx",
    "jnz nv_linux_copiar_d",
    "jmp nv_linux_copiar_b",
    "nv_linux_copiar_f:",
    "mov rax, rcx",
    "ret",
    ".balign 16",
    // (rdi) -> rax = valor, rdx = 1 si falló.
    "nv_linux_leer32:",
    "nv_linux_leer32_a:",
    "mov eax, [rdi]",
    "nv_linux_leer32_b:",
    "xor edx, edx",
    "ret",
    ".balign 16",
    // (rdi, esi esperado, edx nuevo) -> rax = lo que había, rdx = 1 si falló.
    "nv_linux_cambiar32:",
    "mov eax, esi",
    "nv_linux_cambiar32_a:",
    "lock cmpxchg [rdi], edx",
    "nv_linux_cambiar32_b:",
    "xor edx, edx",
    "ret",
    "nv_linux_atomica_fallo:",
    "mov edx, 1",
    "ret",
    ".popsection",
);

#[repr(C)]
struct Atomica {
    valor: u64,
    fallo: u64,
}

unsafe extern "C" {
    fn nv_linux_copiar(destino: *mut u8, origen: *const u8, largo: usize) -> usize;
    fn nv_linux_copiar_a();
    fn nv_linux_copiar_b();
    fn nv_linux_copiar_c();
    fn nv_linux_copiar_d();
    fn nv_linux_copiar_e();
    fn nv_linux_copiar_f();
    fn nv_linux_leer32(direccion: u64) -> Atomica;
    fn nv_linux_leer32_a();
    fn nv_linux_leer32_b();
    fn nv_linux_cambiar32(direccion: u64, esperado: u32, nuevo: u32) -> Atomica;
    fn nv_linux_cambiar32_a();
    fn nv_linux_cambiar32_b();
    fn nv_linux_atomica_fallo();
}

/// Registra el reparo de estas rutinas en el proceso del núcleo actual.
pub fn registrar_reparo() -> Result<(), nv::Error> {
    let rangos: [(unsafe extern "C" fn(), unsafe extern "C" fn(), unsafe extern "C" fn()); 4] = [
        (nv_linux_copiar_a, nv_linux_copiar_b, nv_linux_copiar_c),
        (nv_linux_copiar_d, nv_linux_copiar_e, nv_linux_copiar_f),
        (nv_linux_leer32_a, nv_linux_leer32_b, nv_linux_atomica_fallo),
        (nv_linux_cambiar32_a, nv_linux_cambiar32_b, nv_linux_atomica_fallo),
    ];
    for (inicio, fin, reparo) in rangos {
        // SEGURIDAD: las etiquetas son de las rutinas de arriba; cada reparo
        // solo usa `rcx`, que el fallo conserva, y vuelve con la misma pila.
        unsafe { nv::llamada::rango_reparo(inicio as usize as u64, fin as usize as u64, reparo as usize as u64)? };
    }
    Ok(())
}

/// El hilo de Linux que corre este hilo del núcleo.
static ACTUAL: Local<RefCell<Option<Arc<Hilo>>>> = Local::new(|| RefCell::new(None));

/// Fija de quién es la memoria que tocan las copias de este hilo del núcleo.
pub fn fijar_actual(h: Option<Arc<Hilo>>) {
    let viejo = ACTUAL.con(|a| a.replace(h));
    drop(viejo);
}

/// Este hilo del núcleo corre un programa de Linux: su proceso no es el primero
/// de la personalidad. Sin candados: la usa el final de un pánico.
pub fn es_de_programa() -> bool {
    ACTUAL.con(|a| a.try_borrow().is_ok_and(|h| h.is_some()))
}

/// Veces que una misma dirección se resuelve antes de darla por mala: con una
/// página que alterna, otro hilo puede volver a cambiarla.
const INTENTOS: u32 = 64;

/// El programa podría tocar `dir`: ya se puede repetir.
fn resolver(dir: u64, escribir: bool) -> bool {
    let Some(h) = ACTUAL.con(|a| a.borrow().clone()) else {
        return false;
    };
    usuario::tramo(dir).is_some() && fallos::propio(&h, dir, escribir)
}

/// Copia `largo` bytes y devuelve cuántos pudo antes de un fallo.
///
/// # Seguridad
/// El lado que es de la personalidad es válido para `largo` bytes; el otro
/// está en la zona del programa.
pub unsafe fn copiar(destino: *mut u8, origen: *const u8, largo: usize) -> usize {
    let mut hechos = 0;
    let mut intentos = 0;
    let escribe = usuario::tramo(destino as u64).is_some();
    while hechos < largo {
        // SEGURIDAD: contrato de la función; `hechos < largo`.
        let faltan = unsafe { nv_linux_copiar(destino.wrapping_add(hechos), origen.wrapping_add(hechos), largo - hechos) };
        let nuevos = largo - hechos - faltan;
        hechos += nuevos;
        if faltan == 0 {
            break;
        }
        intentos = if nuevos == 0 { intentos + 1 } else { 0 };
        let programa = if escribe { destino as u64 } else { origen as u64 };
        if intentos > INTENTOS || !resolver(programa.wrapping_add(hechos as u64), escribe) {
            break;
        }
    }
    hechos
}

fn atomica(dir: u64, escribe: bool, f: impl Fn() -> Atomica) -> Res<u32> {
    if dir % 4 != 0 {
        return Err(Errno::EINVAL);
    }
    usuario::comprobar(dir, 4)?;
    for _ in 0..INTENTOS {
        let r = f();
        if r.fallo == 0 {
            return Ok(r.valor as u32);
        }
        if !resolver(dir, escribe) {
            break;
        }
    }
    Err(Errno::EFAULT)
}

/// Lee una palabra alineada del programa, de una vez.
pub fn leer32(dir: u64) -> Res<u32> {
    // SEGURIDAD: `atomica` comprobó que está en la zona del programa; un fallo
    // sale por el reparo.
    atomica(dir, false, || unsafe { nv_linux_leer32(dir) })
}

/// Si en `dir` está `esperado`, pone `nuevo`. Devuelve lo que había.
pub fn cambiar32(dir: u64, esperado: u32, nuevo: u32) -> Res<u32> {
    // SEGURIDAD: igual que en `leer32`.
    atomica(dir, true, || unsafe { nv_linux_cambiar32(dir, esperado, nuevo) })
}

/// Cambia la palabra por `f(lo que había)` y devuelve lo que había. `None` de
/// `f`: no se cambia.
pub fn actualizar32(dir: u64, mut f: impl FnMut(u32) -> Option<u32>) -> Res<u32> {
    let mut actual = leer32(dir)?;
    while let Some(nuevo) = f(actual) {
        let habia = cambiar32(dir, actual, nuevo)?;
        if habia == actual {
            break;
        }
        actual = habia;
    }
    Ok(actual)
}
