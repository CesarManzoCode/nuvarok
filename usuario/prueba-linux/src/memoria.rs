//! `brk`, `mmap` y lo que pasa al tocar fuera de lo mapeado.

use core::arch::global_asm;
use core::sync::atomic::{AtomicI32, AtomicU64, Ordering};

use crate::senal::{self, Contexto, Info, RIP};
use crate::sis::{self, Espera, R, n};
use crate::{decir, exigir, mal};

pub const PAGINA: u64 = 4096;
const P_LEER: u64 = 1;
const P_ESCRIBIR: u64 = 2;
const MAP_PRIVADO: u64 = 2;
pub const MAP_COMPARTIDO: u64 = 1;
const MAP_FIJO: u64 = 0x10;
const MAP_ANONIMO: u64 = 0x20;
const MAP_SIN_PISAR: u64 = 0x10_0000;

pub const SEGV_SIN_MAPA: i32 = 1;
pub const SEGV_ACCESO: i32 = 2;

pub fn mapear(direccion: u64, largo: u64, permisos: u64, banderas: u64, fd: i64) -> sis::S {
    sis::ll(n::MMAP, [direccion, largo, permisos, banderas, fd as u64, 0])
}

pub fn anonima(largo: u64) -> R<u64> {
    mapear(0, largo, P_LEER | P_ESCRIBIR, MAP_PRIVADO | MAP_ANONIMO, -1).en("mmap anónimo")
}

// La única instrucción que puede fallar de cada una está marcada: el manejador
// la cambia por su reparo, que devuelve -1.
global_asm!(
    ".globl __leer_byte, __leer_falla, __leer_reparo",
    "__leer_byte:",
    "__leer_falla:",
    "movzx eax, byte ptr [rdi]",
    "ret",
    "__leer_reparo:",
    "mov eax, -1",
    "ret",
    ".globl __escribir_byte, __escribir_falla, __escribir_reparo",
    "__escribir_byte:",
    "__escribir_falla:",
    "mov byte ptr [rdi], sil",
    "xor eax, eax",
    "ret",
    "__escribir_reparo:",
    "mov eax, -1",
    "ret",
);

unsafe extern "C" {
    fn __leer_byte(direccion: u64) -> i32;
    fn __leer_falla();
    fn __leer_reparo();
    fn __escribir_byte(direccion: u64, valor: u8) -> i32;
    fn __escribir_falla();
    fn __escribir_reparo();
}

static CODIGO: AtomicI32 = AtomicI32::new(0);
static DIRECCION: AtomicU64 = AtomicU64::new(0);

extern "C" fn fallo(_s: i32, info: *const Info, contexto: *mut Contexto) {
    // SEGURIDAD: el núcleo da los dos válidos mientras corre el manejador.
    let (info, c) = unsafe { (&*info, &mut *contexto) };
    CODIGO.store(info.codigo, Ordering::SeqCst);
    DIRECCION.store(info.dato, Ordering::SeqCst);
    let rip = c.registros[RIP];
    if rip == __leer_falla as *const () as u64 {
        c.registros[RIP] = __leer_reparo as *const () as u64;
    } else if rip == __escribir_falla as *const () as u64 {
        c.registros[RIP] = __escribir_reparo as *const () as u64;
    } else {
        decir!("SIGSEGV inesperado en {:#x} al tocar {:#x} (código {})", rip, info.dato, info.codigo);
        sis::salir(1);
    }
}

pub fn atender_fallos() -> R {
    senal::atender(senal::SEGV, fallo, 0)
}

/// Lee un byte que tiene que estar.
pub fn byte(direccion: u64) -> R<u8> {
    // SEGURIDAD: si no se puede leer, el manejador lo convierte en -1.
    let v = unsafe { __leer_byte(direccion) };
    exigir!(v >= 0, "leer {:#x}: se esperaba poder y dio SIGSEGV (código {})", direccion, CODIGO.load(Ordering::SeqCst));
    Ok(v as u8)
}

pub fn poner(direccion: u64, valor: u8) -> R {
    // SEGURIDAD: si no se puede escribir, el manejador lo convierte en -1.
    let v = unsafe { __escribir_byte(direccion, valor) };
    exigir!(v == 0, "escribir {:#x}: se esperaba poder y dio SIGSEGV (código {})", direccion, CODIGO.load(Ordering::SeqCst));
    Ok(())
}

fn comprobar_fallo(v: i32, direccion: u64, codigo: i32, que: &str) -> R {
    exigir!(v == -1, "{}: se esperaba SIGSEGV en {:#x} y se pudo", que, direccion);
    let (c, d) = (CODIGO.load(Ordering::SeqCst), DIRECCION.load(Ordering::SeqCst));
    exigir!(c == codigo && d == direccion, "{}: SIGSEGV con código {} en {:#x}; se esperaba {} en {:#x}", que, c, d, codigo, direccion);
    Ok(())
}

