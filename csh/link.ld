ENTRY(_start)
SECTIONS
{
    . = 0x40000000;
    .text   : ALIGN(0x1000) { *(.text.startup) *(.text .text.*) }
    .rodata : ALIGN(0x1000) { *(.rodata .rodata.*) *(.data.rel.ro*) }
    .data   : ALIGN(0x1000) { *(.data .data.*) }
    .got    : ALIGN(0x1000) { *(.got) *(.got.plt) }
    .bss    : ALIGN(0x1000) { *(.bss .bss.*) *(COMMON) }
    /DISCARD/ : { *(.eh_frame) *(.eh_frame_hdr) *(.comment) *(.note.GNU-stack) }
}
