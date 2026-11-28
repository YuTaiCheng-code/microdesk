ENTRY(_start)
SECTIONS
{
    . = 0x40000000;
    .text : ALIGN(0x1000) { *(.text .text.*) }
    .rodata : ALIGN(0x1000) { *(.rodata .rodata.*) }
    .data : ALIGN(0x1000) { *(.data .data.*) *(.data.rel.ro*) }
    .got : ALIGN(0x1000) { *(.got) *(.got.plt) }
    .bss : ALIGN(0x1000) { *(.bss .bss.*) *(COMMON) }
    /DISCARD/ : { *(.eh_frame) *(.eh_frame_hdr) *(.comment) *(.note.GNU-stack) }
}
