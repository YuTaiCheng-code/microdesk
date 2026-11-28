#![no_std]
#![no_main]
#![allow(static_mut_refs)]
#![allow(dead_code)]

#[macro_use]
mod io;

mod arch;
mod ahci;
mod block;
mod pci;
mod nvme;
mod fat;
mod exfat;
mod volume;
mod netq;
mod sock;
mod ata;
mod boot;
mod cap;
mod elf;
mod fb;
mod frame;
mod fs;
mod ipc;
mod irq;
mod mb2;
mod paging;
mod proc;
mod pipe;
mod syscall;
mod sysdisk;
mod vfs;

use core::panic::PanicInfo;

use cap::{
    Cap, RIGHT_ACK, CapKind, RIGHT_IN, RIGHT_MAP_R, RIGHT_MAP_W, RIGHT_OUT, RIGHT_RECV, RIGHT_SEND,
    RIGHT_WAIT,
};

const MB2_MAGIC: u32 = 0x36d7_6289;

#[no_mangle]
pub extern "C" fn kmain(magic: u32, info: u32) -> ! {
    io::serial_init();
    kprint!("\n");
    kprint!("===============================================\n");
    kprint!(" rust microkernel / x86_64 / multiboot2\n");
    kprint!("===============================================\n");
    kprint!("[kernel] multiboot2 magic={:#x} info={:#x}\n", magic, info as u64);

    if magic != MB2_MAGIC {
        kprint!("[kernel] FATAL: bad multiboot2 magic\n");
        io::halt();
    }

    let bi = mb2::parse(info as u64);
    kprint!("[kernel] memory map regions: {}\n", bi.region_count);
    for i in 0..bi.region_count.min(8) {
        let r = bi.regions[i];
        kprint!(
            "[kernel]   region base={:#x} len={:#x} type={}\n",
            r.base,
            r.len,
            r.kind
        );
    }
    kprint!("[kernel] modules: {}\n", bi.module_count);
    for i in 0..bi.module_count {
        let m = bi.modules[i];
        kprint!(
            "[kernel]   module [{:#x}, {:#x}) cmdline=\"{}\"\n",
            m.start,
            m.end,
            core::str::from_utf8(&m.cmdline[..m.cmdline_len]).unwrap_or("?")
        );
    }

    match bi.fb {
        Some(f) => kprint!(
            "[kernel] framebuffer: {:#x} {}x{}x{} pitch={}\n",
            f.addr, f.width, f.height, f.bpp, f.pitch
        ),
        None => kprint!("[kernel] WARNING: GRUB did not provide a framebuffer\n"),
    }
    fb::init(bi.fb);

    frame::init(&bi);
    let free = frame::free_frames();
    kprint!(
        "[kernel] frame allocator: {} free frames ({} MiB)\n",
        free,
        free * 4 / 1024
    );

    arch::init();
    kprint!("[kernel] GDT/TSS/IDT/PIC/PIT ready (preemptive, 100 Hz)\n");

    if bi.module_count == 0 {
        kprint!("[kernel] FATAL: no GRUB module (init.elf missing)\n");
        proc::shutdown_fail("init.elf not loaded by GRUB");
    }

    let init_mod = bi.modules[0];

    // 两个端点：请求通道 / 应答通道
    let ep_req = match ipc::create() {
        Some(v) => v,
        None => proc::shutdown_fail("cannot create endpoint"),
    };
    let ep_rep = match ipc::create() {
        Some(v) => v,
        None => proc::shutdown_fail("cannot create endpoint"),
    };
    kprint!("[kernel] endpoints: request={} reply={}\n", ep_req, ep_rep);

    // pid 1: root （请求方）
    let root_caps = [
        (
            0usize,
            Cap {
                kind: CapKind::Endpoint(ep_req),
                rights: RIGHT_SEND,
            },
        ),
        (
            1usize,
            Cap {
                kind: CapKind::Endpoint(ep_rep),
                rights: RIGHT_RECV,
            },
        ),
    ];
    match proc::spawn(b"root", &init_mod, 0, &root_caps) {
        Ok(_) => {}
        Err(e) => {
            kprint!("[kernel] FATAL: spawn root failed: {}\n", e);
            proc::shutdown_fail("spawn root failed");
        }
    }

    // pid 2: server （应答方）
    let server_caps = [
        (
            0usize,
            Cap {
                kind: CapKind::Endpoint(ep_req),
                rights: RIGHT_RECV,
            },
        ),
        (
            1usize,
            Cap {
                kind: CapKind::Endpoint(ep_rep),
                rights: RIGHT_SEND,
            },
        ),
    ];
    match proc::spawn(b"server", &init_mod, 1, &server_caps) {
        Ok(_) => {}
        Err(e) => {
            kprint!("[kernel] FATAL: spawn server failed: {}\n", e);
            proc::shutdown_fail("spawn server failed");
        }
    }

    // pid 3: 隔离性探针（无任何能力），尝试写内核内存，必须被内核杀死
    match proc::spawn(b"probe", &init_mod, 2, &[]) {
        Ok(_) => {}
        Err(e) => {
            kprint!("[kernel] FATAL: spawn probe failed: {}\n", e);
            proc::shutdown_fail("spawn probe failed");
        }
    }

    // pid 4: 用户态驱动（键盘）：持有中断线 1、PS/2 端口 0x60、COM1 端口、VGA 显存
    let driver_caps = [
        (0usize, Cap::irq(1, RIGHT_WAIT | RIGHT_ACK)),
        (1usize, Cap::port(0x60, 4, RIGHT_IN | RIGHT_OUT)),
        (2usize, Cap::port(0x3F8, 8, RIGHT_IN | RIGHT_OUT)),
    ];
    match proc::spawn(b"driver", &init_mod, 3, &driver_caps[..0]) {
        Ok(_) => {}
        Err(e) => {
            kprint!("[kernel] FATAL: spawn driver failed: {}\n", e);
            proc::shutdown_fail("spawn driver failed");
        }
    }

    // 块设备 + 文件系统（GUI 的 shell 通过 FS_* 系统调用使用）
    let disk = ata::init();
    kprint!("[kernel] ata: primary master {}\n", if disk { "present" } else { "absent" });
    let _ = sysdisk::init();
    // 把 init.elf 镜像落盘一份（/init.elf），供 execve 演示应用从磁盘读回来执行
    if vfs::stat(b"init.elf") < 0 {
        let m = &bi.modules[0];
        let img = unsafe {
            core::slice::from_raw_parts(m.start as *const u8, (m.end - m.start) as usize)
        };
        let n = vfs::write(b"init.elf", img);
        kprint!("[kernel] staged init.elf on disk: {} bytes\n", n);
    }
    // 系统盘多级目录自检：docs/notes/hello.txt，直接走真 FAT 路径解析
    {
        let w = vfs::write(b"docs/notes/hello.txt", b"nested dirs on fat");
        let mut buf = [0u8; 64];
        let r = vfs::read(b"docs/notes/hello.txt", &mut buf);
        let n = vfs::list_dir(b"docs/notes", 0);
        kprint!(
            "[fs-test] fat={} write={} read={} list0={}\n",
            vfs::is_fat() as u8,
            w,
            r,
            match n { Some((_, l, sz, d)) => (l as i32) + sz as i32 + d as i32, None => -1 }
        );
    }
    // PCI 上的现代存储：AHCI(SATA) / NVMe，各自探测文件系统
    if ahci::init() {
        kprint!("[kernel] ahci: present, sectors={}\n", ahci::sectors());
    } else {
        kprint!("[kernel] ahci: absent\n");
    }
    if nvme::init() {
        kprint!("[kernel] nvme: present, sectors={}\n", nvme::sectors());
    } else {
        kprint!("[kernel] nvme: absent\n");
    }
    volume::init();
    if fs::ready() {
        kprint!(
            "[kernel] fs: ready, files={}, formatted={}\n",
            fs::file_count(),
            if fs::formatted() { "yes" } else { "no" }
        );
    } else {
        kprint!("[kernel] fs: unavailable (no disk)\n");
    }

    // 桌面 <-> C shell 的两个端点（bsh 是独立 ring3 进程，跑 C + libcmini）
    let ep_in = match ipc::create() {
        Some(v) => v,
        None => proc::shutdown_fail("cannot create endpoint"),
    };
    let ep_out = match ipc::create() {
        Some(v) => v,
        None => proc::shutdown_fail("cannot create endpoint"),
    };
    kprint!("[kernel] shell endpoints: in={} out={}\n", ep_in, ep_out);

    // pid 5: 图形桌面（窗口管理器 + 任务栏 + shell + 设备驱动全部在用户态）
    //   caps: 键盘端口/中断、PS2 控制口、RTC、帧缓冲、NE2000 端口
    let mut gui_caps: [(usize, Cap); 8] = [
        (0, Cap::port(0x60, 4, RIGHT_IN | RIGHT_OUT)),
        (1, Cap::irq(1, RIGHT_WAIT | RIGHT_ACK)),
        (2, Cap::port(0x64, 1, RIGHT_IN | RIGHT_OUT)),
        (3, Cap::port(0x70, 2, RIGHT_IN | RIGHT_OUT)),
        (4, Cap::port(0x300, 32, RIGHT_IN | RIGHT_OUT)),
        (5, Cap::mem(0xFD00_0000, 0x1000, RIGHT_MAP_R | RIGHT_MAP_W)),
        (6, Cap { kind: CapKind::Endpoint(ep_in), rights: RIGHT_SEND }),
        (7, Cap { kind: CapKind::Endpoint(ep_out), rights: RIGHT_RECV }),
    ];
    // 帧缓冲能力：用 GRUB 报告的真实地址替换占位项
    let mut gui_cap_count = 8usize;
    if let Some(f) = bi.fb {
        let pa = f.addr & !0xFFFu64;
        let raw_len = (f.pitch as u64) * (f.height as u64) + (f.addr - pa);
        let len = (raw_len + 0xFFF) & !0xFFFu64;
        if pa < 0x1000_0000 {
            kprint!("[kernel] FATAL: framebuffer {:#x} inside low RAM\n", pa);
        }
        gui_caps[5] = (5, Cap::mem(pa, len, RIGHT_MAP_R | RIGHT_MAP_W));
        gui_cap_count = 8;
    } else {
        kprint!("[kernel] FATAL: no framebuffer tag\n");
        proc::shutdown_fail("no framebuffer");
    }
    match proc::spawn(b"gui", &init_mod, 4, &gui_caps[..gui_cap_count]) {
        Ok(_) => {}
        Err(e) => {
            kprint!("[kernel] FATAL: spawn gui failed: {}\n", e);
            proc::shutdown_fail("spawn gui failed");
        }
    }

    // pid 6: bsh —— C 写的 shell（libcmini），通过端点与桌面交换命令行/输出
    let bsh_caps = [
        (0usize, Cap { kind: CapKind::Endpoint(ep_in), rights: RIGHT_RECV }),
        (1usize, Cap { kind: CapKind::Endpoint(ep_out), rights: RIGHT_SEND }),
    ];
    if bi.module_count >= 2 {
        let bsh_mod = bi.modules[1];
        match proc::spawn(b"bsh", &bsh_mod, 5, &bsh_caps) {
            Ok(_) => {}
            Err(e) => kprint!("[kernel] warn: spawn bsh failed: {}\n", e),
        }
    } else {
        kprint!("[kernel] warn: no bsh.elf module (C shell disabled)\n");
    }

    proc::set_app_module(bi.modules[0].start, bi.modules[0].end);
    // pid 7: app —— 纯用户态应用，只经 /dev/wm、/dev/wme 向图形服务器开窗
    if bi.module_count >= 1 {
        match proc::spawn(b"calc", &bi.modules[0], 6, &[]) {
            Ok(_) => {}
            Err(e) => kprint!("[kernel] warn: spawn app failed: {}\n", e),
        }
    }

    // Paint / Notepad 不预启动：由 shell 的 fork+execve 按需拉起

    // pid 9: forkdemo —— 验证 fork/wait 语义（父进程拿到子 pid，子进程返回 0 并 exit）
    if bi.module_count >= 1 {
        match proc::spawn(b"paint", &bi.modules[0], 7, &[]) { Ok(_) => {}, Err(e) => kprint!("[kernel] warn: spawn paint failed: {}\n", e) }
    }
    if bi.module_count >= 1 {
        match proc::spawn(b"note", &bi.modules[0], 10, &[]) { Ok(_) => {}, Err(e) => kprint!("[kernel] warn: spawn exectest failed: {}\n", e) }
        match proc::spawn(b"dyn", &bi.modules[0], 12, &[]) { Ok(_) => {}, Err(e) => kprint!("[kernel] warn: spawn dyn failed: {}\n", e) }
    }
    if bi.module_count >= 1 {
        match proc::spawn(b"fork", &bi.modules[0], 8, &[]) {
            Ok(_) => {}
            Err(e) => kprint!("[kernel] warn: spawn forkdemo failed: {}\n", e),
        }
    }


    crate::vfs::wm_init();
    kprint!("[kernel] wm canary set\n");
    kprint!("[kernel] system calls: 53 (IPC 3 + dev 5 + fs 5 + fd 5 + fb/time 4 + misc)\n");

    // 用户态测试：root 发 5 次请求，server 回 5 次应答，probe 触发越权访问，driver 验证设备，
    // 最后 gui 接管键盘/屏幕，进入桌面。
    proc::start()
}

#[panic_handler]
fn panic_handler(info: &PanicInfo) -> ! {
    kprint!("\n[kernel] PANIC: {}\n", info);
    loop {
        unsafe {
            core::arch::asm!("cli; hlt", options(nomem, nostack, preserves_flags));
        }
    }
}

/* ---- 编译器内置函数的兜底实现（no_std 裸机链接时常被引用） ---- */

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
pub unsafe extern "C" fn memmove(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    if (dst as usize) < (src as usize) {
        let mut i = 0usize;
        while i < n {
            core::ptr::write_volatile(dst.add(i), core::ptr::read_volatile(src.add(i)));
            i += 1;
        }
    } else {
        let mut i = n;
        while i > 0 {
            i -= 1;
            core::ptr::write_volatile(dst.add(i), core::ptr::read_volatile(src.add(i)));
        }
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

#[no_mangle]
pub unsafe extern "C" fn bcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    memcmp(a, b, n)
}
