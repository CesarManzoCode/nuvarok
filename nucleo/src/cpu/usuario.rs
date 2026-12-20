//! Acceso seguro del núcleo a la memoria de usuario.
//!
//! Cada función comprueba primero que todo el rango esté dentro de
//! `[USUARIO_INICIO, USUARIO_FIN)` sin desbordar, y después hace el acceso en
//! ensamblador, entre `stac` y `clac` (si hay SMAP) y con `lfence` tras abrir
//! la ventana para que ningún acceso especulativo se adelante a la
//! comprobación (Spectre v1).
//!
//! La instrucción que puede fallar tiene una entrada en la sección
//! `.tabla_recuperacion`: un par de desplazamientos relativos de 32 bits
//! (instrucción → recuperación), cada uno relativo a su propio campo. Si la
//! página no está o no se puede resolver, `memoria::fallo` busca el RIP del
//! fallo con `buscar_recuperacion` y continúa en la recuperación, que cierra
//! la ventana y devuelve error. El núcleo nunca cae por un puntero de usuario.

use core::arch::global_asm;

use super::caracteristicas::SMAP_ACTIVO;
use comun::arranque::disposicion::{USUARIO_FIN, USUARIO_INICIO};

unsafe extern "C" {
    safe static __recuperacion_inicio: u8;
    safe static __recuperacion_fin: u8;

    /// Copia `largo` bytes de `origen` a `destino`; 0 = bien, 1 = fallo.
    fn nuvarok_cpu_copiar_usuario(destino: *mut u8, origen: *const u8, largo: usize) -> u32;
    /// Lee un u32 de `direccion` en `*salida`; 0 = bien, 1 = fallo.
    fn nuvarok_cpu_leer_u32_usuario(direccion: u64, salida: *mut u32) -> u32;
    /// `lock cmpxchg` sobre `direccion`; deja el valor previo en `*previo`.
    fn nuvarok_cpu_cmpxchg_u32_usuario(direccion: u64, esperado: u32, nuevo: u32, previo: *mut u32) -> u32;
    /// Pone `largo` bytes en cero desde `direccion`; 0 = bien, 1 = fallo.
    fn nuvarok_cpu_poner_cero_usuario(direccion: u64, largo: usize) -> u32;
    /// `wrussq`: escribe `valor` en la palabra `direccion` de una pila sombra
    /// de usuario; 0 = bien, 1 = fallo (no es pila sombra o no está).
    fn nuvarok_cpu_escribir_pila_sombra_usuario(direccion: u64, valor: u64) -> u32;
}

/// Abre la ventana de acceso a usuario si hay SMAP, y espera a que todo lo
/// anterior (la comprobación del rango) termine.
macro_rules! abrir_ventana {
    () => {
        r#"
        cmpb $0, {smap}(%rip)
        je 2f
        stac
2:
        lfence
        "#
    };
}

/// Cierra la ventana (si hay SMAP) y vuelve con `eax` tal como está.
macro_rules! cerrar_y_volver {
    () => {
        r#"
        cmpb $0, {smap}(%rip)
        je 7f
        clac
7:
        ret
        "#
    };
}

/// Entrada de la tabla de recuperación: la instrucción en `3:` se recupera en `4:`.
macro_rules! entrada_recuperacion {
    () => {
        r#"
        .pushsection .tabla_recuperacion, "a"
        .balign 8
        .long 3b - .
        .long 4b - .
        .popsection
        "#
    };
}

