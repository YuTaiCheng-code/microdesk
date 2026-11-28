//! 进程、地址空间、调度器与陷阱分发。

use core::arch::asm;
use core::mem::size_of;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use crate::arch;
use crate::cap::{Cap, Cspace};
use crate::elf;
use crate::frame;
use crate::io::{halt, outw};
use crate::ipc::{endpoints, Msg, MSG_LEN};
use crate::kprint;
use crate::mb2::Module;
use crate::paging;

pub const MAX_PROCS: usize = 16;
pub const KSTACK_FRAMES: usize = 4;
pub const KSTACK_SIZE: u64 = KSTACK_FRAMES as u64 * 4096;

pub const USER_BASE: u64 = 0x4000_0000;
pub const USER_WINDOW: u64 = 0x0040_0000; // 4 MiB
pub const USER_END: u64 = USER_BASE + USER_WINDOW;

/// 共享对象(.so)窗口：落在镜像窗口尾部（1 MiB 内靠后的 256 KiB），
/// 镜像实际装载末尾目前约 0x400B_D4F8，两者不重叠。
pub const USER_SO_BASE: u64 = 0x400C_0000;
pub const USER_SO_SIZE: u64 = 0x0004_0000;

/// 镜像只映射前 1 MiB；再单独映射栈区；中间留空给设备 MMIO。
pub const USER_IMAGE_WINDOW: u64 = 0x0010_0000;
/// 用户栈 16 KiB（GUI 的画图和命令处理都比较吃栈）
pub const USER_STACK_PAGES: u64 = 4;
pub const USER_STACK_SIZE: u64 = USER_STACK_PAGES * 0x1000;
/// 设备 MMIO 可映射区间 [USER_DEV_BASE, USER_DEV_LIMIT)
pub const USER_DEV_BASE: u64 = 0x4010_0000;
pub const USER_DEV_LIMIT: u64 = USER_END - USER_STACK_SIZE;

pub const CS_USER_CODE: u64 = 0x23;
pub const CS_USER_DATA: u64 = 0x1B;
pub const RFLAGS_USER: u64 = 0x202;

/// 与 isr_common 中压栈顺序严格一致（低地址在前）。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TrapFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

impl TrapFrame {
    pub const EMPTY: TrapFrame = TrapFrame {
        r15: 0, r14: 0, r13: 0, r12: 0, r11: 0, r10: 0, r9: 0, r8: 0,
        rbp: 0, rsi: 0, rdi: 0, rdx: 0, rcx: 0, rbx: 0, rax: 0,
        vector: 0, error: 0, rip: 0, cs: 0, rflags: 0, rsp: 0, ss: 0,
    };
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    Unused,
    Runnable,
    BlockedSend,
    BlockedRecv,
    /// 等待中断线：blocked_ep 里存线号
    BlockedIrq,
    /// 睡到某个 tick（wake_at）
    BlockedSleep,
    Exited,
}

/// Unix 式文件描述符：进程私有的打开文件表项。
pub const NFDS: usize = 8;

#[derive(Clone, Copy)]
pub struct Fd {
    pub used: bool,
    pub pos: u64,
    pub size: u64,
    pub flags: u8,
    pub name: [u8; 32],
    pub nlen: u8,
    /// 0 = 普通文件；1 = 管道读端；2 = 管道写端
    pub kind: u8,
    /// 管道编号（kind != 0 时有效）
    pub pipe: u8,
}

impl Fd {
    pub const EMPTY: Fd = Fd {
        used: false,
        pos: 0,
        size: 0,
        flags: 0,
        name: [0u8; 32],
        nlen: 0,
        kind: 0,
        pipe: 0,
    };
}

#[derive(Clone, Copy)]
pub struct Proc {
    pub pid: usize,
    /// 父进程 pid（fork 用；0 = 内核创建）
    pub ppid: usize,
    pub pml4: u64,
    pub kstack_base: u64,
    pub kstack_top: u64,
    pub saved_rsp: u64,
    pub cspace: Cspace,
    pub blocked_ep: usize,
    pub blocked_buf: u64,
    pub pending_msg: Msg,
    pub has_pending: bool,
    pub last_sender: usize,
    pub exit_code: i64,
    pub ticks: u64,
    /// 定时唤醒的绝对 tick（0 = 无）；由 PIT 处理程序检查
    pub wake_at: u64,
    pub name: [u8; 8],
    /// 打开文件表（fd 3..10 对应下标 0..7，0/1/2 留给控制台）
    pub fds: [Fd; NFDS],
}

