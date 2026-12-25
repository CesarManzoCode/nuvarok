//! Trampolín de arranque: modo real → protegido → largo.
//!
//! Zona protegida (ver la declaración `cpu`). El código vive en la sección
//! `.trampolin` del núcleo y se copia a la página física
//! `InfoArranque.trampolin_fisica` (bajo 1 MiB). Una CPU que recibe una SIPI
//! con vector `página >> 12`, o la CPU de arranque al despertar de S3 si el
//! vector de despertar de la FACS apunta a esa página, empieza ahí en modo
//! real con CS = `página >> 4` e IP = 0.
//!
//! Es independiente de su posición dentro de la página: en modo real usa
//! desplazamientos desde CS, en modo protegido una base en `ebx` (= página),
//! y en modo largo direccionamiento relativo a RIP. Lo que depende de dónde
//! quedó y de para qué se usa se parcha en la copia: la base de la GDT
//! temporal, los dos saltos lejanos, la CR3 temporal (bajo 4 GiB) y los datos
//! de entrada (CR3 final, pila, `DatosCpu`, entrada de 64 bits).
//!
//! Contrato de la entrada de 64 bits (`entrada_64`): modo largo con la CR3
//! temporal (identidad de la página del trampolín y la mitad alta del núcleo),
//! CS = 0x18 de la GDT temporal, interrupciones apagadas, CR4 = PAE,
//! EFER = LME|LMA|NXE|SCE, CR0 = PE|PG|WP; `rsp` = pila pedida (todavía no se
//! debe usar), `rdi` = `datos_cpu`, `rsi` = CR3 final. La entrada debe cargar
//! primero la CR3 final (la pila suele estar en la zona del núcleo, que puede
//! no estar en la CR3 temporal) y después su GDT propia antes de tocar ningún
//! segmento.
//!
//! Para reanudar de S3: `energia` llama a `instalar_trampolin` con su propia
//! entrada de 64 bits, la CR3 del núcleo, una pila y el `DatosCpu` de la CPU
//! de arranque, y pone `pagina_trampolin()` como vector de despertar en la
//! FACS. La entrada vuelve a cargar GDT, TSS, IDT, GS (`cpu::reanudar_esta_cpu`).

use core::arch::global_asm;
use core::ptr;
use core::sync::atomic::{AtomicU64, Ordering};

use super::registros;
use crate::memoria::{DirFisica, fisica_a_virtual};
use comun::llamadas::Error;

