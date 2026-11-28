//! 极简 VFS：把「名字」路由到不同后端（file_ops）。
//!
//! 现在有三个后端，接口完全一致（read / write / stat / list）：
//!   * `sfs1`  —— ATA 上的持久化文件系统（`crate::fs`）
//!   * `dev`   —— 设备文件（`/dev/null`、`/dev/zero`、`/dev/input`）
//!   * `proc`  —— 只读的伪文件系统（`/proc/ps`、`/proc/meminfo` …）
//!
//! 这样做的意义：上层（系统调用、libc、shell、GNU 工具）只用一套 `open/read/write`
//! 语义，新增后端不必再写一套系统调用；也避免每个使用方自己重复解析「这是不是设备」。

use crate::fs;
use crate::sysdisk;
use crate::proc;

/// 设备 / 伪文件系统的固定表（扁平的，名字里带前缀就是路径）
const PSEUDO: &[(&[u8], u32)] = &[
    (b"dev/null", 0),
    (b"dev/zero", 0),
    (b"dev/input", 0),
    (b"dev/wm", 0),
    (b"dev/wme", 0),
    (b"proc/ps", 0),
    (b"proc/meminfo", 0),
    (b"proc/version", 0),
    (b"proc/mounts", 0),
];

const IN_RING: usize = 1024;
static mut IN_BUF: [u8; IN_RING] = [0; IN_RING];
static mut IN_HEAD: usize = 0; // 写入位置
static mut IN_TAIL: usize = 0; // 读取位置

fn is_pseudo(name: &[u8]) -> bool {
    PSEUDO.iter().any(|(n, _)| *n == name)
}

fn same(name: &[u8], pat: &[u8]) -> bool {
    name == pat
}

/// 写设备：目前只有输入事件缓冲可写
fn write_dev(name: &[u8], data: &[u8]) -> i64 {
    if same(name, b"dev/input") {
        unsafe {
            for &b in data {
                let next = (IN_HEAD + 1) % IN_RING;
                if next == IN_TAIL {
                    // 满了：丢最老的一条，别让生产者阻塞
                    IN_TAIL = (IN_TAIL + 1) % IN_RING;
                }
                IN_BUF[IN_HEAD] = b;
                IN_HEAD = next;
            }
        }
        return data.len() as i64;
    }
    if same(name, b"dev/wm") {
        unsafe {
            ring_push(wm_buf(), wm_head(), wm_tail(), data);
        }
        return data.len() as i64;
    }
    if same(name, b"dev/wme") {
        // 服务端（GUI）写事件：广播进每个进程自己的队列。
        // 之前这里落到 -1，按键事件从未真正到达应用。
        unsafe {
            for who in 0..crate::proc::MAX_PROCS {
                let q = (core::ptr::addr_of_mut!(WM_EV) as *mut u8).add(who * EVQ_LEN);
                let h = (core::ptr::addr_of_mut!(WM_EV_H) as *mut usize).add(who);
                let t = (core::ptr::addr_of_mut!(WM_EV_T) as *mut usize).add(who);
                evq_push(q, h, t, data);
            }
        }
        return data.len() as i64;
    }
    -1
}


// ---- 窗口管理器协议：两个字节环 ----
// dev/wm  客户端写请求（C 建窗 / T 画一行 / K 位图 ...），服务端读
// dev/wme 服务端写事件（鼠标/键盘），每个进程一份广播队列
const WM_RING: usize = 32768;
const EVQ_LEN: usize = 1024;

// 请求环放在启动时固定预留的 64KiB 物理区（16MiB 处），恒等映射可直接访问，
// 不落在内核 bss 尾部——那里会被后续的页表/栈分配挤到，导致环内容被清零。
const WM_BASE: u64 = 0x0100_0000;
// 槽位数必须是进程上限：少于 MAX_PROCS 时非 GUI 进程读 dev/wme 会越界
static mut WM_EV: [[u8; EVQ_LEN]; crate::proc::MAX_PROCS] = [[0; EVQ_LEN]; crate::proc::MAX_PROCS];
static mut WM_EV_H: [usize; crate::proc::MAX_PROCS] = [0; crate::proc::MAX_PROCS];
static mut WM_EV_T: [usize; crate::proc::MAX_PROCS] = [0; crate::proc::MAX_PROCS];