impl Proc {
    pub const EMPTY: Proc = Proc {
        pid: 0,
        ppid: 0,
        pml4: 0,
        kstack_base: 0,
        kstack_top: 0,
        saved_rsp: 0,
        cspace: Cspace::EMPTY,
        blocked_ep: 0,
        blocked_buf: 0,
        pending_msg: Msg::EMPTY,
        has_pending: false,
        last_sender: 0,
        exit_code: 0,
        ticks: 0,
        wake_at: 0,
        name: [0; 8],
        fds: [Fd::EMPTY; NFDS],
    };
}

static mut PROCS: [Proc; MAX_PROCS] = [Proc::EMPTY; MAX_PROCS];

/// 进程状态单独放在原子数组里。
/// 原因：状态会被中断处理程序（异步、编译器看不见）修改，放在普通 `static mut`
/// 字段里时优化器会缓存读取，实测导致空闲循环永远看不到"被唤醒"。原子访问
/// 有明确的内存序语义，编译器不得消除或缓存。
static STATES: [AtomicU8; MAX_PROCS] = [const { AtomicU8::new(0) }; MAX_PROCS];
static mut CURRENT: usize = usize::MAX;
static mut QUANTUM: u64 = 5;
static mut IPC_DELIVERED: u64 = 0;
static IN_IDLE: AtomicBool = AtomicBool::new(false);

/// 中断唤醒：只唤醒等待该线的那个进程，返回码 = 线号。
pub fn wake_from_irq(idx: usize, line: u8) {
    if state_of(idx) != State::BlockedIrq {
        return;
    }
    let ps = procs();
    ps[idx].blocked_ep = 0;
    ps[idx].wake_at = 0;
    let fr = ps[idx].saved_rsp as *mut TrapFrame;
    unsafe {
        (*fr).rax = line as u64;
    }
    set_state(idx, State::Runnable);
}

pub fn note_ipc() {
    unsafe {
        IPC_DELIVERED += 1;
    }
}

pub fn ipc_delivered() -> u64 {
    unsafe { IPC_DELIVERED }
}

extern "C" {
    fn restore_frame(frame: *const TrapFrame) -> !;
}

/// 进程状态由中断处理程序与系统调用共同修改，而编译器看不到中断里的那次写，
/// 用普通引用读写会被优化器缓存成"陈旧值"（实测导致空闲循环永远看不到唤醒）。
/// 因此调度相关的状态读写一律走 volatile。
#[inline]
pub fn state_of(i: usize) -> State {
    match STATES[i].load(Ordering::SeqCst) {
        0 => State::Unused,
        1 => State::Runnable,
        2 => State::BlockedSend,
        3 => State::BlockedRecv,
        4 => State::BlockedIrq,
        6 => State::BlockedSleep,
        _ => State::Exited,
    }
}

#[inline]
pub fn set_state(i: usize, s: State) {
    let v = match s {
        State::Unused => 0,
        State::Runnable => 1,
        State::BlockedSend => 2,
        State::BlockedRecv => 3,
        State::BlockedIrq => 4,
        State::Exited => 5,
        State::BlockedSleep => 6,
    };
    STATES[i].store(v, Ordering::SeqCst);
}

pub fn procs() -> &'static mut [Proc; MAX_PROCS] {
    unsafe { &mut *core::ptr::addr_of_mut!(PROCS) }
}

pub fn current() -> Option<usize> {
    unsafe { if CURRENT == usize::MAX { None } else { Some(CURRENT) } }
}

pub fn current_proc() -> &'static mut Proc {
    let i = current().expect("no current process");
    &mut procs()[i]
}

pub fn repeat_byte(name: &[u8]) -> [u8; 8] {
    let mut out = [0u8; 8];
    for i in 0..8 {
        out[i] = if i < name.len() { name[i] } else { b' ' };
    }
    out
}

fn read_cr2() -> u64 {
    let v: u64;
    unsafe {
        asm!("mov {}, cr2", out(reg) v, options(nomem, nostack, preserves_flags));
    }
    v
}

/// 切换当前进程：CR3 + TSS.RSP0
pub fn set_current(idx: usize) {
    let p = procs()[idx];
    unsafe {
        CURRENT = idx;
    }
    paging::set_cr3(p.pml4);
    arch::set_rsp0(p.kstack_top);
}

