//! El vDSO: la hora y el procesador sin salir del programa.
//!
//! El código de abajo se copia, tal cual está en este programa, a un ELF
//! compartido armado aquí. En cada espacio queda así, seguido:
//!
//! ```text
//! base            la página de tiempo del núcleo (`PaginaTiempo`)
//! base + 0x1000   cabeceras ELF y tablas (lo que dice `AT_SYSINFO_EHDR`)
//! base + 0x2000   el código, que busca la página 0x2000 bytes atrás
//! ```
//!
//! Si el TSC no sirve, o el reloj no es de los que da la página, hace la
//! llamada al sistema.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::arch::global_asm;
use core::sync::atomic::Ordering;

use biblioteca as nv;
use nv::interfaz::derechos;
use nv::sinc::Una;
use nv::{Manija, Memoria};

use crate::errno::{Errno, Res};
use crate::memoria::EspacioLinux;

global_asm!(
    // Desplazamientos de `PaginaTiempo`: secuencia 0, tsc_confiable 4,
    // tsc_base 8, ns_base 16, multiplicador 24, desplazamiento 32,
    // desplazamiento_pared_ns 40.
    ".pushsection .rodata.nv_vdso, \"a\"",
    ".balign 16",
    ".globl nv_vdso_codigo",
    "nv_vdso_codigo:",
    // Sale con rax = ns monotónicos y r8 = desplazamiento de la pared, o con
    // acarreo si hay que preguntar. No toca rdi ni rsi.
    "90:",
    "lea r9, [rip + nv_vdso_codigo - 0x2000]",
    "91:",
    "mov r10d, [r9]",
    "test r10d, 1",
    "jnz 93f",
    "cmp dword ptr [r9 + 4], 0",
    "je 92f",
    "mov ecx, [r9 + 32]",
    "cmp ecx, 64",
    "jae 92f",
    "lfence",
    "rdtsc",
    "shl rdx, 32",
    "or rax, rdx",
    "xor edx, edx",
    "sub rax, [r9 + 8]",
    "cmovb rax, rdx",
    "mul qword ptr [r9 + 24]",
    "shrd rax, rdx, cl",
    "add rax, [r9 + 16]",
    "mov r8, [r9 + 40]",
    "cmp r10d, [r9]",
    "jne 91b",
    "clc",
    "ret",
    "92:",
    "stc",
    "ret",
    "93:",
    "pause",
    "jmp 91b",
    // clock_gettime(reloj, *timespec)
    ".balign 16",
    ".globl nv_vdso_clock_gettime",
    "nv_vdso_clock_gettime:",
    "cmp edi, 11",
    "ja 94f",
    // Los relojes 0, 1, 4, 5, 6, 7 y 11.
    "mov eax, 0x8f3",
    "bt eax, edi",
    "jnc 94f",
    "call 90b",
    "jc 94f",
    // De ellos, 0, 5 y 11 son de pared.
    "mov ecx, 0x821",
    "bt ecx, edi",
    "jnc 95f",
    "add rax, r8",
    "95:",
    "xor edx, edx",
    "mov ecx, 1000000000",
    "div rcx",
    "mov [rsi], rax",
    "mov [rsi + 8], rdx",
    "xor eax, eax",
    "ret",
    "94:",
    "mov eax, 228",
    "syscall",
    "ret",
    // gettimeofday(*timeval, *timezone)
    ".balign 16",
    ".globl nv_vdso_gettimeofday",
    "nv_vdso_gettimeofday:",
    "test rdi, rdi",
    "jz 96f",
    "call 90b",
    "jc 97f",
    "add rax, r8",
    "xor edx, edx",
    "mov ecx, 1000000000",
    "div rcx",
    "mov [rdi], rax",
    "mov rax, rdx",
    "xor edx, edx",
    "mov ecx, 1000",
    "div rcx",
    "mov [rdi + 8], rax",
    "96:",
    "test rsi, rsi",
    "jz 98f",
    "mov qword ptr [rsi], 0",
    "98:",
    "xor eax, eax",
    "ret",
    "97:",
    "mov eax, 96",
    "syscall",
    "ret",
    // time(*segundos)
    ".balign 16",
    ".globl nv_vdso_time",
    "nv_vdso_time:",
    "call 90b",
    "jc 99f",
    "add rax, r8",
    "xor edx, edx",
    "mov ecx, 1000000000",
    "div rcx",
    "test rdi, rdi",
    "jz 85f",
    "mov [rdi], rax",
    "85:",
    "ret",
    "99:",
    "mov eax, 201",
    "syscall",
    "ret",
    // clock_getres(reloj, *timespec)
    ".balign 16",
    ".globl nv_vdso_clock_getres",
    "nv_vdso_clock_getres:",
    "cmp edi, 11",
    "ja 89f",
    "mov eax, 0x8f3",
    "bt eax, edi",
    "jnc 89f",
    "test rsi, rsi",
    "jz 88f",
    "mov qword ptr [rsi], 0",
    "mov qword ptr [rsi + 8], 1",
    "88:",
    "xor eax, eax",
    "ret",
    "89:",
    "mov eax, 229",
    "syscall",
    "ret",
    // getcpu(*procesador, *nodo): el núcleo deja el procesador en TSC_AUX.
    ".balign 16",
    ".globl nv_vdso_getcpu",
    "nv_vdso_getcpu:",
    "rdtscp",
    "test rdi, rdi",
    "jz 87f",
    "mov [rdi], ecx",
    "87:",
    "test rsi, rsi",
    "jz 86f",
    "mov dword ptr [rsi], 0",
    "86:",
    "xor eax, eax",
    "ret",
    ".globl nv_vdso_fin",
    "nv_vdso_fin:",
    ".popsection",
);

