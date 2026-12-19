/*
 * Guion de enlace del núcleo de Nuvarok.
 *
 * El núcleo es un ELF independiente de su posición (static-pie) enlazado en 0.
 * El cargador elige una base aleatoria en los últimos 2 GiB del espacio virtual,
 * aplica las reubicaciones R_X86_64_RELATIVE sobre la copia física y mapea cada
 * segmento con sus permisos. Por eso las reubicaciones y la GOT pueden quedar en
 * un segmento de solo lectura: nadie escribe en ellas después del cargador.
 */
ENTRY(entrada_nucleo)

PHDRS
{
    texto        PT_LOAD    FLAGS(5);   /* R X */
    solo_lectura PT_LOAD    FLAGS(4);   /* R   */
    reubicado    PT_LOAD    FLAGS(4);   /* R, escrito solo por el cargador */
    datos        PT_LOAD    FLAGS(6);   /* R W */
    dinamico     PT_DYNAMIC FLAGS(4);
}

SECTIONS
{
    . = 0;
    __imagen_inicio = .;

    .text ALIGN(4096) : {
        __texto_inicio = .;
        KEEP(*(.text.entrada))
        *(.text .text.*)
        __texto_fin = .;
    } :texto

    .rodata ALIGN(4096) : {
        __solo_lectura_inicio = .;
        *(.rodata .rodata.*)
    } :solo_lectura

    .tabla_recuperacion ALIGN(8) : {
        __recuperacion_inicio = .;
        KEEP(*(.tabla_recuperacion))
        __recuperacion_fin = .;
    } :solo_lectura

    .trampolin ALIGN(16) : {
        __trampolin_inicio = .;
        KEEP(*(.trampolin))
        __trampolin_fin = .;
    } :solo_lectura

    .dynsym   : { *(.dynsym) }   :solo_lectura
    .dynstr   : { *(.dynstr) }   :solo_lectura
    .gnu.hash : { *(.gnu.hash) } :solo_lectura
    .hash     : { *(.hash) }     :solo_lectura
    .rela.dyn : {
        __reubicaciones_inicio = .;
        *(.rela.dyn .rela.*)
        __reubicaciones_fin = .;
        __solo_lectura_fin = .;
    } :solo_lectura

    .data.rel.ro ALIGN(4096) : {
        __reubicado_inicio = .;
        *(.data.rel.ro .data.rel.ro.*)
    } :reubicado
    .dynamic : { *(.dynamic) } :reubicado :dinamico
    .got : {
        *(.got .got.*)
        __reubicado_fin = .;
    } :reubicado

    .data ALIGN(4096) : {
        __datos_inicio = .;
        *(.data .data.*)
    } :datos

    .bss ALIGN(64) : {
        __bss_inicio = .;
        *(.bss .bss.*)
        *(COMMON)
        __bss_fin = .;
        __datos_fin = .;
    } :datos

    . = ALIGN(4096);
    __imagen_fin = .;

    /DISCARD/ : {
        *(.eh_frame .eh_frame_hdr .eh_frame.*)
        *(.note .note.*)
        *(.comment)
        *(.interp)
    }
}
