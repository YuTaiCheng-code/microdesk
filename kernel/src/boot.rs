//! 引导期汇编：
//!  1) multiboot2 头（GRUB 识别用）
//!  2) 32 位保护模式 -> 64 位长模式（临时页表恒等映射 1GiB）
//!  3) 中断/异常入口桩，以及上下文恢复（iretq）
//!
//! 说明：使用 GAS 的 Intel 语法（`.intel_syntax noprefix`），
//! 因为 Rust 的 asm! 模板会改写 `%` 记号。

use core::arch::global_asm;

global_asm!(
    r#"
.intel_syntax noprefix

/* ---------------- multiboot2 header (32 bytes, 8-byte aligned) --------------- */
.section .multiboot_header, "a"
.align 8
mb2_header:
    .long 0xE85250D6          /* magic */
    .long 0                   /* architecture: i386 protected mode */
    .long 64                  /* header length (padded to 8-byte tag alignment) */
    .long 0x17ADAEEA          /* -(magic + arch + length) mod 2^32 */
    /* tag: framebuffer request, 800x600x32 */
    .short 5
    .short 0
    .long 20
    .long 800
    .long 600
    .long 32
    .long 0                   /* padding: keep next tag 8-byte aligned */
    /* tag: module alignment, align = 4096 */
    .short 6
    .short 0
    .long 12
    .long 4096
    .long 0                   /* padding: tags are 8-byte aligned */
    /* tag: end */
    .short 0
    .short 0
    .long 8

/* ---------------- 32-bit entry ---------------------------------------------- */
.section .text.boot, "ax"
.global _start
.type _start, @function
.code32
_start:
    cli
    cld
    mov esp, OFFSET stack_top
    mov dword ptr [saved_magic], eax
    mov dword ptr [saved_info], ebx

    /* clear the three boot page tables (3 * 4096 / 4 = 3072 dwords) */
    mov edi, OFFSET boot_pml4
    xor eax, eax
    mov ecx, 3072
    rep stosd

    /* PML4[0] -> boot_pdpt  (covers 0..1GiB) */
    mov eax, OFFSET boot_pdpt
    or eax, 3
    mov dword ptr [boot_pml4], eax

    /* PDPT[0] -> boot_pd */
    mov eax, OFFSET boot_pd
    or eax, 3
    mov dword ptr [boot_pdpt], eax

    /* boot_pd: 512 x 2MiB identity pages, present|rw|large */
    mov edi, OFFSET boot_pd
    xor ecx, ecx
1:
    mov eax, ecx
    shl eax, 21
    or eax, 0x83
    mov dword ptr [edi + ecx*8], eax
    mov dword ptr [edi + ecx*8 + 4], 0
    inc ecx
    cmp ecx, 512
    jne 1b

    /* enable PAE */
    mov eax, cr4
    or eax, 0x20
    mov cr4, eax

    mov eax, OFFSET boot_pml4
    mov cr3, eax

    /* EFER.LME | EFER.NXE */
    mov ecx, 0xC0000080
    rdmsr
    or eax, 0x900
    wrmsr

    /* CR0.PG | CR0.WP */
    mov eax, cr0
    or eax, 0x80010000
    mov cr0, eax

    lgdt [gdt64_ptr]
    /* far jump to 64-bit code selector 0x08 (opcode EA, ptr32:32) */
    .byte 0xEA
    .long long_mode_entry
    .word 0x08

/* ---------------- 64-bit entry ---------------------------------------------- */
.code64
long_mode_entry:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov fs, ax
    mov gs, ax
    mov rsp, OFFSET stack_top
    xor rbp, rbp
    mov edi, DWORD PTR [saved_magic]
    mov esi, DWORD PTR [saved_info]
    call kmain
2:
    cli
    hlt
    jmp 2b

/* ---------------- interrupt entry stubs ------------------------------------- */
.macro ISR_NOERR name, vec
.global \name
\name:
    push 0
    push \vec
    jmp isr_common
.endm

.macro ISR_ERR name, vec
.global \name
\name:
    push \vec                 /* CPU already pushed the error code */
    jmp isr_common
.endm

.global isr_default
isr_default:
    push 0
    push 255
    jmp isr_common

ISR_ERR isr_double_fault, 8
ISR_ERR isr_10, 10
ISR_ERR isr_11, 11
ISR_ERR isr_12, 12
ISR_ERR isr_gp, 13
ISR_ERR isr_pf, 14
ISR_ERR isr_17, 17
ISR_ERR isr_21, 21
ISR_ERR isr_29, 29
ISR_ERR isr_30, 30
ISR_NOERR isr_timer, 0x20
ISR_NOERR isr_syscall, 0x80

/* IRQ 1..15 -> vector 0x21..0x2F（IRQ0 由 isr_timer 承担） */
ISR_NOERR isr_irq1, 0x21
ISR_NOERR isr_irq2, 0x22
ISR_NOERR isr_irq3, 0x23
ISR_NOERR isr_irq4, 0x24
ISR_NOERR isr_irq5, 0x25
ISR_NOERR isr_irq6, 0x26
ISR_NOERR isr_irq7, 0x27
ISR_NOERR isr_irq8, 0x28
ISR_NOERR isr_irq9, 0x29
ISR_NOERR isr_irq10, 0x2A
ISR_NOERR isr_irq11, 0x2B
ISR_NOERR isr_irq12, 0x2C
ISR_NOERR isr_irq13, 0x2D
ISR_NOERR isr_irq14, 0x2E
ISR_NOERR isr_irq15, 0x2F

/* 0x20..0x2F 的入口表，供 Rust 侧装 IDT 时按线号索引 */
.global irq_stub_table
irq_stub_table:
    .quad isr_timer
    .quad isr_irq1,  isr_irq2,  isr_irq3,  isr_irq4
    .quad isr_irq5,  isr_irq6,  isr_irq7,  isr_irq8
    .quad isr_irq9,  isr_irq10, isr_irq11, isr_irq12
    .quad isr_irq13, isr_irq14, isr_irq15

.global isr_common
isr_common:
    push rax
    push rbx
    push rcx
    push rdx
    push rdi
    push rsi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15

    mov rdi, rsp
    sub rsp, 8                /* keep 16-byte stack alignment at the call */
    call rust_dispatch
    add rsp, 8
    mov rsp, rax              /* switch to the frame we should resume */

    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rbp
    pop rsi
    pop rdi
    pop rdx
    pop rcx
    pop rbx
    pop rax
    add rsp, 16               /* vector + error code */
    iretq

/* ---------------- restore an arbitrary trap frame and return to user -------- */
.global restore_frame
restore_frame:
    mov rsp, rdi
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rbp
    pop rsi
    pop rdi
    pop rdx
    pop rcx
    pop rbx
    pop rax
    add rsp, 16
    iretq

/* ---------------- data ------------------------------------------------------ */
.section .rodata
.align 8
gdt64:
    .quad 0
    .quad 0x00AF9A000000FFFF   /* 0x08 kernel code */
    .quad 0x00CF92000000FFFF   /* 0x10 kernel data */
    .quad 0x00CFF2000000FFFF   /* 0x18 user data (0x1B) */
    .quad 0x00AFFA000000FFFF   /* 0x20 user code (0x23) */
    .quad 0                     /* 0x28 TSS low  (filled at runtime) */
    .quad 0                     /* 0x30 TSS high (filled at runtime) */
gdt64_end:
gdt64_ptr:
    .word gdt64_end - gdt64 - 1
    .long gdt64                 /* 32-bit lgdt reads only limit + low 32 bits */

.section .bss
.align 4096
saved_magic: .skip 4
saved_info:  .skip 4
.align 4096
boot_pml4: .skip 4096
boot_pdpt: .skip 4096
boot_pd:   .skip 4096
.align 16
stack_bottom:
    .skip 65536
stack_top:
"#
);
