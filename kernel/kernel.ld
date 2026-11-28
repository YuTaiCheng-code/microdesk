ENTRY(_start)
SECTIONS
{
    . = 1M;
    __kernel_start = .;

    .multiboot_header : { KEEP(*(.multiboot_header)) }
    .text : { *(.text .text.*) }
    .rodata : { *(.rodata .rodata.*) }
    .data : { *(.data .data.*) *(.data.rel.ro*) }
    .got : { *(.got) *(.got.plt) }
    .bss : {
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        __bss_end = .;
    }
    __kernel_end = .;

    /DISCARD/ : { *(.eh_frame) *(.eh_frame_hdr) *(.comment) *(.note.GNU-stack) }
}