global_asm!(
    r#"
    .pushsection .trampolin, "a"
    .balign 16
    .globl nuvarok_trampolin_inicio
nuvarok_trampolin_inicio:
.Ltr_inicio:
    .code16
    cli
    cld
    xorl %ebx, %ebx
    movw %cs, %bx
    movw %bx, %ds
    shll $4, %ebx
    movl $1, (.Ltr_etapa - .Ltr_inicio)
    lgdtl (.Ltr_gdtr - .Ltr_inicio)
    movl %cr0, %eax
    orl $1, %eax
    movl %eax, %cr0
    .byte 0x66, 0xEA
    .globl nuvarok_trampolin_salto32
nuvarok_trampolin_salto32:
    .long 0
    .word 0x08

    .code32
    .globl nuvarok_trampolin_modo32
nuvarok_trampolin_modo32:
    movw $0x10, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movw %ax, %fs
    movw %ax, %gs
    movl $2, (.Ltr_etapa - .Ltr_inicio)(%ebx)
    movl %cr4, %eax
    orl $0x20, %eax
    movl %eax, %cr4
    movl (.Ltr_cr3_bajo - .Ltr_inicio)(%ebx), %eax
    movl %eax, %cr3
    /* Intel: si el BIOS escondió NX, encender EFER.NXE daría #GP. Se quitan
       ese bit (34) y el que recorta las hojas de CPUID (22). */
    cmpl $0, (.Ltr_mostrar_nx - .Ltr_inicio)(%ebx)
    je 2f
    movl $0x1A0, %ecx
    rdmsr
    testl $4, %edx
    jnz 3f
    testl $0x400000, %eax
    jz 2f
3:
    andl $0xFFFFFFFB, %edx
    andl $0xFFBFFFFF, %eax
    wrmsr
2:
    movl $0xC0000080, %ecx
    rdmsr
    orl $0x901, %eax
    wrmsr
    movl %cr0, %eax
    orl $0x80010000, %eax
    movl %eax, %cr0
    .byte 0xEA
    .globl nuvarok_trampolin_salto64
nuvarok_trampolin_salto64:
    .long 0
    .word 0x18

    .code64
    .globl nuvarok_trampolin_modo64
nuvarok_trampolin_modo64:
    movl $3, .Ltr_etapa(%rip)
    movq .Ltr_cr3_final(%rip), %rsi
    movq .Ltr_datos(%rip), %rdi
    movq .Ltr_pila(%rip), %rsp
    jmpq *.Ltr_entrada(%rip)

    .balign 8
    .globl nuvarok_trampolin_gdt
nuvarok_trampolin_gdt:
    .quad 0
    .quad 0x00CF9A000000FFFF
    .quad 0x00CF92000000FFFF
    .quad 0x00AF9A000000FFFF
    .globl nuvarok_trampolin_gdtr
nuvarok_trampolin_gdtr:
.Ltr_gdtr:
    .word 31
    .long 0
    .balign 8
    .globl nuvarok_trampolin_cr3_final
nuvarok_trampolin_cr3_final:
.Ltr_cr3_final:
    .quad 0
    .globl nuvarok_trampolin_pila
nuvarok_trampolin_pila:
.Ltr_pila:
    .quad 0
    .globl nuvarok_trampolin_datos
nuvarok_trampolin_datos:
.Ltr_datos:
    .quad 0
    .globl nuvarok_trampolin_entrada
nuvarok_trampolin_entrada:
.Ltr_entrada:
    .quad 0
    .globl nuvarok_trampolin_cr3_bajo
nuvarok_trampolin_cr3_bajo:
.Ltr_cr3_bajo:
    .long 0
    .globl nuvarok_trampolin_mostrar_nx
nuvarok_trampolin_mostrar_nx:
.Ltr_mostrar_nx:
    .long 0
    .globl nuvarok_trampolin_etapa
nuvarok_trampolin_etapa:
.Ltr_etapa:
    .long 0
    .globl nuvarok_trampolin_fin
nuvarok_trampolin_fin:
    .popsection
    "#,
    options(att_syntax)
);

unsafe extern "C" {
    safe static nuvarok_trampolin_inicio: u8;
    safe static nuvarok_trampolin_fin: u8;
    safe static nuvarok_trampolin_salto32: u8;
    safe static nuvarok_trampolin_modo32: u8;
    safe static nuvarok_trampolin_salto64: u8;
    safe static nuvarok_trampolin_modo64: u8;
    safe static nuvarok_trampolin_gdt: u8;
    safe static nuvarok_trampolin_gdtr: u8;
    safe static nuvarok_trampolin_cr3_final: u8;
    safe static nuvarok_trampolin_pila: u8;
    safe static nuvarok_trampolin_datos: u8;
    safe static nuvarok_trampolin_entrada: u8;
    safe static nuvarok_trampolin_cr3_bajo: u8;
    safe static nuvarok_trampolin_mostrar_nx: u8;
    safe static nuvarok_trampolin_etapa: u8;
}

/// Hasta dónde llegó una CPU en el trampolín (para diagnosticar).
pub const ETAPA_NINGUNA: u32 = 0;
pub const ETAPA_MODO_REAL: u32 = 1;
pub const ETAPA_MODO_PROTEGIDO: u32 = 2;
pub const ETAPA_MODO_LARGO: u32 = 3;

const PAGINA: u64 = 4096;
const ENTRADA_PRESENTE_ESCRIBIBLE: u64 = 0b11;
const MASCARA_DIRECCION: u64 = 0x000F_FFFF_FFFF_F000;
const LIMITE_MEMORIA_BAJA: u64 = 0x10_0000;
const LIMITE_CR3_BAJO: u64 = 1 << 32;

/// Página física del trampolín (0 = sin preparar).
static PAGINA_FISICA: AtomicU64 = AtomicU64::new(0);
/// Raíz física de las tablas temporales (bajo 4 GiB).
static RAIZ_TEMPORAL: AtomicU64 = AtomicU64::new(0);

/// Desplazamiento de un símbolo del trampolín desde su inicio.
fn despl(simbolo: *const u8) -> usize {
    simbolo as usize - (&raw const nuvarok_trampolin_inicio) as usize
}