pub fn wm_init() {
    for i in 0..16 {
        crate::frame::zero(WM_BASE + i * 0x1000);
    }
}

/// 探针：WM 请求头指针一旦发生非正常变化（尤其是被清零），立刻打出来。
static mut WM_LAST: usize = usize::MAX;
pub fn wm_probe(tag: &str) {
    unsafe {
        let cur = unsafe { *wm_head() };
        if cur != WM_LAST {
            let slot = crate::proc::current().unwrap_or(99);
            let (a,b,c) = crate::paging::dump_chain(crate::paging::cr3(), wm_head() as u64);
            crate::kprint!("[wmprobe] {} h {} -> {} slot={} e0={:#x} e1={:#x} pde={:#x}\n", tag, WM_LAST, cur, slot, a, b, c);
            WM_LAST = cur;
        }
    }
}

fn wm_buf() -> *mut u8 { WM_BASE as *mut u8 }
fn wm_head() -> *mut usize { unsafe { (WM_BASE as *mut u8).add(WM_RING) as *mut usize } }
fn wm_tail() -> *mut usize { unsafe { (WM_BASE as *mut u8).add(WM_RING + 8) as *mut usize } }

unsafe fn ring_push(buf: *mut u8, head: *mut usize, tail: *mut usize, data: &[u8]) {
    for &b in data {
        let next = (*head + 1) % WM_RING;
        if next == *tail {
            *tail = (*tail + 1) % WM_RING;
        }
        *buf.add(*head) = b;
        *head = next;
    }
}

unsafe fn ring_pop(buf: *const u8, head: *const usize, tail: *mut usize, out: &mut [u8]) -> usize {
    let mut n = 0;
    while n < out.len() && *tail != *head {
        out[n] = *buf.add(*tail);
        *tail = (*tail + 1) % WM_RING;
        n += 1;
    }
    n
}

unsafe fn evq_push(buf: *mut u8, head: *mut usize, tail: *mut usize, data: &[u8]) {
    for &b in data {
        let next = (*head + 1) % EVQ_LEN;
        if next == *tail {
            *tail = (*tail + 1) % EVQ_LEN;
        }
        *buf.add(*head) = b;
        *head = next;
    }
}

unsafe fn evq_pop(buf: *const u8, head: *const usize, tail: *mut usize, out: &mut [u8]) -> usize {
    let mut n = 0;
    while n < out.len() && *tail != *head {
        out[n] = *buf.add(*tail);
        *tail = (*tail + 1) % EVQ_LEN;
        n += 1;
    }
    n
}

fn input_pending() -> usize {
    unsafe {
        if IN_HEAD >= IN_TAIL { IN_HEAD - IN_TAIL } else { IN_RING - IN_TAIL + IN_HEAD }
    }
}

fn wm_pending(head: usize, tail: usize) -> usize {
    if head >= tail { head - tail } else { WM_RING - tail + head }
}

fn read_dev(name: &[u8], out: &mut [u8]) -> i64 {
    if same(name, b"dev/input") {
        let mut n = 0;
        unsafe {
            while n < out.len() && IN_TAIL != IN_HEAD {
                out[n] = IN_BUF[IN_TAIL];
                IN_TAIL = (IN_TAIL + 1) % IN_RING;
                n += 1;
            }
        }
        return n as i64;
    }
    if same(name, b"dev/wm") {
        unsafe {
            return ring_pop(wm_buf(), wm_head() as *const usize, wm_tail(), out) as i64;
        }
    }
    if same(name, b"dev/wme") {
        unsafe {
            let who = match crate::proc::current() { Some(i) => i, None => return 0 };
            let b = core::ptr::addr_of!(WM_EV) as *const u8;
            let h = (core::ptr::addr_of!(WM_EV_H) as *const usize).add(who);
            let t = (core::ptr::addr_of_mut!(WM_EV_T) as *mut usize).add(who);
            let q = b.add(who * EVQ_LEN);
            return evq_pop(q, h, t, out) as i64;
        }
    }
    if same(name, b"dev/zero") {
        for b in out.iter_mut() {
            *b = 0;
        }
        return out.len() as i64;
    }
    if same(name, b"dev/null") {
        return 0;
    }
    -1
}