pub fn user_ptr_ok(ptr: u64, len: u64) -> bool {
    if ptr < USER_BASE {
        return false;
    }
    match ptr.checked_add(len) {
        Some(end) => end <= USER_END,
        None => false,
    }
}

pub fn copy_from_user(dst: &mut [u8], src: u64) -> bool {
    if !user_ptr_ok(src, dst.len() as u64) {
        return false;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(src as *const u8, dst.as_mut_ptr(), dst.len());
    }
    true
}

/// 在**目标进程**的地址空间里写它的用户内存（跨进程投递消息时必须用这个）。
pub fn copy_to_user_in(target_idx: usize, dst: u64, src: &[u8]) -> bool {
    if !user_ptr_ok(dst, src.len() as u64) {
        return false;
    }
    let target = procs()[target_idx].pml4;
    if target == 0 {
        return false;
    }
    let saved = paging::cr3();
    if target != saved {
        paging::set_cr3(target);
    }
    let ok = copy_to_user(dst, src);
    if target != saved {
        paging::set_cr3(saved);
    }
    ok
}

pub fn copy_to_user(dst: u64, src: &[u8]) -> bool {
    if !user_ptr_ok(dst, src.len() as u64) {
        return false;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(src.as_ptr(), dst as *mut u8, src.len());
    }
    true
}

static mut APP_MOD_START: u64 = 0;
static mut APP_MOD_END: u64 = 0;
pub fn set_app_module(start: u64, end: u64) { unsafe { APP_MOD_START = start; APP_MOD_END = end; } }
pub fn app_module() -> crate::mb2::Module {
    let (s0, e0) = unsafe { (APP_MOD_START, APP_MOD_END) };
    crate::mb2::Module { start: s0, end: e0, cmdline: [0; 32], cmdline_len: 0 }
}

pub fn spawn(
    name: &[u8],
    module: &Module,
    arg: u64,
    caps: &[(usize, Cap)],
) -> Result<usize, &'static str> {
    let slot = {
        let ps = procs();
        let mut found = None;
        for i in 0..MAX_PROCS {
            if state_of(i) == State::Unused {
                found = Some(i);
                break;
            }
        }
        found.ok_or("no free process slot")?
    };

    let pml4 = paging::new_address_space().ok_or("cannot allocate address space")?;
    elf::map_window(pml4, USER_BASE, USER_IMAGE_WINDOW)?;
    // 用户栈：地址空间顶部的 4 页（栈向下生长）
    for i in 1..=USER_STACK_PAGES {
        let pa = frame::alloc().ok_or("no stack page")?;
        frame::zero(pa);
        if !paging::map(
            pml4,
            USER_END - i * 0x1000,
            pa,
            paging::PTE_W | paging::PTE_U | paging::PTE_NX,
        ) {
            return Err("map stack failed");
        }
    }
    let loaded = elf::load(pml4, module.start, module.end, USER_BASE, USER_IMAGE_WINDOW)?;

    let kstack_base = frame::alloc_contiguous(KSTACK_FRAMES).ok_or("no kernel stack")?;
    let kstack_top = kstack_base + KSTACK_SIZE;

    // 伪造一个"从未运行过"的陷阱帧：直接 iretq 进入 ring3
    let frame_ptr = (kstack_top - size_of::<TrapFrame>() as u64) as *mut TrapFrame;
    unsafe {
        core::ptr::write_bytes(frame_ptr as *mut u8, 0, size_of::<TrapFrame>());
        let f = &mut *frame_ptr;
        f.rip = loaded.entry;
        f.cs = CS_USER_CODE;
        f.ss = CS_USER_DATA;
        f.rflags = RFLAGS_USER;
        f.rsp = USER_END - 16;
        f.rdi = arg;
    }

    let ps = procs();
    let mut cspace = Cspace::EMPTY;
    let mut cap_count = 0usize;
    for &(idx, cap) in caps {
        if cspace.insert_at(idx, cap) {
            cap_count += 1;
        }
    }

    ps[slot] = Proc {
        pid: slot + 1,
        ppid: 0,
        pml4,
        kstack_base,
        kstack_top,
        saved_rsp: frame_ptr as u64,
        cspace,
        blocked_ep: 0,
        blocked_buf: 0,
        pending_msg: Msg::EMPTY,
        has_pending: false,
        last_sender: 0,
        exit_code: 0,
        ticks: 0,
        wake_at: 0,
        name: repeat_byte(name),
        fds: [Fd::EMPTY; NFDS],
    };

    set_state(slot, State::Runnable);

    kprint!(
        "[kernel] spawn \"{}\" pid={} entry={:#x} image_end={:#x} caps={}\n",
        core::str::from_utf8(&ps[slot].name[..]).unwrap_or("?"),
        ps[slot].pid,
        loaded.entry,
        loaded.image_end,
        cap_count
    );

    Ok(slot)
}

