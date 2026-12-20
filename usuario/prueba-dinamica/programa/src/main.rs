//! `prueba-dinamica`: programa enlazado dinámicamente contra `libprueba.so`
//! que comprueba, desde adentro, lo que hizo el cargador dinámico.
//!
//! Lo arranca `inicio` con `cargador_dinamico::lanzar` y un canal con
//! `papel::CANAL` («informe»). Por ese canal manda un mensaje de texto por
//! comprobación (`bien|nombre|detalle` o `FALLO|nombre|detalle`) y, después
//! de volver `principal`, sus finalizadores y los de la biblioteca anotan
//! `fin programa` y `fin biblioteca`, en ese orden. El código de salida es la
//! cantidad de comprobaciones que fallaron. Declaración:
//! `docs/declaraciones/prueba-dinamica.md`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use core::arch::asm;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use biblioteca as nv;
use nv::interfaz::{TipoObjeto, mapeo, papel};
use nv::{Inicio, llamada};

nv::programa!(principal);

/// Valor inicial de la variable local de hilo del programa.
const TLS_PROGRAMA: u64 = 0x1111;
/// Valor inicial de la de la biblioteca (`libprueba.so`).
const TLS_BIBLIOTECA: u64 = 0x2222;
/// Eventos de los finalizadores.
const EVENTO_FIN_PROGRAMA: u64 = 1;
const EVENTO_FIN_BIBLIOTECA: u64 = 2;

unsafe extern "C" {
    // De `libprueba.so`.
    fn prueba_sumar(a: u64, b: u64) -> u64;
    fn prueba_llamar_programa(x: u64) -> u64;
    fn prueba_indirecta_local() -> u64;
    fn prueba_indirecta() -> u64;
    fn prueba_tls_ie_dir() -> *mut u64;
    fn prueba_tls_gd_dir() -> *mut u64;
    static mut PRUEBA_CONTADOR: u64;
    static mut PRUEBA_ORDEN: u64;
    static mut PRUEBA_ORDEN_BIBLIOTECA: u64;
    // Del ensamblador de abajo.
    fn sumar_por_plt(a: u64, b: u64) -> u64;
    fn prueba_tls_programa_dir() -> *mut u64;
}

core::arch::global_asm!(
    // Llamada por la PLT: el enlazador pone una entrada R_X86_64_JUMP_SLOT.
    ".section .text.sumar_por_plt,\"ax\",@progbits",
    ".globl sumar_por_plt",
    ".hidden sumar_por_plt",
    ".type sumar_por_plt, @function",
    "sumar_por_plt:",
    "jmp prueba_sumar@PLT",
    ".size sumar_por_plt, . - sumar_por_plt",
    // Variable local de hilo del programa, por local-exec: el enlazador
    // escribe su desplazamiento respecto del puntero de hilo.
    ".section .tdata,\"awT\",@progbits",
    ".p2align 3",
    "prueba_tls_programa: .quad 0x1111",
    ".section .text.prueba_tls_programa_dir,\"ax\",@progbits",
    ".globl prueba_tls_programa_dir",
    ".hidden prueba_tls_programa_dir",
    ".type prueba_tls_programa_dir, @function",
    "prueba_tls_programa_dir:",
    "movq %fs:0, %rax",
    "leaq prueba_tls_programa@TPOFF(%rax), %rax",
    "ret",
    ".size prueba_tls_programa_dir, . - prueba_tls_programa_dir",
    options(att_syntax)
);

/// Canal del informe (0 hasta que `principal` lo encuentra).
static CANAL: AtomicU32 = AtomicU32::new(0);
/// Lo que vio el iniciador del programa.
static ORDEN_PROGRAMA: AtomicU64 = AtomicU64::new(u64::MAX);
static CONTADOR_EN_INICIO: AtomicU64 = AtomicU64::new(0);

/// Un puntero que necesita reubicación: queda en RELRO.
static EN_RELRO: &u64 = &TLS_PROGRAMA;

/// La usa la biblioteca: el doble de `x`.
#[unsafe(no_mangle)]
pub extern "C" fn prueba_doble(x: u64) -> u64 {
    x.wrapping_mul(2)
}

/// La usan los finalizadores: anota un evento en el canal del informe.
#[unsafe(no_mangle)]
pub extern "C" fn prueba_anotar(evento: u64) {
    let texto: &str = match evento {
        EVENTO_FIN_PROGRAMA => "fin programa",
        EVENTO_FIN_BIBLIOTECA => "fin biblioteca",
        _ => "evento desconocido",
    };
    let canal = CANAL.load(Ordering::Acquire);
    if canal != 0 {
        let _ = llamada::canal_escribir(canal, texto.as_bytes(), &[]);
    }
}