fn put(dst: &mut [u8], pos: &mut usize, s: &[u8]) {
    let room = dst.len().saturating_sub(*pos);
    let n = room.min(s.len());
    dst[*pos..*pos + n].copy_from_slice(&s[..n]);
    *pos += n;
}

fn read_proc(name: &[u8], out: &mut [u8]) -> i64 {
    let mut pos = 0usize;
    if same(name, b"proc/version") {
        put(out, &mut pos, b"MICRODESK 0.2 (rust microkernel, ring3 gfx server + shell)\n");
        put(out, &mut pos, b"vfs: sfs1 + dev + proc; 31 syscalls\n");
        return pos as i64;
    }
    if same(name, b"proc/mounts") {
        put(out, &mut pos, sys_label().as_bytes());
        put(out, &mut pos, b" /        (ata, multi-dir, 8.3 names)\n");
        put(out, &mut pos, b"dev  /dev     (null, zero, input)\n");
        put(out, &mut pos, b"proc /proc    (ps, meminfo, version, mounts)\n");
        return pos as i64;
    }
    if same(name, b"proc/meminfo") {
        let free = crate::frame::free_frames();
        put(out, &mut pos, b"MemFree:    ");
        let mut v = free as u32;
        let mut digits = [0u8; 10];
        let mut dn = 0;
        if v == 0 {
            digits[0] = b'0';
            dn = 1;
        }
        while v > 0 {
            digits[dn] = b'0' + (v % 10) as u8;
            v /= 10;
            dn += 1;
        }
        while dn > 0 {
            dn -= 1;
            put(out, &mut pos, &[digits[dn]]);
        }
        put(out, &mut pos, b" frames (");
        let kib = (free * 4) as u32;
        let mut v = kib;
        let mut dn2 = 0;
        if v == 0 {
            digits[0] = b'0';
            dn2 = 1;
        }
        while v > 0 {
            digits[dn2] = b'0' + (v % 10) as u8;
            v /= 10;
            dn2 += 1;
        }
        while dn2 > 0 {
            dn2 -= 1;
            put(out, &mut pos, &[digits[dn2]]);
        }
        put(out, &mut pos, b" KiB free)\nFrameSize: 4096\n");
        return pos as i64;
    }
    if same(name, b"proc/ps") {
        put(out, &mut pos, b"PID  NAME      STATE          TICKS\n");
        let ps = proc::procs();
        for i in 0..proc::MAX_PROCS {
            if ps[i].pid == 0 {
                continue;
            }
            let pid = ps[i].pid as u32;
            let mut digits = [0u8; 12];
            let mut dn = 0;
            let mut v = pid;
            if v == 0 {
                digits[0] = b'0';
                dn = 1;
            }
            while v > 0 && dn < 11 {
                digits[dn] = b'0' + (v % 10) as u8;
                v /= 10;
                dn += 1;
            }
            while dn > 0 {
                dn -= 1;
                put(out, &mut pos, &[digits[dn]]);
            }
            put(out, &mut pos, if pid < 10 { b"    " } else { b"   " });
            let mut name = [0u8; 8];
            let mut n = 0;
            for k in 0..8 {
                let c = ps[i].name[k];
                if c == 0 {
                    break;
                }
                name[n] = c;
                n += 1;
            }
            put(out, &mut pos, &name[..n]);
            for _ in n..10 {
                put(out, &mut pos, b" ");
            }
            let st = match proc::state_of(i) {
                proc::State::Runnable => b"runnable".as_slice(),
                proc::State::BlockedSend => b"blocked-send".as_slice(),
                proc::State::BlockedRecv => b"blocked-recv".as_slice(),
                proc::State::BlockedIrq => b"blocked-irq".as_slice(),
                proc::State::BlockedSleep => b"blocked-sleep".as_slice(),
                proc::State::Exited => b"exited".as_slice(),
                proc::State::Unused => b"unused".as_slice(),
            };
            put(out, &mut pos, st);
            for _ in st.len()..15 {
                put(out, &mut pos, b" ");
            }
            let t = ps[i].ticks as u32;
            let mut v = t;
            let mut dn = 0;
            if v == 0 {
                digits[0] = b'0';
                dn = 1;
            }
            while v > 0 && dn < 11 {
                digits[dn] = b'0' + (v % 10) as u8;
                v /= 10;
                dn += 1;
            }
            while dn > 0 {
                dn -= 1;
                put(out, &mut pos, &[digits[dn]]);
            }
            put(out, &mut pos, b"\n");
        }
        return pos as i64;
    }
    -1
}