/// 启动第一个可运行进程
/// 复制当前进程（eager 拷贝用户页，先不做 COW）。
/// 子进程从系统调用返回 0，父进程得到子进程 pid。
pub fn fork(cur: usize, frame: *mut TrapFrame) -> i64 {
    let slot = {
        let ps = procs();
        let mut found = None;
        for i in 0..MAX_PROCS {
            if state_of(i) == State::Unused {
                found = Some(i);
                break;
            }
        }
        match found { Some(i) => i, None => return -1 }
    };
    let ppml4 = procs()[cur].pml4;
    let pml4 = match paging::new_address_space() {
        Some(p) => p,
        None => return -1,
    };
    let mut va = USER_BASE;
    while va < USER_END {
        if let Some(pte_ptr) = paging::walk(ppml4, va) {
            let pte = unsafe { *pte_ptr };
            if pte & paging::PTE_P != 0 && pte & paging::PTE_U != 0 {
                let pa = pte & 0x000F_FFFF_FFFF_F000;
                let flags = (pte & 0xFFF) & !paging::PTE_P;
                if va >= USER_DEV_BASE {
                    // 设备 MMIO：共享物理页，不复制
                    paging::map(pml4, va, pa, flags);
                } else {
                    let np = match frame::alloc() { Some(f) => f, None => return -1 };
                    unsafe { core::ptr::copy_nonoverlapping(pa as *const u8, np as *mut u8, 4096) };
                    paging::map(pml4, va, np, flags);
                }
            }
        }
        va += 4096;
    }

    let kstack = match frame::alloc_contiguous(KSTACK_FRAMES) {
        Some(k) => k,
        None => return -1,
    };
    let ktop = kstack + KSTACK_SIZE;
    let child_frame = (ktop - core::mem::size_of::<TrapFrame>() as u64) as *mut TrapFrame;
    unsafe {
        core::ptr::copy_nonoverlapping(frame as *const TrapFrame, child_frame, 1);
        (*child_frame).rax = 0; // fork 在子进程里返回 0
    }

    let parent = procs()[cur];
    for f in parent.fds.iter() {
        if f.used && f.kind == 1 {
            let p = crate::pipe::ps_mut();
            p[f.pipe as usize].readers += 1;
        } else if f.used && f.kind == 2 {
            let p = crate::pipe::ps_mut();
            p[f.pipe as usize].writers += 1;
        }
    }
    let newpid = slot + 1;
    let mut child = parent;
    child.pid = newpid;
    child.ppid = parent.pid;
    child.pml4 = pml4;
    child.kstack_base = kstack;
    child.kstack_top = ktop;
    child.saved_rsp = child_frame as u64;
    child.exit_code = 0;
    child.ticks = 0;
    child.wake_at = 0;
    child.has_pending = false;
    child.blocked_ep = usize::MAX;
    child.name = repeat_byte(b"fork");
    procs()[slot] = child;
    set_state(slot, State::Runnable);
    newpid as i64
}

/// 用内存里的 ELF 镜像替换当前进程（execve）。
pub fn execve(cur: usize, frame: *mut TrapFrame, image: &[u8], arg: u64, opt: &[u8]) -> i64 {
    // 用一套全新的地址空间装载映像：与 spawn 完全同构，避免"原地重载"把
    // 老进程的空间搞成半新半旧（那正是 WM 请求队列读写不一致的来源）。
    let pml4 = match paging::new_address_space() {
        Some(p) => p,
        None => return -1,
    };
    if elf::map_window(pml4, USER_BASE, USER_IMAGE_WINDOW).is_err() {
        return -12;
    }
    for i in 1..=USER_STACK_PAGES {
        let pa = match frame::alloc() {
            Some(f) => f,
            None => return -1,
        };
        frame::zero(pa);
        if !paging::map(
            pml4,
            USER_END - i * 0x1000,
            pa,
            paging::PTE_W | paging::PTE_U | paging::PTE_NX,
        ) {
            return -13;
        }
    }
    let loaded = match elf::load(
        pml4,
        image.as_ptr() as u64,
        image.as_ptr() as u64 + image.len() as u64,
        USER_BASE,
        USER_IMAGE_WINDOW,
    ) {
        Ok(l) => l,
        Err(e) => { kprint!("[execve] load err: {}\n", e); return -8; }
    };
    kprint!("[execve] loaded entry={:#x} arg={} cr3={:#x}\n", loaded.entry, arg, pml4);
    // 可选参数串放进新栈的顶部（USER_END-96），入口第二个参数(rsi)指向它。
    // 必须切到新地址空间之后再写，否则写进的是旧进程的栈。
    let optva = USER_END - 96;
    unsafe {
        let f = &mut *frame;
        f.rip = loaded.entry;
        f.rsp = USER_END - 16;
        f.rax = 0;
        f.rdi = arg;
        f.rsi = if opt.len() > 0 { optva } else { 0 };
        f.rdx = 0;
    }
    procs()[cur].pml4 = pml4;
    paging::set_cr3(pml4);
    if opt.len() > 0 {
        let q = optva as *mut u8;
        unsafe {
            for i in 0..opt.len() { *q.add(i) = opt[i]; }
            *q.add(opt.len()) = 0u8;
        }
    }
    0
}