extern "C" fn inicio_programa() {
    // SEGURIDAD: `PRUEBA_ORDEN` y `PRUEBA_CONTADOR` son `u64` alineados de
    // la biblioteca, que solo se tocan con operaciones atómicas.
    let orden = unsafe { AtomicU64::from_ptr(&raw mut PRUEBA_ORDEN) };
    ORDEN_PROGRAMA.store(orden.fetch_add(1, Ordering::Relaxed), Ordering::Relaxed);
    let contador = unsafe { AtomicU64::from_ptr(&raw mut PRUEBA_CONTADOR) };
    CONTADOR_EN_INICIO.store(contador.load(Ordering::Relaxed), Ordering::Relaxed);
}

extern "C" fn fin_programa() {
    prueba_anotar(EVENTO_FIN_PROGRAMA);
}

#[used]
#[unsafe(link_section = ".init_array")]
static INICIADOR: extern "C" fn() = inicio_programa;

#[used]
#[unsafe(link_section = ".fini_array")]
static FINALIZADOR: extern "C" fn() = fin_programa;

fn leer_atomico(p: *mut u64) -> u64 {
    // SEGURIDAD: `p` es un `u64` alineado de la biblioteca que solo se toca
    // con operaciones atómicas.
    unsafe { AtomicU64::from_ptr(p) }.load(Ordering::Relaxed)
}

fn puntero_de_hilo() -> u64 {
    let tp: u64;
    // SEGURIDAD: con TLS, `fs:[0]` es el puntero de hilo.
    unsafe { asm!("mov {}, qword ptr fs:[0]", out(reg) tp, options(nostack, readonly, preserves_flags)) };
    tp
}

struct Informe {
    canal: u32,
    fallas: i64,
}

impl Informe {
    fn anotar(&mut self, nombre: &str, bien: bool, detalle: String) {
        if !bien {
            self.fallas += 1;
        }
        let texto = format!("{}|{}|{}", if bien { "bien" } else { "FALLO" }, nombre, detalle);
        let _ = llamada::canal_escribir(self.canal, texto.as_bytes(), &[]);
    }
}

/// Lo que mira un hilo nuevo: bits encendidos por cada cosa que no cuadra.
fn mirar_tls_en_hilo(direccion_principal: u64) -> i64 {
    let mut malos = 0i64;
    // SEGURIDAD: las tres funciones devuelven direcciones del TLS del hilo
    // que llama, que la biblioteca de Nuvarok preparó con `tls_iniciar`.
    unsafe {
        let programa = prueba_tls_programa_dir();
        if *programa != TLS_PROGRAMA {
            malos |= 1;
        }
        let ie = prueba_tls_ie_dir();
        let gd = prueba_tls_gd_dir();
        if ie != gd {
            malos |= 2;
        }
        if *gd != TLS_BIBLIOTECA {
            malos |= 4;
        }
        if gd as u64 == direccion_principal {
            malos |= 8;
        }
        *gd = 0x4444;
    }
    malos
}