pub fn read(name: &[u8], out: &mut [u8]) -> i64 {
    if is_pseudo(name) {
        if name.starts_with(b"dev/") {
            return read_dev(name, out);
        }
        return read_proc(name, out);
    }
    sysdisk::read(name, out)
}

pub fn write(name: &[u8], data: &[u8]) -> i64 {
    if is_pseudo(name) {
        return write_dev(name, data);
    }
    sysdisk::write(name, data)
}

pub fn mkdir(name: &[u8]) -> i64 { sysdisk::mkdir(name) }

pub fn list_dir(path: &[u8], idx: usize) -> Option<([u8;16], usize, u32, bool)> { sysdisk::list(path, idx) }

pub fn is_fat() -> bool { sysdisk::is_fat() }

pub fn sys_label() -> &'static str { sysdisk::label() }

pub fn stat(name: &[u8]) -> i64 {
    if is_pseudo(name) {
        return match name {
            b"dev/input" => input_pending() as i64,
            b"dev/wm" => {
                unsafe { wm_pending(*wm_head(), *wm_tail()) as i64 }
            }
            b"dev/wme" => {
                let who = match crate::proc::current() { Some(i) => i, None => 0 };
                let (h, t) = unsafe { (WM_EV_H[who], WM_EV_T[who]) };
                wm_pending(h, t) as i64
            }
            b"dev/null" => 0,
            b"dev/zero" => 0,
            b"proc/ps" => {
                let mut buf = [0u8; 96];
                // 粗粒度：按进程数 × 行宽估算（读的时候是精确的）
                let mut n = 0usize;
                let ps = proc::procs();
                for i in 0..proc::MAX_PROCS {
                    if ps[i].pid != 0 {
                        n += 1;
                    }
                }
                let _ = &mut buf;
                (n * 32) as i64
            }
            _ => 0,
        };
    }
    sysdisk::stat(name)
}

pub fn delete(name: &[u8]) -> i64 {
    if is_pseudo(name) {
        return -1;
    }
    sysdisk::delete(name)
}

/// 列「目录」：先 SFS1 的真实文件，再追加伪文件系统的节点
pub fn list(idx: usize) -> Option<([u8; 16], usize, u32)> {
    if let Some((n, l, sz, _d)) = sysdisk::list(b"", idx) {
        return Some((n, l, sz));
    }
    let base = sysdisk::count(b"") as usize;
    let j = idx.checked_sub(base)?;
    let (name, size) = *PSEUDO.get(j)?;
    let mut out = [0u8; 16];
    let n = name.len().min(16);
    out[..n].copy_from_slice(&name[..n]);
    Some((out, n, size))
}

pub fn pseudo_count() -> usize {
    PSEUDO.len()
}