pub fn start() -> ! {
    let idx = {
        let ps = procs();
        let mut found = None;
        for i in 0..MAX_PROCS {
            if state_of(i) == State::Runnable {
                found = Some(i);
                break;
            }
        }
        found.expect("no runnable process")
    };
    set_current(idx);
    let frame = procs()[idx].saved_rsp as *const TrapFrame;
    kprint!("[kernel] entering user mode: pid={}\n", procs()[idx].pid);
    #[allow(unused_unsafe)]
    unsafe {
        core::arch::asm!("sti", options(nomem, nostack, preserves_flags));
    }
    unsafe { restore_frame(frame) }
}

fn poweroff(code: u32) -> ! {
    // QEMU isa-debug-exit: exit code = (value << 1) | 1
    unsafe {
        outw(0xf4, code as u16);
    }
    halt()
}

fn shutdown(reason: &str, ok: bool) -> ! {
    let ps = procs();
    kprint!("\n[kernel] ===== shutdown: {} =====\n", reason);
    kprint!("[kernel] free frames: {}\n", frame::free_frames());
    kprint!("[kernel] ipc messages delivered: {}\n", ipc_delivered());
    crate::irq::print_stats();
    for i in 0..MAX_PROCS {
        if ps[i].pid != 0 {
            kprint!(
                "[kernel] pid {} name=\"{}\" state={} exit={}\n",
                ps[i].pid,
                core::str::from_utf8(&ps[i].name[..]).unwrap_or("?"),
                match state_of(i) {
                    State::Unused => "unused",
                    State::Runnable => "runnable",
                    State::BlockedSend => "blocked-send",
                    State::BlockedRecv => "blocked-recv",
                    State::BlockedIrq => "blocked-irq",
                    State::BlockedSleep => "blocked-sleep",
                    State::Exited => "exited",
                },
                ps[i].exit_code
            );
        }
    }
    if ok {
        kprint!("MICROKERNEL: SELF-TEST OK\n");
        poweroff(0x10)
    } else {
        kprint!("MICROKERNEL: FAILED\n");
        poweroff(0x11)
    }
}

pub fn shutdown_ok() -> ! {
    shutdown("all user tasks finished", true)
}

pub fn shutdown_fail(reason: &str) -> ! {
    shutdown(reason, false)
}

fn fault(frame: &mut TrapFrame) -> ! {
    let cr2 = read_cr2();
    let from_user = frame.cs & 3 == 3;
    kprint!(
        "[kernel] exception vec={} err={:#x} rip={:#x} cr2={:#x} from_user={}\n",
        frame.vector,
        frame.error,
        frame.rip,
        cr2,
        from_user
    );
    if from_user {
        let p = current_proc();
        p.exit_code = -1;
        if let Some(c) = current() {
            set_state(c, State::Exited);
        }
    } else {
        shutdown_fail("kernel exception");
    }
    let next = pick_next(current());
    unsafe { restore_frame(next) }
}

/// PIT 每次 tick 调用：把睡够了的进程唤醒（返回码 -2 = 超时）。
pub fn wake_expired() {
    let now = unsafe { crate::arch::ticks() };
    for i in 0..MAX_PROCS {
        let st = state_of(i);
        if st != State::BlockedSleep && st != State::BlockedIrq {
            continue;
        }
        let p = procs();
        if p[i].wake_at != 0 && now >= p[i].wake_at {
            p[i].wake_at = 0;
            let fr = p[i].saved_rsp as *mut TrapFrame;
            unsafe {
                (*fr).rax = (-2i64) as u64;
            }
            crate::irq::release(i);
            set_state(i, State::Runnable);
        }
    }
}

