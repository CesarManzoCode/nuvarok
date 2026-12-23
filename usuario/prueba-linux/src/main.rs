//! Las pruebas de la personalidad de Linux vistas desde dentro: un programa de
//! Linux x86_64 sin biblioteca de C. `argv[1]` elige la prueba; escribe «bien»
//! y sale con 0, o lo que esperaba y lo que pasó y sale con 1. Ninguna espera
//! queda sin plazo. Las corre `inicio` (sección «linux»).

#![no_std]
#![no_main]

mod archivos;
mod arranque;
mod eventos;
mod hijos;
mod hilos;
mod memoria;
mod procesos;
mod seguridad;
mod senal;
mod senales;
mod sis;
mod sockets;
mod terminal;

use core::arch::global_asm;

use sis::R;

// El programa independiente de su posición se reubica a sí mismo antes de
// correr una sola instrucción de Rust (solo hay `R_X86_64_RELATIVE`).
global_asm!(
    ".globl _start",
    "_start:",
    "xor ebp, ebp",
    "mov rbx, rsp",
    "lea rsi, [rip + __rela_inicio]",
    "lea rdi, [rip + __rela_fin]",
    "lea rdx, [rip + __imagen]",
    "2:",
    "cmp rsi, rdi",
    "jae 4f",
    "cmp dword ptr [rsi + 8], 8",
    "jne 3f",
    "mov rax, [rsi]",
    "mov rcx, [rsi + 16]",
    "add rcx, rdx",
    "mov [rdx + rax], rcx",
    "3:",
    "add rsi, 24",
    "jmp 2b",
    "4:",
    "mov rdi, rbx",
    "and rsp, -16",
    "call principal",
    "ud2",
);

unsafe extern "C" {
    pub fn _start();
}

/// Lo que el núcleo dejó en la pila al arrancar.
#[derive(Clone, Copy)]
pub struct Arranque {
    pila: *const u64,
}

impl Arranque {
    pub fn pila(&self) -> u64 {
        self.pila as u64
    }

    fn palabra(&self, i: usize) -> u64 {
        // SEGURIDAD: se lee la pila inicial hasta sus terminadores.
        unsafe { *self.pila.add(i) }
    }

    pub fn cuantos(&self) -> usize {
        self.palabra(0) as usize
    }

    pub fn argumento(&self, i: usize) -> Option<&'static [u8]> {
        (i < self.cuantos()).then(|| cadena(self.palabra(1 + i)))
    }

    pub fn variables(&self) -> impl Iterator<Item = &'static [u8]> + '_ {
        (self.cuantos() + 2..).map(|i| self.palabra(i)).take_while(|p| *p != 0).map(cadena)
    }

    pub fn auxiliar(&self, clave: u64) -> Option<u64> {
        let mut i = self.cuantos() + 2 + self.variables().count() + 1;
        while self.palabra(i) != 0 {
            if self.palabra(i) == clave {
                return Some(self.palabra(i + 1));
            }
            i += 2;
        }
        None
    }
}

/// La cadena terminada en cero que empieza en `p`.
pub fn cadena(p: u64) -> &'static [u8] {
    let p = p as *const u8;
    let mut n = 0;
    // SEGURIDAD: `p` es una cadena que puso el núcleo, con su cero final, y
    // vive mientras el proceso.
    unsafe {
        while *p.add(n) != 0 {
            n += 1;
        }
        core::slice::from_raw_parts(p, n)
    }
}

#[unsafe(no_mangle)]
extern "C" fn principal(pila: *const u64) -> ! {
    let a = Arranque { pila };
    let prueba = a.argumento(1).unwrap_or(b"");
    let hecho: R = match prueba {
        b"basicas" => arranque::basicas(),
        b"arranque" => arranque::arranque(&a),
        b"carga" => arranque::carga(&a),
        b"guion" => arranque::guion(&a),
        b"eco" => procesos::eco(&a),
        b"memoria" => memoria::memoria(),
        b"senales" => senales::senales(),
        b"procesos" => procesos::procesos(),
        b"grupos" => procesos::grupos(),
        b"hilos" => hilos::hilos(),
        b"eventos" => eventos::eventos(),
        b"pty" => terminal::pty(),
        b"sockets" => sockets::sockets(),
        b"archivos" => archivos::archivos(),
        b"proc" => archivos::proc(&a),
        b"seguridad" => seguridad::seguridad(),
        _ => {
            decir!("no hay ninguna prueba llamada «{}»", sis::texto(prueba));
            Err(sis::Mal)
        }
    };
    if hecho.is_ok() {
        decir!("bien");
    }
    sis::salir(if hecho.is_ok() { 0 } else { 1 })
}

#[panic_handler]
fn panico(p: &core::panic::PanicInfo<'_>) -> ! {
    decir!("pánico: {}", p);
    sis::salir(101)
}