fn tamano_codigo() -> usize {
    despl(&raw const nuvarok_trampolin_fin)
}

/// Página física del trampolín, o `None` si no se preparó.
pub fn pagina_trampolin() -> Option<u64> {
    match PAGINA_FISICA.load(Ordering::Acquire) {
        0 => None,
        pagina => Some(pagina),
    }
}

/// Una página física bajo 4 GiB, en cero.
fn pagina_baja_en_cero() -> Result<u64, Error> {
    let fisica = crate::memoria::fisica::reservar(0, crate::memoria::fisica::Zona::Dma32)?;
    if fisica.0 + PAGINA > LIMITE_CR3_BAJO {
        crate::error!("trampolín: la zona DMA32 dio una página sobre 4 GiB ({:#x})", fisica.0);
        return Err(Error::Interno);
    }
    // SEGURIDAD: página recién reservada, propia, accesible por el mapa directo.
    unsafe { ptr::write_bytes(fisica_a_virtual(fisica), 0, PAGINA as usize) };
    Ok(fisica.0)
}

/// Prepara el trampolín en la página `pagina_fisica` (bajo 1 MiB, alineada):
/// arma las tablas de páginas temporales. Una sola vez; las siguientes
/// llamadas con la misma página no hacen nada.
pub fn preparar(pagina_fisica: u64) -> Result<(), Error> {
    if pagina_fisica % PAGINA != 0 || pagina_fisica < PAGINA || pagina_fisica + PAGINA > LIMITE_MEMORIA_BAJA {
        crate::error!("trampolín: página {:#x} inválida (debe estar alineada y bajo 1 MiB)", pagina_fisica);
        return Err(Error::ArgumentoInvalido);
    }
    assert!(tamano_codigo() <= PAGINA as usize, "trampolín: el código no cabe en una página");
    match PAGINA_FISICA.load(Ordering::Acquire) {
        0 => {}
        ya if ya == pagina_fisica => return Ok(()),
        _ => return Err(Error::YaExiste),
    }

    // Identidad de la página del trampolín: PML4 → PDPT → PD → PT → página.
    let raiz = pagina_baja_en_cero()?;
    let pdpt = pagina_baja_en_cero()?;
    let pd = pagina_baja_en_cero()?;
    let pt = pagina_baja_en_cero()?;
    let indice = |nivel: u32| ((pagina_fisica >> (12 + 9 * nivel)) & 0x1FF) as usize;
    let enlazar = |tabla: u64, posicion: usize, destino: u64| {
        // SEGURIDAD: `tabla` es una de las páginas recién reservadas, accesible
        // por el mapa directo; `posicion` < 512.
        unsafe {
            fisica_a_virtual(DirFisica(tabla))
                .cast::<u64>()
                .add(posicion)
                .write(destino | ENTRADA_PRESENTE_ESCRIBIBLE)
        };
    };
    enlazar(raiz, indice(3), pdpt);
    enlazar(pdpt, indice(2), pd);
    enlazar(pd, indice(1), pt);
    enlazar(pt, indice(0), pagina_fisica);

    RAIZ_TEMPORAL.store(raiz, Ordering::Relaxed);
    PAGINA_FISICA.store(pagina_fisica, Ordering::Release);
    Ok(())
}

/// Copia la mitad alta de la tabla de páginas actual a la raíz temporal, para
/// que la entrada de 64 bits del núcleo esté mapeada.
fn copiar_mitad_alta(raiz: u64) {
    let actual = registros::leer_cr3() & MASCARA_DIRECCION;
    // SEGURIDAD: las dos raíces son tablas de 512 entradas accesibles por el
    // mapa directo; se copian las entradas 256..512 (mitad alta), y la raíz
    // temporal solo la usa el trampolín.
    unsafe {
        let origen = fisica_a_virtual(DirFisica(actual)).cast::<u64>().add(256);
        let destino = fisica_a_virtual(DirFisica(raiz)).cast::<u64>().add(256);
        ptr::copy_nonoverlapping(origen, destino, 256);
    }
}