fn all_exited() -> bool {
    let mut any = false;
    for i in 0..MAX_PROCS {
        let st = state_of(i);
        if st != State::Unused {
            any = true;
            if st != State::Exited {
                return false;
            }
        }
    }
    any
}

fn any_runnable() -> bool {
    for i in 0..MAX_PROCS {
        if state_of(i) == State::Runnable {
            return true;
        }
    }
    false
}

/// 选下一个要恢复的陷阱帧。
///  - 有 Runnable：轮转选一个；
///  - 全部退出：正常关机；
///  - 只剩等待中断的进程：进入空闲（stihltcli 循环），等中断把自己唤醒；
///  - 只剩 IPC 阻塞：死锁，报错。
fn pick_next(cur: Option<usize>) -> *mut TrapFrame {
    loop {
        let start = match cur {
            Some(c) => c + 1,
            None => 0,
        };
        for k in 0..MAX_PROCS {
            let i = (start + k) % MAX_PROCS;
            if state_of(i) == State::Runnable {
                if let Some(c) = cur {
                    if c != i {
                        procs()[c].ticks += 1;
                    }
                }
                set_current(i);
                return procs()[i].saved_rsp as *mut TrapFrame;
            }
        }

        if all_exited() {
            shutdown_ok();
        }

        let mut waiting_irq = false;
        for i in 0..MAX_PROCS {
            if state_of(i) == State::BlockedIrq || state_of(i) == State::BlockedSleep {
                waiting_irq = true;
            }
        }
        if !waiting_irq {
            shutdown_fail("deadlock: all tasks blocked");
        }

        // 空闲：就地等待中断。期间 rust_dispatch 只处理中断源与唤醒，不做调度决策，
        // 因此不会在同一个内核栈上递归调度。
        IN_IDLE.store(true, Ordering::SeqCst);
        loop {
            unsafe {
                core::arch::asm!("sti", options(nomem, nostack));
                core::arch::asm!("hlt", options(nomem, nostack));
                core::arch::asm!("cli", options(nomem, nostack));
            }
            if all_exited() {
                IN_IDLE.store(false, Ordering::SeqCst);
                shutdown_ok();
            }
            if any_runnable() {
                break;
            }
        }
        IN_IDLE.store(false, Ordering::SeqCst);
    }
}

#[no_mangle]
pub extern "C" fn rust_dispatch(frame: *mut TrapFrame) -> *mut TrapFrame {
    let f = unsafe { &mut *frame };
    let cur = current();

    // 空闲态（内核栈上 stihlt 循环）：只处理中断源与唤醒，绝不在这里做调度，
    // 否则会在同一内核栈上递归。
    if IN_IDLE.load(Ordering::SeqCst) {
        match f.vector {
            0x20 => {
                unsafe {
                    crate::io::outb(0x20, 0x20);
                }
                // 空闲期也必须推进全局 tick，否则 sleep/超时永远不会到期
                crate::arch::tick();
                crate::proc::wake_expired();
            }
            0x21..=0x2F => crate::irq::handle((f.vector - 0x20) as u8),
            _ => {}
        }
        return frame;
    }

    if let Some(c) = cur {
        procs()[c].saved_rsp = frame as u64;
    }

    match f.vector {
        0x80 => crate::syscall::handle(f),
        0x21..=0x2F => crate::irq::handle((f.vector - 0x20) as u8),
        0x20 => {
            // PIT tick
            unsafe {
                crate::io::outb(0x20, 0x20);
            }
            crate::arch::tick();
            if let Some(c) = cur {
                procs()[c].ticks += 1;
            }
            crate::proc::wake_expired();
            // 注意：wm_probe 只在调试 WM 环时临时接上，别常驻在 PIT 里——
            // 每个 tick 打一行会把串口刷爆，日志上百 MB，还会拖慢 GUI。
        }
        13 | 14 => fault(f),
        _ => {
            kprint!(
                "[kernel] unhandled vector {} rip={:#x} err={:#x}\n",
                f.vector,
                f.rip,
                f.error
            );
            if f.cs & 3 == 3 {
                fault(f);
            } else {
                shutdown_fail("unhandled kernel interrupt");
            }
        }
    }

    pick_next(cur)
}
