//! init.elf —— 用户态测试程序。
//! 同一个 ELF 以不同参数启动三次：
//!   arg = 0 -> root：向 endpoint0 发 "ping N"，从 endpoint1 收 "pong N"，共 5 轮
//!   arg = 1 -> server：从 endpoint0 收请求，向 endpoint1 回应答
//!   arg = 2 -> probe：故意写内核地址 0x100000，必须被内核以 #PF 杀死（隔离性验证）

#![no_std]
#![no_main]
#![allow(static_mut_refs)]

mod font;
mod art;
mod note;
mod calc;
mod gui;
mod dynlink;

use core::arch::asm;
use core::panic::PanicInfo;

const SYS_SEND: u64 = 1;
const SYS_RECV: u64 = 2;
const SYS_EXIT: u64 = 4;
const SYS_DEBUG_WRITE: u64 = 5;
const SYS_GETPID: u64 = 6;
const SYS_PORT_IN: u64 = 8;
const SYS_PORT_OUT: u64 = 9;
const SYS_MAP_DEVICE: u64 = 10;
const SYS_IRQ_WAIT: u64 = 11;
const SYS_IRQ_ACK: u64 = 12;
const SYS_FS_LIST: u64 = 13;
const SYS_FS_READ: u64 = 14;
const SYS_FS_WRITE: u64 = 15;
const SYS_FS_STAT: u64 = 16;
const SYS_FS_DELETE: u64 = 17;
const SYS_FB_INFO: u64 = 18;
const SYS_SLEEP: u64 = 19;
const SYS_UPTIME: u64 = 20;
const SYS_CLOSE_FD: u64 = 23;
const SYS_READ: u64 = 24;
const SYS_WRITE: u64 = 25;
const SYS_FORK: u64 = 51;
const SYS_WAIT: u64 = 52;
const SYS_PIPE: u64 = 53;
const SYS_EXECVE: u64 = 54;

#[inline(never)]
pub(crate) unsafe fn sys3(nr: u64, a0: u64, a1: u64, a2: u64) -> u64 {
    let ret: u64;
    asm!(
        "int 0x80",
        inlateout("rax") nr => ret,
        in("rdi") a0,
        in("rsi") a1,
        in("rdx") a2,
        options(nostack, preserves_flags)
    );
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
    ret
}

#[inline(never)]
pub(crate) unsafe fn sys4(nr: u64, a0: u64, a1: u64, a2: u64, a3: u64) -> u64 {
    let ret: u64;
    asm!(
        "int 0x80",
        inlateout("rax") nr => ret,
        in("rdi") a0,
        in("rsi") a1,
        in("rdx") a2,
        in("r10") a3,
        options(nostack, preserves_flags)
    );
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
    ret
}

fn write(s: &[u8]) {
    unsafe {
        sys3(SYS_DEBUG_WRITE, s.as_ptr() as u64, s.len() as u64, 0);
    }
}

fn fork_demo() -> ! {
    write(b"forkdemo: start\n");
    let r = unsafe { sys3(SYS_FORK, 0, 0, 0) } as i64;
    if r == 0 {
        write(b"forkdemo: child running, returning 0\n");
        unsafe { sys3(SYS_EXIT, 0, 0, 0); }
        loop {}
    }
    write(b"forkdemo: parent sees child pid\n");
    let mut tries = 0;
    let mut code = -11i64;
    while tries < 100 {
        code = unsafe { sys3(SYS_WAIT, 0, 0, 0) } as i64;
        if code != -11 { break; }
        unsafe { sys3(SYS_SLEEP, 5, 0, 0); }
        tries += 1;
    }
    if code == 0 {
        write(b"forkdemo: wait ok, child exit code 0\n");
    } else if code == -11 {
        write(b"forkdemo: wait timed out\n");
    } else {
        write(b"forkdemo: wait returned unexpected code\n");
    }
    loop { unsafe { sys3(SYS_SLEEP, 50, 0, 0); } }
}

/// 真 execve 冒烟测试：fork 出子进程，把它替换成 `init.elf 9`（管道演示）。
/// 子进程的入口 arg 由 execve 写进 rdi，证明“同一份 ELF 按参数跑不同程序”。
fn exec_demo() -> ! {
    write(b"spawntest: kernel spawn note with HELLO2.TXT\n");
    let opt = b"HELLO2.TXT";
    unsafe { sys4(61, opt.as_ptr() as u64, opt.len() as u64, 0, 0); }
    let r = unsafe { sys4(60, 10, 0, 0, 0) } as i64;
    let mut e = [0u8; 40];
    let mut n = 0usize;
    for &c in b"exectest: execve ret=" { e[n] = c; n += 1; }
    if r < 0 { e[n] = b'-'; n += 1; }
    let v = if r < 0 { -r } else { r };
    e[n] = b'0' + (v % 10) as u8; n += 1;
    e[n] = b'\n'; n += 1;
    write(&e[..n]);
    loop { unsafe { sys3(SYS_SLEEP, 50, 0, 0); } }
}