unsafe extern "C" {
    static nv_vdso_codigo: u8;
    static nv_vdso_clock_gettime: u8;
    static nv_vdso_gettimeofday: u8;
    static nv_vdso_time: u8;
    static nv_vdso_clock_getres: u8;
    static nv_vdso_getcpu: u8;
    static nv_vdso_fin: u8;
}

const PAGINA: usize = 4096;
/// `PROT_READ` y `PROT_EXEC`.
const LEER: u32 = 1;
const EJECUTAR: u32 = 4;

struct Imagen {
    /// Una página de sitio para la del tiempo y detrás el ELF.
    codigo: Arc<Memoria>,
    largo: u64,
    tiempo: Arc<Memoria>,
    /// Una página de tiempo que dice que el TSC no sirve: todo se pregunta.
    sin_tiempo: Arc<Memoria>,
}

static IMAGEN: Una<Imagen> = Una::new();

fn poner(v: &mut Vec<u8>, partes: &[(u64, usize)]) {
    for &(x, ancho) in partes {
        v.extend_from_slice(&x.to_le_bytes()[..ancho]);
    }
}

fn alinear(v: &mut Vec<u8>) {
    v.resize(v.len().next_multiple_of(8), 0);
}

/// La función de dispersión de las tablas ELF.
fn dispersion(nombre: &[u8]) -> u32 {
    nombre.iter().fold(0u32, |h, &c| {
        let h = (h << 4).wrapping_add(u32::from(c));
        let alto = h & 0xf000_0000;
        (h ^ alto >> 24) & !alto
    })
}

/// Agrega el nombre a una tabla de cadenas y devuelve dónde quedó.
fn cadena(tabla: &mut Vec<u8>, nombre: &str) -> u64 {
    let donde = tabla.len() as u64;
    tabla.extend_from_slice(nombre.as_bytes());
    tabla.push(0);
    donde
}

