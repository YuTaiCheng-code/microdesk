//! 内核里的 socket 抽象（Unix 风格）：AF_INET + DGRAM/STREAM。
//!
//! 回环（127.0.0.1）**零拷贝**：一对 socket 共享两块 64 KiB 的物理环（tx/rx），
//! 应用用 `SOCK_SHM` 拿到自己的窗口（base = tx 环，base+RING = rx 环），
//! `sendto` 如果发现 buf 落在自己的 tx 窗口内，只把 offset/length 入队，
//! 接收方 `recv_off` 直接拿 offset，自己去 rx 窗口读——内核全程不搬字节。
//! 普通 `sendto`（buf 在别处）才退化成一次拷贝进环。
//!
//! 非回环地址交给 user-space 的 netd（netq 中继）走真实网卡；
//! TCP 目前只在回环内实现（外部 TCP 返回 ENOTSUP）。

use crate::netq;
use crate::paging;
use crate::{frame, proc};

pub const MAXS: usize = 16;
pub const RING: u64 = 0x10000; // 64 KiB 一个方向
pub const WIN: u64 = RING * 2;

const DSZ: u32 = 64; // 描述符环槽数
const DATA_OFF: u32 = 1024; // 环内数据区起点

const S_DGRAM: u8 = 1;
const S_STREAM: u8 = 2;

const ST_BOUND: u8 = 1;
const ST_LISTEN: u8 = 2;
const ST_CONNECTED: u8 = 3;
const ST_ACCEPTED: u8 = 4;

#[derive(Clone, Copy)]
pub struct Sock {
    pub used: bool,
    pub owner: usize,
    pub ty: u8,
    pub state: u8,
    pub lport: u16,
    pub rport: u16,
    pub rip: [u8; 4],
    pub peer: usize, // 对端 sock 下标，MAXS 表示无
    pub pa: u64,     // 两块环的物理基址（128 KiB）
    pub va: u64,     // 本进程窗口（128 KiB）
    pub tx: u8,      // 0=写低半环，1=写高半环
    pub backlog: [usize; 2],
    pub nback: usize,
    pub netq_id: i64,
    pub rtoken: u8,
    pub rstate: u8,
    pub pend: [u8; 128],
    pub pend_len: usize,
}

const EMPTY: Sock = Sock {
    used: false,
    owner: 0,
    ty: 0,
    state: 0,
    lport: 0,
    rport: 0,
    rip: [0; 4],
    peer: MAXS,
    pa: 0,
    va: 0,
    tx: 0,
    backlog: [MAXS; 2],
    nback: 0,
    netq_id: -1,
    rtoken: 0,
    rstate: 0,
    pend: [0; 128],
    pend_len: 0,
};

static mut SOCKS: [Sock; MAXS] = [EMPTY; MAXS];

pub fn table() -> &'static mut [Sock; MAXS] {
    unsafe { &mut *core::ptr::addr_of_mut!(SOCKS) }
}

fn rd32(p: *const u8) -> u32 {
    unsafe { u32::from_le_bytes([*p, *p.add(1), *p.add(2), *p.add(3)]) }
}
fn wr32(p: *mut u8, v: u32) {
    unsafe {
        *p = v as u8;
        *p.add(1) = (v >> 8) as u8;
        *p.add(2) = (v >> 16) as u8;
        *p.add(3) = (v >> 24) as u8;
    }
}

fn is_loop(ip: [u8; 4]) -> bool {
    ip == [127, 0, 0, 1]
}

// ---------------------------------------------------------------- 共享窗口

fn map_window(pml4: u64, pa: u64) -> Option<u64> {
    // 从设备区之后找一段 128 KiB 连续空洞
    let mut va = proc::USER_DEV_BASE + 0x20_0000;
    let limit = proc::USER_DEV_LIMIT;
    while va + WIN <= limit {
        let mut free = true;
        let mut o = 0;
        while o < WIN {
            if paging::walk(pml4, va + o).is_some() {
                free = false;
                break;
            }
            o += 0x1000;
        }
        if free {
            let pages = (WIN / 0x1000) as usize;
            for i in 0..pages {
                let fl = paging::PTE_P | paging::PTE_U | paging::PTE_W | paging::PTE_NX;
                if !paging::map(pml4, va + (i as u64) * 0x1000, pa + (i as u64) * 0x1000, fl) {
                    return None;
                }
            }
            return Some(va);
        }
        va += WIN;
    }
    None
}