fn pipe_exec_demo() -> ! {
    let mut fds = [0u64; 2];
    let r = unsafe { sys3(SYS_PIPE, fds.as_ptr() as u64, 0, 0) } as i64;
    if r != 0 {
        write(b"pipedemo: pipe() failed\n");
        loop { unsafe { sys3(SYS_SLEEP, 50, 0, 0); } }
    }
    write(b"pipedemo: pipe created\n");
    // 内核写到用户缓冲区后必须用 volatile 读，避免被 LLVM 折叠成常量
    let rd = unsafe { core::ptr::read_volatile(fds.as_ptr()) };
    let wr = unsafe { core::ptr::read_volatile(fds.as_ptr().add(1)) };
    let fds = [rd, wr];
    // 先本进程自测：写一个字节再读回来
    let mut one = [b'Z'];
    let w0 = unsafe { sys3(SYS_WRITE, fds[1], one.as_mut_ptr() as u64, 1) } as i64;
    let mut back = [0u8; 1];
    let r0 = unsafe { sys3(SYS_READ, fds[0], back.as_mut_ptr() as u64, 1) } as i64;
    // 只用返回值决定打印哪句，避免依赖被 kprint 干扰
    if w0 == 1 && r0 == 1 && back[0] == b'Z' {
        write(b"pipedemo: self roundtrip ok\n");
    } else {
        write(b"pipedemo: self roundtrip FAILED\n");
    }
    let f = unsafe { sys3(SYS_FORK, 0, 0, 0) } as i64;
    if f == 0 {
        write(b"pipedemo: [fork branch = child]\n");
        unsafe { sys3(SYS_CLOSE_FD, fds[0], 0, 0); }
        let msg = b"hello through the pipe\n";
        let w = unsafe { sys3(SYS_WRITE, fds[1], msg.as_ptr() as u64, msg.len() as u64) };
        let mut tag = [0u8; 32];
        let mut n = 0;
        for &b in b"pipedemo: child wrote " {
            tag[n] = b; n += 1;
        }
        let _ = n;
        let _ = w;
        write(b"pipedemo: child wrote to pipe\n");
        unsafe { sys3(SYS_EXIT, 0, 0, 0); }
        loop {}
    }
    write(b"pipedemo: [fork branch = parent]\n");
    unsafe { sys3(SYS_CLOSE_FD, fds[1], 0, 0); }
    let mut buf = [0u8; 64];
    let mut got = 0i64;
    let mut tries = 0;
    while tries < 100 {
        got = unsafe { sys3(SYS_READ, fds[0], buf.as_mut_ptr() as u64, buf.len() as u64) } as i64;
        if got > 0 { break; }
        unsafe { sys3(SYS_SLEEP, 3, 0, 0); }
        tries += 1;
    }
    if got > 0 {
        write(b"pipedemo: parent read: ");
        write(&buf[..got as usize]);
    } else {
        write(b"pipedemo: parent read failed\n");
    }
    let _ = unsafe { sys3(SYS_WAIT, 0, 0, 0) };

    // execve：从磁盘把 init.elf 读回来，替换当前进程镜像
    let img = unsafe { sys3(SYS_FORK, 0, 0, 0) } as i64;
    if img == 0 {
        write(b"pipedemo: child about to execve init.elf from disk\n");
        let name = b"init.elf";
        let r = unsafe { sys3(SYS_EXECVE, name.as_ptr() as u64, name.len() as u64, 0) } as i64;
        write(b"pipedemo: execve failed\n");
        let _ = r;
        unsafe { sys3(SYS_EXIT, 1, 0, 0); }
        loop {}
    }
    unsafe { sys3(SYS_SLEEP, 100, 0, 0); }
    loop { unsafe { sys3(SYS_SLEEP, 100, 0, 0); } }
}

/// "prefix<ch>suffix" -> 写入 buf，返回长度（ch 是已格式化的 ASCII 字符）
fn line_with_ch(buf: &mut [u8], prefix: &[u8], ch: u8, suffix: &[u8]) -> usize {
    let mut i = 0usize;
    for &b in prefix {
        buf[i] = b;
        i += 1;
    }
    buf[i] = ch;
    i += 1;
    for &b in suffix {
        buf[i] = b;
        i += 1;
    }
    i
}