/// El ELF: cabeceras y tablas en la primera página, el código en la segunda.
fn armar() -> Vec<u8> {
    let inicio = &raw const nv_vdso_codigo;
    let desde = |p: *const u8| p as usize - inicio as usize;
    // Cada función termina donde empieza la siguiente.
    let cortes = [
        desde(&raw const nv_vdso_clock_gettime),
        desde(&raw const nv_vdso_gettimeofday),
        desde(&raw const nv_vdso_time),
        desde(&raw const nv_vdso_clock_getres),
        desde(&raw const nv_vdso_getcpu),
        desde(&raw const nv_vdso_fin),
    ];
    // SEGURIDAD: entre las dos etiquetas está el bloque de arriba, entero y
    // de solo lectura.
    let codigo = unsafe { core::slice::from_raw_parts(inicio, cortes[5]) };

    let mut textos = alloc::vec![0u8];
    let soname = cadena(&mut textos, "linux-vdso.so.1");
    let version = cadena(&mut textos, "LINUX_2.6");
    let nombres = ["clock_gettime", "gettimeofday", "time", "clock_getres", "getcpu"];
    // (nombre, ligadura y tipo, dirección, largo); la primera entrada es nula.
    let mut simbolos = alloc::vec![(0u64, 0u64, 0u64, 0u64)];
    for (i, nombre) in nombres.into_iter().enumerate() {
        let propio = cadena(&mut textos, &alloc::format!("__vdso_{nombre}"));
        let corto = cadena(&mut textos, nombre);
        let (valor, largo) = ((PAGINA + cortes[i]) as u64, (cortes[i + 1] - cortes[i]) as u64);
        // Función global, y débil sin los guiones.
        simbolos.push((propio, 0x12, valor, largo));
        simbolos.push((corto, 0x22, valor, largo));
    }
    let cuantos = simbolos.len() as u64;

    // Cabecera ELF y dos de programa: se llenan al final.
    let mut v = alloc::vec![0u8; 64 + 2 * 56];
    // Secciones: (nombre, tipo, banderas, dónde, largo, enlace, info, entrada).
    let mut secciones: Vec<(&str, u64, u64, usize, usize, u64, u64, u64)> = Vec::new();

    // .hash: un solo cubo con todos en cadena.
    let en = v.len();
    poner(&mut v, &[(1, 4), (cuantos, 4), (1, 4)]);
    for i in 0..cuantos {
        poner(&mut v, &[(if i == 0 || i + 1 == cuantos { 0 } else { i + 1 }, 4)]);
    }
    secciones.push((".hash", 5, 2, en, v.len() - en, 2, 0, 4));
    let en_hash = en as u64;

    alinear(&mut v);
    let en = v.len();
    for (i, &(nombre, info, valor, largo)) in simbolos.iter().enumerate() {
        // La sección 7 es `.text`.
        let seccion = if i == 0 { 0 } else { 7 };
        poner(&mut v, &[(nombre, 4), (info, 1), (0, 1), (seccion, 2), (valor, 8), (largo, 8)]);
    }
    secciones.push((".dynsym", 11, 2, en, v.len() - en, 3, 1, 24));
    let en_simbolos = en as u64;

    let en = v.len();
    v.extend_from_slice(&textos);
    secciones.push((".dynstr", 3, 2, en, textos.len(), 0, 0, 0));
    let en_textos = en as u64;

    alinear(&mut v);
    let en = v.len();
    for i in 0..cuantos {
        poner(&mut v, &[(if i == 0 { 0 } else { 2 }, 2)]);
    }
    secciones.push((".gnu.version", 0x6fff_ffff, 2, en, v.len() - en, 2, 0, 2));
    let en_versiones = en as u64;

    // .gnu.version_d: la base (el nombre del objeto) y LINUX_2.6.
    alinear(&mut v);
    let en = v.len();
    for (banderas, indice, nombre, texto, siguiente) in
        [(1, 1, soname, "linux-vdso.so.1", 28), (0, 2, version, "LINUX_2.6", 0)]
    {
        let h = u64::from(dispersion(texto.as_bytes()));
        poner(&mut v, &[(1, 2), (banderas, 2), (indice, 2), (1, 2), (h, 4), (20, 4), (siguiente, 4)]);
        poner(&mut v, &[(nombre, 4), (0, 4)]);
    }
    secciones.push((".gnu.version_d", 0x6fff_fffd, 2, en, v.len() - en, 3, 2, 0));
    let en_definiciones = en as u64;

    alinear(&mut v);
    let en = v.len();
    for (marca, valor) in [
        (4, en_hash),
        (5, en_textos),
        (6, en_simbolos),
        (10, textos.len() as u64),
        (11, 24),
        (14, soname),
        (0x6fff_fff0, en_versiones),
        (0x6fff_fffc, en_definiciones),
        (0x6fff_fffd, 2),
        (0, 0),
    ] {
        poner(&mut v, &[(marca, 8), (valor, 8)]);
    }
    let (en_dinamica, largo_dinamica) = (en, v.len() - en);
    secciones.push((".dynamic", 6, 2, en, largo_dinamica, 3, 0, 16));

    // ALLOC | EXECINSTR.
    secciones.push((".text", 1, 6, PAGINA, codigo.len(), 0, 0, 0));

    let mut titulos = alloc::vec![0u8];
    let mut posiciones: Vec<u64> = secciones.iter().map(|s| cadena(&mut titulos, s.0)).collect();
    posiciones.push(cadena(&mut titulos, ".shstrtab"));
    let en = v.len();
    v.extend_from_slice(&titulos);
    secciones.push((".shstrtab", 3, 0, en, titulos.len(), 0, 0, 0));

    alinear(&mut v);
    let en_secciones = v.len() as u64;
    // La sección 0, vacía.
    v.resize(v.len() + 64, 0);
    for (s, nombre) in secciones.iter().zip(&posiciones) {
        let &(_, tipo, banderas, donde, largo, enlace, info, entrada) = s;
        let direccion = if banderas == 0 { 0 } else { donde as u64 };
        poner(&mut v, &[(*nombre, 4), (tipo, 4), (banderas, 8), (direccion, 8), (donde as u64, 8)]);
        poner(&mut v, &[(largo as u64, 8), (enlace, 4), (info, 4), (8, 8), (entrada, 8)]);
    }
    let total_secciones = secciones.len() as u64 + 1;

    let mut cabecera: Vec<u8> = alloc::vec![0x7f, b'E', b'L', b'F', 2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    poner(&mut cabecera, &[(3, 2), (62, 2), (1, 4), (0, 8), (64, 8), (en_secciones, 8), (0, 4)]);
    poner(&mut cabecera, &[(64, 2), (56, 2), (2, 2), (64, 2), (total_secciones, 2), (total_secciones - 1, 2)]);
    // PT_LOAD (R|X) y PT_DYNAMIC (R).
    let todo = (PAGINA + codigo.len()) as u64;
    poner(&mut cabecera, &[(1, 4), (5, 4), (0, 8), (0, 8), (0, 8), (todo, 8), (todo, 8), (PAGINA as u64, 8)]);
    let (d, l) = (en_dinamica as u64, largo_dinamica as u64);
    poner(&mut cabecera, &[(2, 4), (4, 4), (d, 8), (d, 8), (d, 8), (l, 8), (l, 8), (8, 8)]);
    v[..cabecera.len()].copy_from_slice(&cabecera);

    v.resize(PAGINA, 0);
    v.extend_from_slice(codigo);
    v
}

fn crear() -> Res<Imagen> {
    let elf = armar();
    let largo = (PAGINA + elf.len().next_multiple_of(PAGINA)) as u64;
    let memoria = Memoria::crear(largo)?;
    memoria.escribir(PAGINA as u64, &elf)?;
    // Lo comparten todos los programas: la manija que se mapea no deja escribir.
    let solo_leer: Manija = memoria.duplicar(memoria.info()?.derechos & !derechos::ESCRIBIR)?;
    let ceros = Memoria::crear(PAGINA as u64)?;
    let ceros: Manija = ceros.duplicar(ceros.info()?.derechos & !derechos::ESCRIBIR)?;
    let (_, tiempo) = nv::llamada::pagina_tiempo()?;
    // SEGURIDAD: la manija es nueva, de esta llamada, y nadie más la cierra.
    let tiempo = unsafe { Manija::desde_bruto(tiempo) };
    Ok(Imagen {
        codigo: Arc::new(Memoria::desde_manija(solo_leer)),
        largo,
        tiempo: Arc::new(Memoria::desde_manija(tiempo)),
        sin_tiempo: Arc::new(Memoria::desde_manija(ceros)),
    })
}

fn imagen() -> Res<&'static Imagen> {
    if let Some(i) = IMAGEN.obtener() {
        return Ok(i);
    }
    let nueva = crear().inspect_err(|e| nv::eprintln!("linux: no se pudo armar el vDSO: {}", e.nombre()))?;
    // Si otro hilo llegó antes, vale la suya.
    let _ = IMAGEN.iniciar(nueva);
    IMAGEN.obtener().ok_or(Errno::ENOMEM)
}