global_asm!(
    r#"
    .pushsection .text.nuvarok_usuario, "ax"

    .balign 16
    .globl nuvarok_cpu_copiar_usuario
nuvarok_cpu_copiar_usuario:
    "#,
    abrir_ventana!(),
    r#"
    movq %rdx, %rcx
3:
    rep movsb
    xorl %eax, %eax
    jmp 6f
4:
    movl $1, %eax
6:
    "#,
    cerrar_y_volver!(),
    entrada_recuperacion!(),
    r#"
    .balign 16
    .globl nuvarok_cpu_leer_u32_usuario
nuvarok_cpu_leer_u32_usuario:
    "#,
    abrir_ventana!(),
    r#"
3:
    movl (%rdi), %eax
    movl %eax, (%rsi)
    xorl %eax, %eax
    jmp 6f
4:
    movl $1, %eax
6:
    "#,
    cerrar_y_volver!(),
    entrada_recuperacion!(),
    r#"
    .balign 16
    .globl nuvarok_cpu_cmpxchg_u32_usuario
nuvarok_cpu_cmpxchg_u32_usuario:
    "#,
    abrir_ventana!(),
    r#"
    movl %esi, %eax
3:
    lock cmpxchgl %edx, (%rdi)
    movl %eax, (%rcx)
    xorl %eax, %eax
    jmp 6f
4:
    movl $1, %eax
6:
    "#,
    cerrar_y_volver!(),
    entrada_recuperacion!(),
    r#"
    .balign 16
    .globl nuvarok_cpu_poner_cero_usuario
nuvarok_cpu_poner_cero_usuario:
    "#,
    abrir_ventana!(),
    r#"
    movq %rsi, %rcx
    xorl %eax, %eax
3:
    rep stosb
    xorl %eax, %eax
    jmp 6f
4:
    movl $1, %eax
6:
    "#,
    cerrar_y_volver!(),
    entrada_recuperacion!(),
    r#"
    .balign 16
    .globl nuvarok_cpu_escribir_pila_sombra_usuario
nuvarok_cpu_escribir_pila_sombra_usuario:
    "#,
    abrir_ventana!(),
    r#"
3:
    wrussq %rsi, (%rdi)
    xorl %eax, %eax
    jmp 6f
4:
    movl $1, %eax
6:
    "#,
    cerrar_y_volver!(),
    entrada_recuperacion!(),
    r#"
    .popsection
    "#,
    smap = sym SMAP_ACTIVO,
    options(att_syntax)
);

/// Escribe `valor` en la palabra `direccion` (de usuario, alineada a 8) de una
/// pila sombra de usuario con `WRUSS`, la única escritura que el procesador
/// permite ahí. Un fallo de página se resuelve como el de cualquier copia de
/// usuario; si la página no es de pila sombra, `DireccionInvalida`.
pub fn escribir_pila_sombra_usuario(direccion: u64, valor: u64) -> Result<(), comun::llamadas::Error> {
    if direccion % 8 != 0 || !rango_de_usuario(direccion, 8) {
        return Err(comun::llamadas::Error::DireccionInvalida);
    }
    // SEGURIDAD: dirección de usuario comprobada; la rutina tiene su entrada
    // en la tabla de recuperación y CR4.CET está puesto (lo exige `wrussq`;
    // quien llama comprobó que la pila sombra de usuario está elegida).
    match unsafe { nuvarok_cpu_escribir_pila_sombra_usuario(direccion, valor) } {
        0 => Ok(()),
        _ => Err(comun::llamadas::Error::DireccionInvalida),
    }
}

/// Indica si `[direccion, direccion + largo)` está entero en el espacio de
/// usuario, sin desbordar.
#[inline]
pub fn rango_de_usuario(direccion: u64, largo: usize) -> bool {
    match direccion.checked_add(largo as u64) {
        Some(fin) => direccion >= USUARIO_INICIO && fin <= USUARIO_FIN,
        None => false,
    }
}

/// Copia `largo` bytes desde la dirección de usuario `origen_usuario` a
/// `destino`.
///
/// # Seguridad
/// `destino` es memoria del núcleo escribible de al menos `largo` bytes que
/// nadie más usa durante la copia.
pub unsafe fn copiar_desde_usuario(destino: *mut u8, origen_usuario: u64, largo: usize) -> Result<(), ()> {
    if largo == 0 {
        return Ok(());
    }
    if !rango_de_usuario(origen_usuario, largo) {
        return Err(());
    }
    // SEGURIDAD: el origen está entero en usuario (un fallo ahí se recupera) y
    // el destino es válido por contrato.
    match unsafe { nuvarok_cpu_copiar_usuario(destino, origen_usuario as *const u8, largo) } {
        0 => Ok(()),
        _ => Err(()),
    }
}