fn ensure_va(s: &mut Sock) -> u64 {
    if s.va != 0 {
        return s.va;
    }
    if s.pa == 0 {
        return 0;
    }
    let pml4 = proc::procs()[s.owner].pml4;
    match map_window(pml4, s.pa) {
        Some(v) => {
            s.va = v;
            v
        }
        None => 0,
    }
}

/// 给发送方挂上目标端的共享环（零拷贝通路）
fn adopt_ring(sender: &mut Sock, target_pa: u64) {
    if sender.pa == target_pa {
        return;
    }
    // 已经映射过别的环：保留旧映射（简化：一个 socket 一个共享环）
    let pml4 = proc::procs()[sender.owner].pml4;
    if let Some(v) = map_window(pml4, target_pa) {
        sender.pa = target_pa;
        sender.va = v;
        sender.tx = 1 - sender.tx;
    }
}

// ---------------------------------------------------------------- 环操作

fn ring_tx_pa(s: &Sock) -> u64 {
    s.pa + if s.tx == 0 { 0 } else { RING }
}
fn ring_rx_pa(s: &Sock) -> u64 {
    s.pa + if s.tx == 0 { RING } else { 0 }
}

fn ring_push(pa: u64, off: u32, len: u32) -> bool {
    unsafe {
        let ctrl = pa as *mut u8;
        let head = rd32(ctrl);
        let tail = rd32(ctrl.add(4));
        if tail.wrapping_sub(head) >= DSZ {
            return false;
        }
        let slot = ((tail % DSZ) as usize) * 8 + 32;
        wr32(ctrl.add(slot), off);
        wr32(ctrl.add(slot + 4), len);
        wr32(ctrl.add(4), tail.wrapping_add(1));
        true
    }
}

fn ring_pop(pa: u64) -> Option<(u32, u32)> {
    unsafe {
        let ctrl = pa as *mut u8;
        let head = rd32(ctrl);
        let tail = rd32(ctrl.add(4));
        if head == tail {
            return None;
        }
        let slot = ((head % DSZ) as usize) * 8 + 32;
        let off = rd32(ctrl.add(slot));
        let len = rd32(ctrl.add(slot + 4));
        wr32(ctrl, head.wrapping_add(1));
        Some((off, len))
    }
}

fn data_alloc(pa: u64, len: u32) -> Option<u32> {
    if len as u64 + DATA_OFF as u64 > RING {
        return None;
    }
    unsafe {
        let ctrl = pa as *mut u8;
        let mut cur = rd32(ctrl.add(8));
        if cur < DATA_OFF {
            cur = DATA_OFF;
        }
        if cur + len > RING as u32 {
            cur = DATA_OFF;
        }
        wr32(ctrl.add(8), cur + len);
        Some(cur)
    }
}

unsafe fn copy_into(pa: u64, off: u32, data: &[u8]) {
    let dst = (pa + off as u64) as *mut u8;
    core::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
}

unsafe fn copy_out(pa: u64, off: u32, out: &mut [u8]) {
    let src = (pa + off as u64) as *const u8;
    core::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), out.len());
}

// ---------------------------------------------------------------- socket 生命周期

pub fn create(owner: usize, ty: u8) -> i64 {
    let t = table();
    for i in 0..MAXS {
        if !t[i].used {
            t[i] = EMPTY;
            t[i].used = true;
            t[i].owner = owner;
            t[i].ty = if ty == 2 { S_STREAM } else { S_DGRAM };
            t[i].state = 0;
            return i as i64;
        }
    }
    -1
}

pub fn get(owner: usize, idx: usize) -> Option<&'static mut Sock> {
    let t = table();
    if idx < MAXS && t[idx].used && t[idx].owner == owner {
        Some(&mut t[idx])
    } else {
        None
    }
}

fn alloc_pair_rings() -> Option<u64> {
    let pa = frame::alloc_contiguous(32)?; // 128 KiB
    for i in 0..32 {
        frame::zero(pa + i * 0x1000);
    }
    unsafe {
        let lo = pa as *mut u8;
        wr32(lo, 0);
        wr32(lo.add(4), 0);
        wr32(lo.add(8), DATA_OFF);
        let hi = (pa + RING) as *mut u8;
        wr32(hi, 0);
        wr32(hi.add(4), 0);
        wr32(hi.add(8), DATA_OFF);
    }
    Some(pa)
}