/// Mapea el vDSO y la página de tiempo en un espacio nuevo y devuelve dónde
/// quedó su ELF (`AT_SYSINFO_EHDR`). `con_desfase`: sus relojes están corridos
/// (`CLONE_NEWTIME`), y los sabe la llamada.
pub fn mapear(e: &EspacioLinux, con_desfase: bool) -> Res<u64> {
    let i = imagen()?;
    // Primero todo junto, para reservar el sitio; luego la primera página se
    // cambia por la del tiempo.
    let base = e.mapear_memoria(0, &i.codigo, i.largo, LEER | EJECUTAR, "[vdso]")?;
    e.desmapear(base, PAGINA as u64)?;
    let tiempo = if con_desfase { &i.sin_tiempo } else { &i.tiempo };
    e.mapear_memoria(base, tiempo, PAGINA as u64, LEER, "[vvar]")?;
    let elf = base + PAGINA as u64;
    e.vdso.store(elf, Ordering::Release);
    Ok(elf)
}

/// El vDSO de `e` pregunta la hora desde ahora: entró en otro espacio de tiempo.
pub fn preguntar(e: &EspacioLinux) -> Res<()> {
    let elf = e.vdso.load(Ordering::Acquire);
    let Some(base) = elf.checked_sub(PAGINA as u64) else { return Ok(()) };
    let i = imagen()?;
    e.desmapear(base, PAGINA as u64)?;
    e.mapear_memoria(base, &i.sin_tiempo, PAGINA as u64, LEER, "[vvar]")?;
    Ok(())
}