/// Copia `largo` bytes de `origen` a la dirección de usuario `destino_usuario`.
///
/// # Seguridad
/// `origen` es memoria del núcleo legible de al menos `largo` bytes.
pub unsafe fn copiar_a_usuario(destino_usuario: u64, origen: *const u8, largo: usize) -> Result<(), ()> {
    if largo == 0 {
        return Ok(());
    }
    if !rango_de_usuario(destino_usuario, largo) {
        return Err(());
    }
    // SEGURIDAD: el destino está entero en usuario y el origen es válido por
    // contrato.
    match unsafe { nuvarok_cpu_copiar_usuario(destino_usuario as *mut u8, origen, largo) } {
        0 => Ok(()),
        _ => Err(()),
    }
}

/// Lee un u32 alineado de usuario.
pub fn leer_u32_usuario(direccion: u64) -> Result<u32, ()> {
    if direccion % 4 != 0 || !rango_de_usuario(direccion, 4) {
        return Err(());
    }
    let mut valor = 0u32;
    // SEGURIDAD: dirección de usuario comprobada; la salida es una variable local.
    match unsafe { nuvarok_cpu_leer_u32_usuario(direccion, &raw mut valor) } {
        0 => Ok(valor),
        _ => Err(()),
    }
}

/// Compara e intercambia de forma atómica un u32 alineado de usuario.
/// Devuelve el valor que había (igual a `esperado` si se escribió `nuevo`).
pub fn comparar_intercambiar_u32_usuario(direccion: u64, esperado: u32, nuevo: u32) -> Result<u32, ()> {
    if direccion % 4 != 0 || !rango_de_usuario(direccion, 4) {
        return Err(());
    }
    let mut previo = 0u32;
    // SEGURIDAD: dirección de usuario comprobada y alineada (el `lock` no
    // cruza líneas de caché); la salida es una variable local.
    match unsafe { nuvarok_cpu_cmpxchg_u32_usuario(direccion, esperado, nuevo, &raw mut previo) } {
        0 => Ok(previo),
        _ => Err(()),
    }
}

/// Pone en cero `largo` bytes de usuario desde `direccion`.
pub fn poner_cero_usuario(direccion: u64, largo: usize) -> Result<(), ()> {
    if largo == 0 {
        return Ok(());
    }
    if !rango_de_usuario(direccion, largo) {
        return Err(());
    }
    // SEGURIDAD: el rango está entero en usuario.
    match unsafe { nuvarok_cpu_poner_cero_usuario(direccion, largo) } {
        0 => Ok(()),
        _ => Err(()),
    }
}

/// Dirección de recuperación para un fallo en `rip`, si `rip` es una de las
/// instrucciones de acceso a usuario. La usa `memoria::fallo`: si el fallo
/// ocurrió en modo núcleo y no se puede resolver, pone `marco.rip` en la
/// dirección devuelta y vuelve.
pub fn buscar_recuperacion(rip: u64) -> Option<u64> {
    let inicio = (&raw const __recuperacion_inicio) as u64;
    let fin = (&raw const __recuperacion_fin) as u64;
    let mut entrada = inicio;
    while entrada + 8 <= fin {
        // SEGURIDAD: la sección `.tabla_recuperacion` va de `inicio` a `fin`
        // (guion de enlace) y solo tiene pares de i32 alineados a 4.
        let (relativa_instruccion, relativa_recuperacion) = unsafe {
            (
                core::ptr::read(entrada as *const i32),
                core::ptr::read((entrada + 4) as *const i32),
            )
        };
        let instruccion = entrada.wrapping_add_signed(i64::from(relativa_instruccion));
        if instruccion == rip {
            return Some((entrada + 4).wrapping_add_signed(i64::from(relativa_recuperacion)));
        }
        entrada += 8;
    }
    None
}