pub fn bind(owner: usize, idx: usize, ip: [u8; 4], port: u16) -> i64 {
    let s = match get(owner, idx) {
        Some(s) => s,
        None => return -1,
    };
    if s.state != 0 {
        return -1;
    }
    // 端口冲突检查
    let t = table();
    for i in 0..MAXS {
        if i != idx && t[i].used && t[i].lport == port && is_loop(t[i].rip) {
            if t[i].state == ST_BOUND || t[i].state == ST_LISTEN {
                return -1;
            }
        }
    }
    s.lport = port;
    s.rip = ip;
    s.state = ST_BOUND;
    if is_loop(ip) {
        if s.pa == 0 {
            match alloc_pair_rings() {
                Some(pa) => s.pa = pa,
                None => {
                    return -2;
                }
            }
        }
        if ensure_va(s) == 0 {
            return -2;
        }
    }
    0
}

pub fn listen(owner: usize, idx: usize, _backlog: i32) -> i64 {
    match get(owner, idx) {
        Some(s) => {
            if s.state != ST_BOUND {
                return -1;
            }
            s.state = ST_LISTEN;
            if s.pa == 0 {
                // 通配地址：真网卡上监听，交给 netd（异步）
                let _ = netq::submit(5, 0, s.lport as u32, &[], owner as u32);
            }
            0
        }
        None => -1,
    }
}

fn find_listener(port: u16) -> Option<usize> {
    let t = table();
    for i in 0..MAXS {
        if t[i].used && t[i].state == ST_LISTEN && t[i].lport == port {
            return Some(i);
        }
    }
    None
}

fn find_udp(port: u16) -> Option<usize> {
    let t = table();
    for i in 0..MAXS {
        if t[i].used && t[i].state == ST_BOUND && t[i].lport == port {
            return Some(i);
        }
    }
    None
}

pub fn connect(owner: usize, idx: usize, ip: [u8; 4], port: u16) -> i64 {
    if !is_loop(ip) {
        let s = match get(owner, idx) {
            Some(s) => s,
            None => return -1,
        };
        s.rip = ip;
        s.rport = port;
        if s.ty == S_DGRAM {
            s.state = ST_CONNECTED;
            return 0;
        }
        // 远程 TCP：提交给 netd 做握手；数据可以先排队（netd 缓冲）
        let packed_ip = ((ip[0] as u32) << 24) | ((ip[1] as u32) << 16) | ((ip[2] as u32) << 8) | ip[3] as u32;
        let token = (idx as u8) + 1;
        s.rtoken = token;
        s.rstate = 1;
        s.state = ST_CONNECTED;
        let _ = netq::submit(2, packed_ip, port as u32, &[token], owner as u32);
        return 0;
    }
    // DGRAM 的"连接"只是记住目标 + 挂上它的共享环
    let c0 = match get(owner, idx) {
        Some(c) => c,
        None => return -1,
    };
    if c0.ty == S_DGRAM {
        let tgt = match find_udp(port) {
            Some(t) => t,
            None => return -1,
        };
        c0.rip = ip;
        c0.rport = port;
        c0.state = ST_CONNECTED;
        let t = table();
        adopt_ring(c0, t[tgt].pa);
        if c0.pa != t[tgt].pa {
            return -2;
        }
        c0.peer = tgt;
        return 0;
    }
    let l = match find_listener(port) {
        Some(l) => l,
        None => return -1,
    };
    let t = table();
    if t[l].nback >= 2 {
        return -2;
    }
    // 新 socket 与 listener 共享环，方向相反
    let mut ni = MAXS;
    for i in 0..MAXS {
        if !t[i].used {
            ni = i;
            break;
        }
    }
    if ni == MAXS {
        return -1;
    }
    let c = match get(owner, idx) {
        Some(c) => c,
        None => return -1,
    };
    if c.state != 0 && c.state != ST_BOUND {
        return -1;
    }
    if c.pa != 0 && c.pa != t[l].pa {
        return -1;
    }
    t[ni] = EMPTY;
    t[ni].used = true;
    t[ni].owner = t[l].owner;
    t[ni].ty = S_STREAM;
    t[ni].state = ST_CONNECTED;
    t[ni].lport = port;
    t[ni].rip = [127, 0, 0, 1];
    t[ni].rport = c.lport;
    t[ni].pa = t[l].pa;
    t[ni].tx = 1 - t[l].tx;
    t[ni].peer = idx;
    t[ni].va = 0;
    // 连接方：映射同一环，tx 与 listener 相反
    if let Some(v) = map_window(proc::procs()[owner].pml4, t[l].pa) {
        c.va = v;
        c.pa = t[l].pa;
        c.tx = t[l].tx;
        c.peer = ni;
        c.state = ST_CONNECTED;
        c.rport = port;
        c.rip = [127, 0, 0, 1];
    } else {
        return -2;
    }
    let n = t[l].nback;
    t[l].backlog[n] = ni;
    t[l].nback += 1;
    0
}

