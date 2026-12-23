/*
 * Guion de enlace de prueba-linux. BASE la da build.rs: 0x400000 para el
 * programa fijo y 0 para el independiente de su posición.
 */
ENTRY(_start)

PHDRS
{
    texto        PT_LOAD    FILEHDR PHDRS FLAGS(5);
    solo_lectura PT_LOAD    FLAGS(4);
    datos        PT_LOAD    FLAGS(6);
    dinamico     PT_DYNAMIC FLAGS(6);
    pila         PT_GNU_STACK FLAGS(6);
}

SECTIONS
{
    . = BASE;
    PROVIDE_HIDDEN(__imagen = .);
    . = . + SIZEOF_HEADERS;

    .text : { *(.text .text.*) } :texto

    .rodata ALIGN(4096) : { *(.rodata .rodata.*) } :solo_lectura
    .dynsym   : { *(.dynsym) }   :solo_lectura
    .dynstr   : { *(.dynstr) }   :solo_lectura
    .gnu.hash : { *(.gnu.hash) } :solo_lectura
    .hash     : { *(.hash) }     :solo_lectura
    .rela.dyn : {
        PROVIDE_HIDDEN(__rela_inicio = .);
        *(.rela.dyn .rela.*)
        PROVIDE_HIDDEN(__rela_fin = .);
    } :solo_lectura

    /* Nada escribible comparte página con lo de solo lectura. */
    . = ALIGN(4096);
    .data.rel.ro : { *(.data.rel.ro .data.rel.ro.*) } :datos
    .dynamic : { *(.dynamic) } :datos :dinamico
    .got : { *(.got .got.*) } :datos
    .data : { *(.data .data.*) } :datos
    .bss ALIGN(64) : { *(.bss .bss.*) *(COMMON) } :datos

    /DISCARD/ : {
        *(.eh_frame .eh_frame_hdr .eh_frame.*)
        *(.note .note.*)
        *(.comment)
        *(.interp)
    }
}