/// Copia el trampolín a su página y lo parcha para entrar a `entrada_64` con
/// `rsp = pila`, `rdi = datos_cpu`, `rsi = cr3` (ver el contrato arriba). Se
/// usa para cada CPU secundaria (de a una) y para reanudar de S3.
pub fn instalar_trampolin(entrada_64: u64, cr3: u64, pila: u64, datos_cpu: u64) -> Result<(), Error> {
    let pagina = pagina_trampolin().ok_or(Error::EstadoIncorrecto)?;
    let raiz = RAIZ_TEMPORAL.load(Ordering::Relaxed);
    copiar_mitad_alta(raiz);

    let destino = fisica_a_virtual(DirFisica(pagina));
    let tamano = tamano_codigo();
    let escribir_u32 = |simbolo: *const u8, valor: u32| {
        // SEGURIDAD: el símbolo está dentro del trampolín, que se copió entero
        // a la página propia `destino`.
        unsafe { ptr::write_unaligned(destino.add(despl(simbolo)).cast::<u32>(), valor) };
    };
    let escribir_u64 = |simbolo: *const u8, valor: u64| {
        // SEGURIDAD: igual que `escribir_u32`.
        unsafe { ptr::write_unaligned(destino.add(despl(simbolo)).cast::<u64>(), valor) };
    };

    // SEGURIDAD: la página del trampolín es memoria baja reservada para esto
    // (InfoArranque), accesible por el mapa directo, y ninguna CPU está
    // ejecutándola (se instala antes de la SIPI o antes de suspender).
    unsafe { ptr::copy_nonoverlapping(&raw const nuvarok_trampolin_inicio, destino, tamano) };

    // Todo lo de abajo es < 1 MiB + 4 KiB, cabe en 32 bits.
    let base = pagina as u32;
    escribir_u32(&raw const nuvarok_trampolin_salto32, base + despl(&raw const nuvarok_trampolin_modo32) as u32);
    escribir_u32(&raw const nuvarok_trampolin_salto64, base + despl(&raw const nuvarok_trampolin_modo64) as u32);
    // Base de la GDT temporal: 2 bytes después del límite en el descriptor.
    // SEGURIDAD: igual que `escribir_u32`.
    unsafe {
        ptr::write_unaligned(
            destino.add(despl(&raw const nuvarok_trampolin_gdtr) + 2).cast::<u32>(),
            base + despl(&raw const nuvarok_trampolin_gdt) as u32,
        )
    };
    escribir_u32(&raw const nuvarok_trampolin_cr3_bajo, raiz as u32);
    escribir_u64(&raw const nuvarok_trampolin_cr3_final, cr3 & MASCARA_DIRECCION);
    escribir_u64(&raw const nuvarok_trampolin_pila, pila);
    escribir_u64(&raw const nuvarok_trampolin_datos, datos_cpu);
    escribir_u64(&raw const nuvarok_trampolin_entrada, entrada_64);
    // IA32_MISC_ENABLE existe en toda CPU de Intel de 64 bits.
    let mostrar_nx = super::caracteristicas::caracteristicas().es_intel();
    escribir_u32(&raw const nuvarok_trampolin_mostrar_nx, u32::from(mostrar_nx));
    escribir_u32(&raw const nuvarok_trampolin_etapa, ETAPA_NINGUNA);
    registros::mfence();
    Ok(())
}

/// Etapa a la que llegó la última CPU que ejecutó el trampolín.
pub fn etapa() -> u32 {
    let Some(pagina) = pagina_trampolin() else {
        return ETAPA_NINGUNA;
    };
    let direccion = fisica_a_virtual(DirFisica(pagina)).wrapping_add(despl(&raw const nuvarok_trampolin_etapa));
    // SEGURIDAD: el campo está dentro de la página del trampolín, mapeada por
    // el mapa directo; la escribe otra CPU, por eso la lectura es volátil.
    unsafe { ptr::read_volatile(direccion.cast::<u32>()) }
}

/// Nombre de una etapa del trampolín.
pub fn nombre_etapa(etapa: u32) -> &'static str {
    match etapa {
        ETAPA_NINGUNA => "no empezó (no recibió la SIPI o no la atendió)",
        ETAPA_MODO_REAL => "se quedó en modo real",
        ETAPA_MODO_PROTEGIDO => "se quedó en modo protegido (CR3 temporal, EFER o paginación)",
        ETAPA_MODO_LARGO => "llegó a modo largo pero no terminó de iniciarse en el núcleo",
        _ => "etapa desconocida",
    }
}
