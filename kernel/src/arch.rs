//! GDT/TSS/IDT + PIC + PIT + SSE 使能。

use crate::io::{inb, outb, IrqGuard};

#[repr(C, packed)]
pub struct Tss {
    pub reserved0: u32,
    pub rsp0: u64,
    pub rsp1: u64,
    pub rsp2: u64,
    pub reserved1: u64,
    pub ist: [u64; 7],
    pub reserved2: u64,
    pub reserved3: u16,
    pub iomap_base: u16,
}

impl Tss {
    const NEW: Tss = Tss {
        reserved0: 0,
        rsp0: 0,
        rsp1: 0,
        rsp2: 0,
        reserved1: 0,
        ist: [0; 7],
        reserved2: 0,
        reserved3: 0,
        iomap_base: 0,
    };
}

use core::sync::atomic::{AtomicU64, Ordering};

static TICKS: AtomicU64 = AtomicU64::new(0);

pub fn tick() {
    TICKS.fetch_add(1, Ordering::SeqCst);
}

/// 自启动以来的 PIT tick 数（100 Hz）
pub fn ticks() -> u64 {
    TICKS.load(Ordering::SeqCst)
}

static mut GDT: [u64; 7] = [0; 7];
static mut TSS: Tss = Tss::NEW;

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct IdtEntry {
    off_low: u16,
    selector: u16,
    ist: u8,
    flags: u8,
    off_mid: u16,
    off_high: u32,
    zero: u32,
}

impl IdtEntry {
    const EMPTY: IdtEntry = IdtEntry {
        off_low: 0,
        selector: 0,
        ist: 0,
        flags: 0,
        off_mid: 0,
        off_high: 0,
        zero: 0,
    };
}

static mut IDT: [IdtEntry; 256] = [IdtEntry::EMPTY; 256];

extern "C" {
    fn isr_default();
    fn isr_double_fault();
    fn isr_10();
    fn isr_11();
    fn isr_12();
    fn isr_gp();
    fn isr_pf();
    fn isr_17();
    fn isr_21();
    fn isr_29();
    fn isr_30();
    fn isr_timer();
    static irq_stub_table: [u64; 16];
    fn isr_syscall();
}

pub fn set_rsp0(v: u64) {
    unsafe {
        let p = core::ptr::addr_of_mut!(TSS.rsp0);
        core::ptr::write_unaligned(p, v);
    }
}

fn load_gdt() {
    unsafe {
        let gdt_ptr = core::ptr::addr_of_mut!(GDT) as *mut u64;
        *gdt_ptr.add(0) = 0;
        *gdt_ptr.add(1) = 0x00AF_9A00_0000_FFFF; // kernel code, 64-bit
        *gdt_ptr.add(2) = 0x00CF_9200_0000_FFFF; // kernel data
        *gdt_ptr.add(3) = 0x00CF_F200_0000_FFFF; // user data (0x1B)
        *gdt_ptr.add(4) = 0x00AF_FA00_0000_FFFF; // user code (0x23)

        let base = core::ptr::addr_of!(TSS) as u64;
        let limit: u64 = 103;
        *gdt_ptr.add(5) = (limit & 0xFFFF)
            | ((base & 0xFF_FFFF) << 16)
            | (0x89u64 << 40)
            | (((limit >> 16) & 0xF) << 48)
            | (((base >> 24) & 0xFF) << 56);
        *gdt_ptr.add(6) = base >> 32;

        let mut desc: [u8; 10] = [0; 10];
        let l: u16 = (7 * 8 - 1) as u16;
        desc[0..2].copy_from_slice(&l.to_le_bytes());
        desc[2..10].copy_from_slice(&((core::ptr::addr_of!(GDT) as u64).to_le_bytes()));
        core::arch::asm!("lgdt [{}]", in(reg) desc.as_ptr(), options(nostack, preserves_flags));

        core::arch::asm!(
            "mov ax, 0x10",
            "mov ds, ax",
            "mov es, ax",
            "mov ss, ax",
            "mov fs, ax",
            "mov gs, ax",
            out("ax") _,
            options(nostack, preserves_flags)
        );
        core::arch::asm!(
            "mov ax, 0x28",
            "ltr ax",
            out("ax") _,
            options(nostack, preserves_flags)
        );
    }
}

fn set_gate(vec: usize, handler: u64, dpl: u8, trap: bool) {
    unsafe {
        let idt = core::ptr::addr_of_mut!(IDT) as *mut IdtEntry;
        let e = &mut *idt.add(vec);
        let flags = 0x8E | ((dpl & 3) << 5) | if trap { 0x0 } else { 0x0 };
        *e = IdtEntry {
            off_low: (handler & 0xFFFF) as u16,
            selector: 0x08,
            ist: 0,
            flags: flags as u8,
            off_mid: ((handler >> 16) & 0xFFFF) as u16,
            off_high: (handler >> 32) as u32,
            zero: 0,
        };
    }
}