pub fn accept(owner: usize, idx: usize) -> i64 {
    let s0 = match get(owner, idx) {
        Some(s) => s,
        None => return -1,
    };
    if s0.state == ST_LISTEN && s0.pa == 0 {
        if s0.netq_id < 0 {
            let id = netq::submit(6, 0, 0, &[], owner as u32);
            if id < 0 { return -11; }
            s0.netq_id = id;
        }
        let mut tmp = [0u8; 8];
        match netq::result(s0.netq_id as u32, &mut tmp) {
            Some(st) => {
                    s0.netq_id = -1;
                    if st <= 0 {
                        return -11;
                    }
                    let mut ni = MAXS;
                    let t = table();
                    for i in 0..MAXS {
                        if !t[i].used { ni = i; break; }
                    }
                    if ni == MAXS { return -1; }
                    t[ni] = EMPTY;
                    t[ni].used = true;
                    t[ni].owner = owner;
                    t[ni].ty = S_STREAM;
                    t[ni].state = ST_ACCEPTED;
                    t[ni].rtoken = st as u8;
                    t[ni].rstate = 2;
                    return ni as i64;
            }
            None => return -11,
        }
    }
    let l = match get(owner, idx) {
        Some(l) => l,
        None => return -1,
    };
    if l.state != ST_LISTEN {
        return -1;
    }
    if l.nback == 0 {
        return -11; // EAGAIN
    }
    let child = l.backlog[0];
    l.backlog[0] = l.backlog[1];
    l.backlog[1] = MAXS;
    l.nback -= 1;
    let t = table();
    let mut ni = MAXS;
    for i in 0..MAXS {
        if !t[i].used {
            ni = i;
            break;
        }
    }
    if ni == MAXS {
        return -1;
    }
    t[ni] = t[child];
    t[ni].owner = owner;
    t[ni].state = ST_ACCEPTED;
    t[ni].peer = t[child].peer;
    let peer = t[ni].peer;
    if peer < MAXS {
        t[peer].peer = ni;
    }
    t[child].used = false;
    t[ni].va = 0;
    if ensure_va(&mut t[ni]) == 0 {
        return -2;
    }
    ni as i64
}

pub fn sendto(owner: usize, idx: usize, ip: [u8; 4], port: u16, ptr: u64, len: usize) -> i64 {
    if len > 8192 {
        return -1;
    }
    let s = match get(owner, idx) {
        Some(s) => s,
        None => return -1,
    };
    let mut buf = [0u8; 2048];
    let mut n = len;
    let mut zero = false;
    let mut off = 0u32;
    let txwin = if s.va != 0 {
        s.va + if s.tx == 0 { 0 } else { RING } + DATA_OFF as u64
    } else {
        0
    };
    if len <= buf.len() {
        // 若 buf 就在自己的 tx 窗口里，直接零拷贝
        if txwin != 0 && ptr >= txwin && ptr + len as u64 <= txwin + (RING - DATA_OFF as u64) {
            zero = true;
            n = len;
        } else {
            if !proc::copy_from_user(&mut buf[..len], ptr) {
                return -1;
            }
        }
    } else {
        return -1;
    }

    // 回环目标
    if is_loop(ip) && (s.ty == S_STREAM || port != 0) {
        let target = if s.ty == S_STREAM {
            s.peer
        } else {
            find_udp(port).unwrap_or(MAXS)
        };
        if s.ty == S_DGRAM && target == MAXS {
            return -1;
        }
        if target == MAXS {
            return -1;
        }
        if s.state == 0 {
            return -1;
        }
    }

    if is_loop(ip) {
        let target = if s.ty == S_STREAM { s.peer } else { find_udp(port).unwrap_or(MAXS) };
        if target == MAXS {
            return -1;
        }
        let t = table();
        if !t[target].used {
            return -1;
        }
        if s.pa == 0 {
            // 发送方还没挂环：借目标的环
        }
        if s.pa != t[target].pa {
            adopt_ring(s, t[target].pa);
            if s.pa != t[target].pa {
                return -2;
            }
        }
        let tx = ring_tx_pa(s);
        if zero {
            off = (ptr - txwin) as u32 + DATA_OFF;
            if off < DATA_OFF || off >= RING as u32 {
                zero = false;
            }
        }
        if !zero {
            off = match data_alloc(tx, n as u32) {
                Some(o) => o,
                None => return -2,
            };
            unsafe { copy_into(tx, off, &buf[..n]) };
        }
        if !ring_push(tx, off, n as u32) {
            return -2;
        }
        // 把数据长度以外的东西都省了：接收端自己读环
        return n as i64;
    }

    // 非回环 STREAM：按 96 字节切片交给 netd
    if s.ty == S_STREAM {
        if s.rstate == 0 || s.rtoken == 0 {
            return -1;
        }
        let mut sent = 0usize;
        while sent < n {
            let take = (n - sent).min(crate::netq::DATA);
            let id = netq::submit(3, s.rtoken as u32, 0, &buf[sent..sent + take], owner as u32);
            if id < 0 {
                return sent as i64;
            }
            sent += take;
        }
        return sent as i64;
    }

    // 非回环：UDP 交给 netd
    let packed_ip = ((ip[0] as u32) << 24) | ((ip[1] as u32) << 16) | ((ip[2] as u32) << 8) | ip[3] as u32;
    let id = netq::submit(1, packed_ip, port as u32, &buf[..n], owner as u32);
    if id < 0 {
        return -2;
    }
    s.netq_id = id;
    n as i64
}

