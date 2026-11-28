//! 串口 + 打印 + 中断状态守卫。

use core::arch::asm;
use core::fmt;

pub const COM1: u16 = 0x3F8;

#[inline]
pub unsafe fn outb(port: u16, val: u8) {
    asm!("out dx, al", in("dx") port, in("al") val, options(nomem, nostack, preserves_flags));
}

#[inline]
pub unsafe fn inb(port: u16) -> u8 {
    let v: u8;
    asm!("in al, dx", out("al") v, in("dx") port, options(nomem, nostack, preserves_flags));
    v
}

#[inline]
pub unsafe fn inw(port: u16) -> u16 {
    let v: u16;
    core::arch::asm!("in ax, dx", in("dx") port, out("ax") v, options(nomem, nostack, preserves_flags));
    v
}

pub unsafe fn outl(port: u16, val: u32) {
    core::arch::asm!("out dx, eax", in("dx") port, in("eax") val, options(nomem, nostack, preserves_flags));
}

pub unsafe fn inl(port: u16) -> u32 {
    let v: u32;
    core::arch::asm!("in eax, dx", in("dx") port, out("eax") v, options(nomem, nostack, preserves_flags));
    v
}

pub unsafe fn outw(port: u16, val: u16) {
    asm!("out dx, ax", in("dx") port, in("ax") val, options(nomem, nostack, preserves_flags));
}

pub fn serial_init() {
    unsafe {
        outb(COM1 + 1, 0x00); // disable interrupts
        outb(COM1 + 3, 0x80); // DLAB
        outb(COM1 + 0, 0x03); // divisor lo: 38400 baud
        outb(COM1 + 1, 0x00);
        outb(COM1 + 3, 0x03); // 8N1
        outb(COM1 + 2, 0xC7); // FIFO
        outb(COM1 + 4, 0x0B); // IRQs off, RTS/DSR
    }
}

pub fn serial_putc(b: u8) {
    unsafe {
        while inb(COM1 + 5) & 0x20 == 0 {
            core::hint::spin_loop();
        }
        outb(COM1, b);
    }
}

pub fn serial_write_bytes(s: &[u8]) {
    for &b in s {
        serial_putc(b);
    }
}

pub fn serial_write(s: &str) {
    serial_write_bytes(s.as_bytes());
}

/// rflags.IF
pub fn irq_enabled() -> bool {
    let f: u64;
    unsafe {
        asm!("pushfq; pop {}", out(reg) f, options(nomem, nostack, preserves_flags));
    }
    (f & (1 << 9)) != 0
}

pub struct IrqGuard(u64);

impl IrqGuard {
    pub fn enter() -> IrqGuard {
        let f: u64;
        unsafe {
            asm!("pushfq; pop {}", out(reg) f, options(nomem, nostack, preserves_flags));
            asm!("cli", options(nomem, nostack, preserves_flags));
        }
        IrqGuard(f)
    }
}

impl Drop for IrqGuard {
    fn drop(&mut self) {
        if self.0 & (1 << 9) != 0 {
            unsafe {
                asm!("sti", options(nomem, nostack, preserves_flags));
            }
        }
    }
}

pub struct Console;

impl fmt::Write for Console {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        serial_write(s);
        Ok(())
    }
}

pub fn _print(args: fmt::Arguments) {
    let _g = IrqGuard::enter();
    let mut c = Console;
    let _ = fmt::Write::write_fmt(&mut c, args);
}

#[macro_export]
macro_rules! kprint {
    ($($arg:tt)*) => {{
        $crate::io::_print(format_args!($($arg)*));
    }};
}

#[macro_export]
macro_rules! kprintln {
    () => { $crate::kprint!("\n") };
    ($($arg:tt)*) => {{
        $crate::kprint!("{}\n", format_args!($($arg)*));
    }};
}

pub fn halt() -> ! {
    loop {
        unsafe {
            asm!("cli; hlt", options(nomem, nostack, preserves_flags));
        }
    }
}