fn load_idt() {
    unsafe {
        let idt_addr = core::ptr::addr_of!(IDT) as u64;
        let mut desc: [u8; 10] = [0; 10];
        let l: u16 = (256 * 16 - 1) as u16;
        desc[0..2].copy_from_slice(&l.to_le_bytes());
        desc[2..10].copy_from_slice(&idt_addr.to_le_bytes());
        core::arch::asm!("lidt [{}]", in(reg) desc.as_ptr(), options(nostack, preserves_flags));
    }
}

fn remap_pic() {
    unsafe {
        // ICW1: init
        outb(0x20, 0x11);
        outb(0xA0, 0x11);
        // ICW2: vector offsets -> 0x20, 0x28
        outb(0x21, 0x20);
        outb(0xA1, 0x28);
        // ICW3: master has slave on IRQ2, slave on cascade 2
        outb(0x21, 0x04);
        outb(0xA1, 0x02);
        // ICW4: 8086 mode
        outb(0x21, 0x01);
        outb(0xA1, 0x01);
        // 只开 IRQ0（PIT），其余全部屏蔽
        outb(0x21, 0xFE);
        outb(0xA1, 0xFF);
    }
}

/// 屏蔽/放行某条 IRQ 线（写 8259 的 IMR）
pub fn pic_mask(irq: u8) {
    let irq = irq & 15;
    let port = if irq < 8 { 0x21u16 } else { 0xA1u16 };
    let bit = 1u8 << (irq & 7);
    unsafe {
        let cur = inb(port);
        outb(port, cur | bit);
    }
}

pub fn pic_unmask(irq: u8) {
    let irq = irq & 15;
    if irq >= 8 {
        // 从片挂在主片 IRQ2 上，要先把级联线放行
        pic_unmask(2);
    }
    let port = if irq < 8 { 0x21u16 } else { 0xA1u16 };
    let bit = 1u8 << (irq & 7);
    unsafe {
        let cur = inb(port);
        outb(port, cur & !bit);
    }
}

#[inline]
pub fn irq_eoi(irq: u8) {
    unsafe {
        if irq >= 8 {
            outb(0xA0, 0x20);
        }
        outb(0x20, 0x20);
    }
}

fn pit_init(hz: u32) {
    let divisor: u16 = (1_193_182u32 / hz) as u16;
    unsafe {
        outb(0x43, 0x36); // channel 0, lo/hi, mode 3
        outb(0x40, (divisor & 0xFF) as u8);
        outb(0x40, (divisor >> 8) as u8);
    }
}

fn sse_enable() {
    unsafe {
        // CR0: clear EM(2) and TS(3); CR4: OSFXSR(9) | OSXMMEXCPT(10)
        let mut cr0: u64;
        core::arch::asm!("mov {}, cr0", out(reg) cr0, options(nomem, nostack, preserves_flags));
        cr0 &= !(1 << 2);
        cr0 &= !(1 << 3);
        core::arch::asm!("mov cr0, {}", in(reg) cr0, options(nomem, nostack, preserves_flags));

        let mut cr4: u64;
        core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags));
        cr4 |= (1 << 9) | (1 << 10);
        core::arch::asm!("mov cr4, {}", in(reg) cr4, options(nomem, nostack, preserves_flags));

        core::arch::asm!("fninit", options(nomem, nostack, preserves_flags));
    }
}

pub fn init() {
    let _g = IrqGuard::enter();
    sse_enable();
    load_gdt();

    unsafe {
        let idt = core::ptr::addr_of_mut!(IDT) as *mut IdtEntry;
        for i in 0..256 {
            *idt.add(i) = IdtEntry::EMPTY;
        }
    }

    set_gate(8, isr_double_fault as u64, 0, false);
    set_gate(10, isr_10 as u64, 0, false);
    set_gate(11, isr_11 as u64, 0, false);
    set_gate(12, isr_12 as u64, 0, false);
    set_gate(13, isr_gp as u64, 0, false);
    set_gate(14, isr_pf as u64, 0, false);
    set_gate(17, isr_17 as u64, 0, false);
    set_gate(21, isr_21 as u64, 0, false);
    set_gate(29, isr_29 as u64, 0, false);
    set_gate(30, isr_30 as u64, 0, false);
    // 0x20..0x2F：定时器 + 15 条外设中断线
    unsafe {
        let table = core::ptr::addr_of!(irq_stub_table) as *const u64;
        for i in 0..16usize {
            set_gate(0x20 + i, *table.add(i), 0, false);
        }
    }
    set_gate(0x80, isr_syscall as u64, 3, false);
    for i in 0..256 {
        let known = matches!(
            i,
            8 | 10 | 11 | 12 | 13 | 14 | 17 | 21 | 29 | 30 | 0x80
        ) || (0x20..0x30).contains(&i);
        if !known {
            set_gate(i, isr_default as u64, 0, false);
        }
    }
    load_idt();

    remap_pic();
    pit_init(100);

    // 注意：这里不打开中断。中断在 proc::start() 进入用户态前一刻才允许，
    // 否则 PIT 可能在第一个进程创建之前触发，调度器会误判为"无事可做"。
}