pub fn recv(owner: usize, idx: usize, out: &mut [u8]) -> i64 {
    let s = match get(owner, idx) {
        Some(s) => s,
        None => return -1,
    };
    if s.state == ST_LISTEN {
        return -1;
    }
    // 回环环里有数据
    if s.pa != 0 {
        let rx = ring_rx_pa(s);
        if let Some((off, len)) = ring_pop(rx) {
            let n = (len as usize).min(out.len());
            if n > 0 {
                unsafe { copy_out(rx, off, &mut out[..n]) };
            }
            return n as i64;
        }
    }
    // 远程 TCP：向 netd 要一段（不阻塞：本次无数据就 -11）
    if s.ty == S_STREAM && s.rtoken != 0 {
        if s.netq_id < 0 {
            let id = netq::submit(4, s.rtoken as u32, 0, &[], owner as u32);
            if id < 0 { return -1; }
            s.netq_id = id;
        }
        let mut tmp = [0u8; 128];
        match netq::result(s.netq_id as u32, &mut tmp) {
            Some(st) => {
                s.netq_id = -1;
                if st != 0 { return st as i64; }
                let n = 128.min(out.len());
                out[..n].copy_from_slice(&tmp[..n]);
                return n as i64;
            }
            None => return -11,
        }
    }
    // 远程 UDP：轮询 netq
    if s.netq_id >= 0 {
        let mut tmp = [0u8; 128];
        if let Some(st) = netq::result(s.netq_id as u32, &mut tmp) {
            s.netq_id = -1;
            if st != 0 {
                return st as i64;
            }
            let n = 128.min(out.len());
            out[..n].copy_from_slice(&tmp[..n]);
            return n as i64;
        }
        return -11;
    }
    -11
}

/// 零拷贝收：返回 (off, len) 打包；接收方从 base+RING+off 直接读
pub fn recv_off(owner: usize, idx: usize) -> i64 {
    let s = match get(owner, idx) {
        Some(s) => s,
        None => return -1,
    };
    if s.pa == 0 {
        return -1;
    }
    let rx = ring_rx_pa(s);
    match ring_pop(rx) {
        Some((off, len)) => ((len as i64) << 32) | (off - DATA_OFF) as i64,
        None => -11,
    }
}

/// 返回本 socket 的发送窗口（tx=true 反过来给接收窗口）
pub fn window(owner: usize, idx: usize, rx: bool) -> i64 {
    let s = match get(owner, idx) {
        Some(s) => s,
        None => return -1,
    };
    if s.pa == 0 {
        return -1;
    }
    let v = ensure_va(s);
    if v == 0 {
        return -2;
    }
    let tx_first = s.tx == 0;
    let base = if rx != tx_first { v + RING } else { v };
    (base + DATA_OFF as u64) as i64
}

pub fn close(owner: usize, idx: usize) -> i64 {
    let s = match get(owner, idx) {
        Some(s) => s,
        None => return -1,
    };
    let peer = s.peer;
    if peer < MAXS {
        let t = table();
        t[peer].peer = MAXS;
    }
    *s = EMPTY;
    0
}

pub fn sock_name(owner: usize, idx: usize, peer: bool) -> Option<([u8; 4], u16)> {
    let s = get(owner, idx)?;
    if peer {
        Some((s.rip, s.rport))
    } else {
        Some(([127, 0, 0, 1], s.lport))
    }
}

pub fn shutdown(owner: usize, idx: usize, _how: i32) -> i64 {
    match get(owner, idx) {
        Some(s) => {
            s.state = ST_BOUND;
            0
        }
        None => -1,
    }
}

pub fn type_of(owner: usize, idx: usize) -> u8 {
    get(owner, idx).map(|s| s.ty).unwrap_or(0)
}