fn digit(n: u64) -> u8 {
    b'0' + (n % 10) as u8
}

/// "prefix N\n" -> 写入 buf，返回长度
fn line_with_num(buf: &mut [u8], prefix: &[u8], n: u64, suffix: &[u8]) -> usize {
    let mut i = 0usize;
    for &b in prefix {
        buf[i] = b;
        i += 1;
    }
    buf[i] = digit(n);
    i += 1;
    for &b in suffix {
        buf[i] = b;
        i += 1;
    }
    i
}

#[no_mangle]
pub extern "C" fn _start(arg: u64, argv: u64) -> ! {
    {
        let mut b = [0u8; 32];
        let mut n = 0;
        for &c in b"user enter arg=" { b[n] = c; n += 1; }
        b[n] = b'0' + (arg % 10) as u8; n += 1;
        b[n] = b' '; n += 1;
        b[n] = b'0' + ((argv % 100) / 10) as u8; n += 1;
        b[n] = b'0' + (argv % 10) as u8; n += 1;
        b[n] = b'\n'; n += 1;
        unsafe { sys4(5, b.as_ptr() as u64, n as u64, 0, 0); }
    }
    match arg {
        0 => root_main(),
        1 => server_main(),
        2 => probe_main(),
        3 => driver_main(),
        6 => calc::app_main(),
        7 => art::app_main(),
        8 => fork_demo(),
        9 => pipe_exec_demo(),
        10 => note::app_main(0),
        11 => exec_demo(),
        12 => dynlink::run(),
        _ => gui::gui_main(),
    }
}

fn root_main() -> ! {
    write(b"root: start\n");
    for i in 0..5u64 {
        let mut req = [0u8; 64];
        for k in 0..4 {
            req[k] = b"ping"[k];
        }
        req[4] = b' ';
        req[5] = digit(i);
        req[6] = b'\n';

        let r = unsafe { sys3(SYS_SEND, 0, req.as_ptr() as u64, 0) };
        if r != 0 {
            write(b"root: send failed\n");
            unsafe {
                sys3(SYS_EXIT, 1, 0, 0);
            }
        }

        let mut rep = [0u8; 64];
        let from = unsafe { sys3(SYS_RECV, 1, rep.as_mut_ptr() as u64, 0) };
        if from == 0 || from > 7 {
            write(b"root: recv failed\n");
            unsafe {
                sys3(SYS_EXIT, 2, 0, 0);
            }
        }

        // 打印一行： root: ping N -> pong N (from pid P)
        let mut out = [0u8; 96];
        let mut n = line_with_num(&mut out, b"root: ping ", i, b" -> ");
        n += line_with_ch(&mut out[n..], b"", rep[5], b"");
        for &b in b" (from pid " {
            out[n] = b;
            n += 1;
        }
        out[n] = digit(from);
        n += 1;
        out[n] = b')';
        n += 1;
        out[n] = b'\n';
        n += 1;
        write(&out[..n]);
    }
    write(b"root: all 5 round-trips ok\n");
    unsafe {
        sys3(SYS_EXIT, 0, 0, 0);
    }
    loop {}
}

fn server_main() -> ! {
    write(b"server: start\n");
    for _ in 0..5 {
        let mut req = [0u8; 64];
        let from = unsafe { sys3(SYS_RECV, 0, req.as_mut_ptr() as u64, 0) };
        if from == 0 || from > 7 {
            write(b"server: recv failed\n");
            unsafe {
                sys3(SYS_EXIT, 2, 0, 0);
            }
        }
        let mut out = [0u8; 96];
        let n = line_with_ch(&mut out, b"server: served ping ", req[5], b"\n");
        write(&out[..n]);

        let mut rep = [0u8; 64];
        for i in 0..64 {
            rep[i] = req[i];
        }
        for k in 0..4 {
            rep[k] = b"pong"[k];
        }
        let r = unsafe { sys3(SYS_SEND, 1, rep.as_ptr() as u64, 0) };
        if r != 0 {
            write(b"server: reply failed\n");
            unsafe {
                sys3(SYS_EXIT, 3, 0, 0);
            }
        }
    }
    write(b"server: served 5 requests\n");
    unsafe {
        sys3(SYS_EXIT, 0, 0, 0);
    }
    loop {}
}