fn principal(mut inicio: Inicio) -> i64 {
    let Some(canal) = inicio
        .tomar_otras()
        .into_iter()
        .find(|m| m.papel == papel::CANAL && m.tipo == Some(TipoObjeto::Canal))
    else {
        nv::eprintln!("prueba-dinamica: no llegó el canal del informe (papel::CANAL)");
        return -1000;
    };
    // El canal vive todo el proceso: los finalizadores escriben en él.
    let canal = canal.manija.soltar_sin_cerrar();
    CANAL.store(canal, Ordering::Release);
    let mut informe = Informe { canal, fallas: 0 };

    informe.anotar(
        "arranque dinámico",
        nv::dinamico::presente(),
        format!(
            "base {:#x}, TLS de {} bytes alineado a {}",
            inicio.base_programa(),
            nv::dinamico::tls().0,
            nv::dinamico::tls().1
        ),
    );

    // SEGURIDAD (todo el bloque): funciones de `libprueba.so` y del
    // ensamblador de arriba con las firmas declaradas.
    let suma = unsafe { prueba_sumar(20, 22) };
    informe.anotar("función de la biblioteca (GLOB_DAT)", suma == 42, format!("prueba_sumar(20, 22) = {suma}"));
    let plt = unsafe { sumar_por_plt(40, 2) };
    informe.anotar("llamada por la PLT (JUMP_SLOT)", plt == 42, format!("prueba_sumar@PLT(40, 2) = {plt}"));
    let contador = leer_atomico(&raw mut PRUEBA_CONTADOR);
    informe.anotar("dato de la biblioteca (GLOB_DAT)", contador == 7, format!("PRUEBA_CONTADOR = {contador} (5 en el archivo, 7 tras su iniciador)"));
    let doble = unsafe { prueba_llamar_programa(21) };
    informe.anotar("la biblioteca llama al programa", doble == 42, format!("prueba_doble(21) desde la biblioteca = {doble}"));
    let local = unsafe { prueba_indirecta_local() };
    informe.anotar("función indirecta oculta (IRELATIVE)", local == 42, format!("devuelve {local}"));
    let publica = unsafe { prueba_indirecta() };
    informe.anotar("función indirecta exportada (GNU_IFUNC)", publica == 43, format!("devuelve {publica}"));

    let orden_biblioteca = leer_atomico(&raw mut PRUEBA_ORDEN_BIBLIOTECA);
    let orden_programa = ORDEN_PROGRAMA.load(Ordering::Relaxed);
    let total = leer_atomico(&raw mut PRUEBA_ORDEN);
    let contador_inicio = CONTADOR_EN_INICIO.load(Ordering::Relaxed);
    informe.anotar(
        "iniciadores en orden",
        orden_biblioteca == 0 && orden_programa == 1 && total == 2 && contador_inicio == 7,
        format!(
            "biblioteca {orden_biblioteca}, programa {orden_programa}, total {total}; el programa vio el contador en {contador_inicio}"
        ),
    );

    let tp = puntero_de_hilo();
    // SEGURIDAD: direcciones del TLS del hilo principal.
    let (programa_tls, valor_programa) = unsafe {
        let p = prueba_tls_programa_dir();
        let v = *p;
        *p = 0x5555;
        (p as u64, v)
    };
    informe.anotar(
        "TLS del programa (local-exec)",
        valor_programa == TLS_PROGRAMA && programa_tls < tp,
        format!("{valor_programa:#x} en {programa_tls:#x}, puntero de hilo {tp:#x}"),
    );
    // SEGURIDAD: igual que arriba.
    let (ie, gd, valor_biblioteca) = unsafe {
        let ie = prueba_tls_ie_dir();
        let gd = prueba_tls_gd_dir();
        let v = *gd;
        *gd = 0x3333;
        (ie as u64, gd as u64, v)
    };
    informe.anotar(
        "TLS de la biblioteca (TPOFF64 y __tls_get_addr)",
        ie == gd && valor_biblioteca == TLS_BIBLIOTECA && gd < tp,
        format!("initial-exec {ie:#x}, general-dynamic {gd:#x}, valor {valor_biblioteca:#x}"),
    );

    let hilo = nv::hilo::lanzar("tls", move || mirar_tls_en_hilo(gd));
    let (bien, detalle) = match hilo.and_then(|h| h.unir()) {
        Ok(0) => (true, String::from("el hilo nuevo ve los valores iniciales en su propio TLS")),
        Ok(malos) => (false, format!("el hilo nuevo vio mal su TLS (bits {malos:#x}: 1 programa, 2 IE≠GD, 4 valor, 8 misma dirección)")),
        Err(e) => (false, format!("hilo::lanzar o unir: {} ({:?})", e.nombre(), e)),
    };
    // SEGURIDAD: dirección del TLS del hilo principal.
    let sigue = unsafe { *prueba_tls_gd_dir() };
    informe.anotar("TLS en un hilo nuevo", bien && sigue == 0x3333, format!("{detalle}; el principal sigue en {sigue:#x}"));

    match inicio.espacio() {
        Some(espacio) => {
            let relro = core::hint::black_box(&EN_RELRO) as *const &u64 as u64;
            match espacio.consultar(relro) {
                Ok(info) => informe.anotar(
                    "RELRO de solo lectura",
                    info.permisos & mapeo::PERMISOS == mapeo::LEER,
                    format!("región {:#x}+{:#x} con permisos {:#x}", info.inicio, info.largo, info.permisos),
                ),
                Err(e) => informe.anotar("RELRO de solo lectura", false, format!("EspacioConsultar: {}", e.nombre())),
            }
            let texto = prueba_sumar as *const () as u64;
            match espacio.consultar(texto) {
                Ok(info) => informe.anotar(
                    "texto de la biblioteca con W^X",
                    info.permisos & mapeo::PERMISOS == mapeo::LEER | mapeo::EJECUTAR,
                    format!("región {:#x}+{:#x} con permisos {:#x}", info.inicio, info.largo, info.permisos),
                ),
                Err(e) => informe.anotar("texto de la biblioteca con W^X", false, format!("EspacioConsultar: {}", e.nombre())),
            }
        }
        None => informe.anotar("RELRO y W^X", false, String::from("no llegó el espacio propio")),
    }
    informe.fallas
}