fn debe_fallar_al_leer(direccion: u64, codigo: i32, que: &str) -> R {
    CODIGO.store(0, Ordering::SeqCst);
    // SEGURIDAD: se espera el fallo, que el manejador convierte en -1.
    comprobar_fallo(unsafe { __leer_byte(direccion) }, direccion, codigo, que)
}

pub fn debe_fallar_al_escribir(direccion: u64, codigo: i32, que: &str) -> R {
    CODIGO.store(0, Ordering::SeqCst);
    // SEGURIDAD: se espera el fallo; si no lo hay se pisa un byte de la prueba,
    // que termina enseguida.
    comprobar_fallo(unsafe { __escribir_byte(direccion, 0) }, direccion, codigo, que)
}

pub fn memoria() -> R {
    atender_fallos()?;
    decir!("paso: brk");
    let base = sis::ll1(n::BRK, 0).en("brk(0)")?;
    let tope = sis::ll1(n::BRK, base + 64 * 1024).en("brk para crecer 64 KiB")?;
    exigir!(tope == base + 64 * 1024, "brk: se esperaba {:#x} y dio {:#x}", base + 64 * 1024, tope);
    exigir!(byte(base + 100)? == 0, "brk: la memoria nueva no está en cero");
    poner(base + 65535, 9)?;
    exigir!(byte(base + 65535)? == 9, "brk: no se conservó lo escrito");
    let vuelta = sis::ll1(n::BRK, base).en("brk para devolver")?;
    exigir!(vuelta == base, "brk: al devolver se esperaba {:#x} y dio {:#x}", base, vuelta);

    decir!("paso: mmap, mprotect y munmap");
    let p = anonima(4 * PAGINA)?;
    exigir!(byte(p)? == 0 && byte(p + 4 * PAGINA - 1)? == 0, "mmap anónimo: no vino en cero");
    poner(p, 1)?;
    poner(p + PAGINA, 2)?;
    sis::ll3(n::MPROTECT, p, PAGINA, P_LEER).en("mprotect a solo lectura")?;
    exigir!(byte(p)? == 1, "mprotect: se perdió el contenido");
    debe_fallar_al_escribir(p, SEGV_ACCESO, "escribir en una página de solo lectura")?;
    sis::ll3(n::MPROTECT, p, PAGINA, 0).en("mprotect sin permisos")?;
    debe_fallar_al_leer(p, SEGV_ACCESO, "leer una página sin permisos")?;
    sis::ll3(n::MPROTECT, p, PAGINA, P_LEER | P_ESCRIBIR).en("mprotect de vuelta")?;
    exigir!(byte(p)? == 1, "mprotect de vuelta: se perdió el contenido");

    sis::ll2(n::MUNMAP, p + 3 * PAGINA, PAGINA).en("munmap de una página")?;
    debe_fallar_al_leer(p + 3 * PAGINA + 5, SEGV_SIN_MAPA, "leer lo desmapeado")?;
    exigir!(byte(p + PAGINA)? == 2, "munmap de una página tocó a sus vecinas");

    decir!("paso: MAP_FIXED");
    let q = mapear(p, PAGINA, P_LEER | P_ESCRIBIR, MAP_PRIVADO | MAP_ANONIMO | MAP_FIJO, -1).en("mmap con MAP_FIXED encima")?;
    exigir!(q == p && byte(p)? == 0 && byte(p + PAGINA)? == 2, "MAP_FIXED: se esperaba una página nueva en {:#x} y dio {:#x}", p, q);
    mapear(p, PAGINA, P_LEER, MAP_PRIVADO | MAP_ANONIMO | MAP_SIN_PISAR, -1).da(sis::EEXIST, "MAP_FIXED_NOREPLACE encima")?;

    decir!("paso: mremap y madvise");
    let m = anonima(PAGINA)?;
    poner(m + 7, 77)?;
    let g = sis::ll4(n::MREMAP, m, PAGINA, 16 * PAGINA, 1).en("mremap para crecer")?;
    exigir!(byte(g + 7)? == 77 && byte(g + 15 * PAGINA)? == 0, "mremap: no conservó el contenido o lo nuevo no es cero");
    sis::ll3(n::MADVISE, g, PAGINA, 4).en("madvise(DONTNEED)")?;
    exigir!(byte(g + 7)? == 0, "madvise(DONTNEED) de memoria anónima: se esperaba cero");

    mapear(0, 0, P_LEER, MAP_PRIVADO | MAP_ANONIMO, -1).da(sis::EINVAL, "mmap de 0 bytes")?;
    mapear(0, PAGINA, P_LEER, MAP_PRIVADO, 999).da(sis::EBADF, "mmap de un descriptor que no está")?;
    sis::ll2(n::MUNMAP, p + 1, PAGINA).da(sis::EINVAL, "munmap sin alinear")?;
    debe_fallar_al_leer(8, SEGV_SIN_MAPA, "leer la dirección 8")?;
    if sis::ll2(n::MUNMAP, g, 16 * PAGINA).is_err() {
        mal!("no se pudo desmapear lo de mremap");
    }
    Ok(())
}