/// 隔离性探针：用户态直接写内核地址（应触发 #PF 并被内核杀死）
fn probe_main() -> ! {
    write(b"probe: about to write kernel address 0x100000\n");
    unsafe {
        core::ptr::write_volatile(0x10_0000 as *mut u64, 0xDEAD_BEEF);
    }
    // 如果能走到这里，说明隔离失败
    write(b"probe: ISOLATION BROKEN (write to kernel memory succeeded)\n");
    unsafe {
        sys3(SYS_EXIT, 9, 0, 0);
    }
    loop {}
}


// ---------------------------------------------------------------- 用户态键盘驱动
// 证明三件事：端口 out/in 可用、设备显存可映射并读写、物理中断能被用户态等待与确认。

fn hex2(v: u64) -> [u8; 2] {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let hi = (v >> 4) & 0xF;
    let lo = v & 0xF;
    [HEX[hi as usize], HEX[lo as usize]]
}

/// 经 COM1 串口寄存器直接输出（走端口 out，不经过内核打印通道）
fn com1_write(slot: u64, s: &[u8]) {
    for &b in s {
        // 等发送保持寄存器空：LSR(0x3FD) bit5
        let mut spin = 0u32;
        loop {
            let lsr = unsafe { sys3(SYS_PORT_IN, slot, 0x3FD, 1) };
            if lsr & 0x20 != 0 || lsr == 0xFFFF_FFFF {
                break;
            }
            spin += 1;
            if spin > 100_000 {
                break;
            }
        }
        unsafe {
            sys4(SYS_PORT_OUT, slot, 0x3F8, 1, b as u64);
        }
    }
}

fn driver_main() -> ! {
    write(b"driver: start\n");

    // I/O 端口：直接驱动 COM1 发一行（不经过内核打印通道）
    com1_write(2, b"\r\n[drv] port out probe\r\n");
    write(b"driver: port out ok\n");

    // 中断抽象：等待键盘 IRQ1
    write(b"driver: waiting for keyboard irq\n");
    let line = unsafe { sys3(SYS_IRQ_WAIT, 0, 0, 0) };

    let mut out = [0u8; 96];
    let mut n = 0usize;
    for &b in b"driver: irq=" {
        out[n] = b;
        n += 1;
    }
    out[n] = b'0' + (line % 10) as u8;
    n += 1;
    for &b in b" scancode=0x" {
        out[n] = b;
        n += 1;
    }
    let sc = unsafe { sys3(SYS_PORT_IN, 1, 0x60, 1) };
    let h = hex2(sc);
    out[n] = h[0];
    n += 1;
    out[n] = h[1];
    n += 1;
    out[n] = b'\n';
    n += 1;
    write(&out[..n]);

    unsafe {
        sys3(SYS_IRQ_ACK, 0, 0, 0);
    }

    // 此时 root/server 已退出，独占串口，可以整行写出（便于自动化断言）
    com1_write(2, b"[drv] COM1 via port OUT OK\r\n");
    write(b"driver: com1 line sent\n");
    write(b"driver: done\n");
    unsafe {
        sys3(SYS_EXIT, 0, 0, 0);
    }
    loop {}
}

struct SerW;
impl core::fmt::Write for SerW {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for &b in s.as_bytes() {
            unsafe {
                sys4(SYS_DEBUG_WRITE, &b as *const u8 as u64, 1, 0, 0);
            }
        }
        Ok(())
    }
}

#[panic_handler]
fn panic_handler(info: &PanicInfo) -> ! {
    write(b"init: PANIC: ");
    let _ = core::fmt::write(
        &mut SerW,
        format_args!("{} @ {}:{}", info.message(), info.location().map(|l| l.file()).unwrap_or("?"), info.location().map(|l| l.line()).unwrap_or(0)),
    );
    write(b"\n");
    unsafe {
        sys3(SYS_EXIT, 4, 0, 0);
    }
    loop {}
}

#[no_mangle]
pub unsafe extern "C" fn memcpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    let mut i = 0usize;
    while i < n {
        core::ptr::write_volatile(dst.add(i), core::ptr::read_volatile(src.add(i)));
        i += 1;
    }
    dst
}

#[no_mangle]
pub unsafe extern "C" fn memset(dst: *mut u8, c: i32, n: usize) -> *mut u8 {
    let mut i = 0usize;
    while i < n {
        core::ptr::write_volatile(dst.add(i), c as u8);
        i += 1;
    }
    dst
}

#[no_mangle]
pub unsafe extern "C" fn memmove(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    memcpy(dst, src, n)
}

#[no_mangle]
pub unsafe extern "C" fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    let mut i = 0usize;
    while i < n {
        let x = core::ptr::read_volatile(a.add(i));
        let y = core::ptr::read_volatile(b.add(i));
        if x != y {
            return (x as i32) - (y as i32);
        }
        i += 1;
    }
    0
}
