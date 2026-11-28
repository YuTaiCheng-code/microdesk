//! 系统调用。所有用户指针先做范围校验，所有能力先做权限校验。

use crate::cap::{
    Cap, CapKind, RIGHT_ACK, RIGHT_GRANT, RIGHT_IN, RIGHT_MAP_R, RIGHT_MAP_W, RIGHT_OUT,
    RIGHT_RECV, RIGHT_SEND, RIGHT_WAIT,
};
use crate::paging;
use crate::io::serial_write_bytes;
use crate::ipc::{endpoints, is_valid, Msg, MSG_LEN, QLEN};
use crate::kprint;
use crate::proc::{self, State, TrapFrame, MAX_PROCS};

pub const SYS_SEND: u64 = 1;
pub const SYS_RECV: u64 = 2;
pub const SYS_YIELD: u64 = 3;
pub const SYS_EXIT: u64 = 4;
pub const SYS_DEBUG_WRITE: u64 = 5;
pub const SYS_GETPID: u64 = 6;
pub const SYS_GRANT: u64 = 7;
/// 端口读：PORT_IN(slot, port, size) -> value
pub const SYS_PORT_IN: u64 = 8;
/// 端口写：PORT_OUT(slot, port, size, value)
pub const SYS_PORT_OUT: u64 = 9;
/// 设备 MMIO 映射：MAP_DEVICE(slot, va) -> va
pub const SYS_MAP_DEVICE: u64 = 10;
/// 等待中断：IRQ_WAIT(slot) -> 线号（阻塞时返回 0，唤醒时返回线号）
pub const SYS_IRQ_WAIT: u64 = 11;
/// 中断确认：IRQ_ACK(slot)
pub const SYS_IRQ_ACK: u64 = 12;
/// 列目录：FS_LIST(idx, buf, buflen) -> 文件大小（-1 = 没有更多）
pub const SYS_FS_LIST: u64 = 13;
/// 读文件：FS_READ(name, namelen, buf, max) -> 字节数
pub const SYS_FS_READ: u64 = 14;
/// 写文件：FS_WRITE(name, namelen, buf, len) -> 字节数
pub const SYS_FS_WRITE: u64 = 15;
/// 文件大小：FS_STAT(name, namelen) -> size
pub const SYS_FS_STAT: u64 = 16;
/// 删除文件：FS_DELETE(name, namelen)
pub const SYS_FS_DELETE: u64 = 17;
/// 帧缓冲信息：FB_INFO(buf) -> addr,pitch,w,h,bpp
pub const SYS_FB_INFO: u64 = 18;
/// 睡眠：SLEEP(ms)
pub const SYS_SLEEP: u64 = 19;
/// 启动以来的毫秒数
pub const SYS_UPTIME: u64 = 20;
/// 非阻塞接收：TRY_RECV(slot, buf) -> 发送者 pid / -2 表示当前无消息
pub const SYS_TRY_RECV: u64 = 21;
/// 打开文件：OPEN(name, namelen, flags) -> fd（3 起）
pub const SYS_OPEN: u64 = 22;
/// 关闭文件：CLOSE(fd)
pub const SYS_CLOSE: u64 = 23;
/// 读：READ(fd, buf, n) -> 字节数（0 = EOF）
pub const SYS_READ: u64 = 24;
/// 写：WRITE(fd, buf, n) -> 字节数
pub const SYS_WRITE: u64 = 25;
/// 定位：LSEEK(fd, off, whence) -> 新偏移
pub const SYS_LSEEK: u64 = 26;
pub const SYS_FS_VLIST: u64 = 27;
pub const SYS_FS_VREAD: u64 = 28;
pub const SYS_FS_VWRITE: u64 = 29;
pub const SYS_FS_VSTAT: u64 = 30;
pub const SYS_FS_VINFO: u64 = 31;
pub const SYS_FS_VDELETE: u64 = 32;
pub const SYS_NET_SUBMIT: u64 = 33;
pub const SYS_NET_TAKE: u64 = 34;
pub const SYS_NET_DONE: u64 = 35;
pub const SYS_NET_RESULT: u64 = 36;
pub const SYS_SOCKET: u64 = 37;
pub const SYS_BIND: u64 = 38;
pub const SYS_LISTEN: u64 = 39;
pub const SYS_CONNECT: u64 = 40;
pub const SYS_ACCEPT: u64 = 41;
pub const SYS_SENDTO: u64 = 42;
pub const SYS_SOCK_RECV: u64 = 43;
pub const SYS_RECVFROM: u64 = 44;
pub const SYS_SOCK_TX: u64 = 45;
pub const SYS_SOCK_RX: u64 = 46;
pub const SYS_RECV_OFF: u64 = 47;
pub const SYS_SOCK_CLOSE: u64 = 48;
pub const SYS_SOCK_NAME: u64 = 49;
pub const SYS_SHUTDOWN: u64 = 50;
pub const SYS_FORK: u64 = 51;
pub const SYS_WAIT: u64 = 52;
pub const SYS_PIPE: u64 = 53;
pub const SYS_EXECVE: u64 = 54;
/// 由内核直接 spawn 一个应用（绕开 execve 的用户态重载路径）
pub const SYS_SPAWN_APP: u64 = 60;
/// 设置/读取"下一个应用的参数串"（bsh 传文件名给 Notepad 用）
pub const SYS_SET_ARGV: u64 = 61;
pub const SYS_GET_ARGV: u64 = 62;
/// 装载共享对象(.so)：DL_OPEN(name, namelen) -> 装载基址（失败返回负值）
pub const SYS_DL_OPEN: u64 = 63;

pub const E_TIMEOUT: i64 = -2;

pub const E_INVAL: i64 = -1;
pub const E_BUSY: i64 = -2;
pub const E_NOSYS: i64 = -38;

pub fn handle(f: &mut TrapFrame) {
    let cur = match proc::current() {
        Some(c) => c,
        None => return,
    };
    let nr = f.rax;
    let a0 = f.rdi;
    let a1 = f.rsi;
    let a2 = f.rdx;
    let a3 = f.r10;

    let ret: i64 = match nr {
        SYS_SEND => sys_send(cur, a0, a1),
        SYS_RECV => sys_recv(cur, a0, a1),
        SYS_YIELD => 0,
        SYS_EXIT => sys_exit(cur, a0),
        SYS_DEBUG_WRITE => sys_debug_write(a0, a1),
        SYS_GETPID => (cur + 1) as i64,
        SYS_GRANT => sys_grant(cur, a0, a1, a2, a3),
        SYS_PORT_IN => sys_port_in(cur, a0, a1, a2),
        SYS_PORT_OUT => sys_port_out(cur, a0, a1, a2, a3),
        SYS_MAP_DEVICE => sys_map_device(cur, a0, a1),
        SYS_IRQ_WAIT => sys_irq_wait(cur, a0, a1),
        SYS_IRQ_ACK => sys_irq_ack(cur, a0),
        SYS_FS_LIST => sys_fs_list(a0, a1, a2),
        SYS_FS_READ => sys_fs_read(a0, a1, a2, a3),
        SYS_FS_WRITE => sys_fs_write(a0, a1, a2, a3),
        SYS_FS_STAT => sys_fs_stat(a0, a1),
        SYS_FS_DELETE => sys_fs_delete(a0, a1),
        SYS_FB_INFO => sys_fb_info(a0),
        SYS_SLEEP => sys_sleep(cur, a0),
        SYS_UPTIME => (crate::arch::ticks() * 10) as i64,
        SYS_TRY_RECV => sys_try_recv(cur, a0, a1),
        SYS_OPEN => sys_open(cur, a0, a1, a2),
        SYS_CLOSE => sys_close(cur, a0),
        SYS_READ => sys_read(cur, a0, a1, a2),
        SYS_WRITE => sys_write(cur, a0, a1, a2),
        SYS_LSEEK => sys_lseek(cur, a0, a1, a2),
        SYS_FS_VLIST => sys_fs_vlist(a0, a1, a2, a3),
        SYS_FS_VREAD => sys_fs_vread(a0, a1, a2, a3),
        SYS_FS_VWRITE => sys_fs_vwrite(a0, a1, a2, a3),
        SYS_FS_VSTAT => sys_fs_vstat(a0, a1),
        SYS_FS_VINFO => sys_fs_vinfo(a0, a1, a2),
        SYS_FS_VDELETE => sys_fs_vdelete(a0, a1),
        SYS_NET_SUBMIT => sys_net_submit(cur, a0, a1, a2, a3),
        SYS_NET_TAKE => sys_net_take(a0, a1),
        SYS_NET_DONE => sys_net_done(a0, a1, a2, a3),
        SYS_NET_RESULT => sys_net_result(a0, a1, a2),
        SYS_SOCKET => sys_socket(cur, a0, a1),
        SYS_BIND => sys_bind(cur, a0, a1, a2),
        SYS_LISTEN => sys_listen(cur, a0, a1),
        SYS_CONNECT => sys_connect(cur, a0, a1, a2),
        SYS_ACCEPT => sys_accept(cur, a0),
        SYS_SENDTO => sys_sendto(cur, a0, a1, a2, a3),
        SYS_SOCK_RECV => sys_sock_recv(cur, a0, a1, a2),
        SYS_RECVFROM => sys_recvfrom(cur, a0, a1, a2, a3),
        SYS_SOCK_TX => sys_sock_shm(cur, a0, false),
        SYS_SOCK_RX => sys_sock_shm(cur, a0, true),
        SYS_RECV_OFF => sys_recv_off(cur, a0),
        SYS_SOCK_CLOSE => sys_sock_close(cur, a0),
        SYS_SOCK_NAME => sys_sock_name(cur, a0, a1, a2),
        SYS_SHUTDOWN => sys_shutdown(cur, a0, a1),
        SYS_FORK => crate::proc::fork(cur, f),
        SYS_WAIT => sys_wait(cur, a0),
        SYS_PIPE => sys_pipe(cur, a0),
        SYS_EXECVE => sys_execve(cur, f, a0, a1, a2, a3),
        SYS_SPAWN_APP => sys_spawn_app(a0, a1, a2, a3),
        SYS_SET_ARGV => sys_set_argv(cur, a0, a1),
        SYS_GET_ARGV => sys_get_argv(a0, a1),
        SYS_DL_OPEN => sys_dl_open(cur, a0, a1),
        _ => E_NOSYS,
    };
    f.rax = ret as u64;
}

/// 把磁盘上的 ET_DYN 共享对象装进调用者的 .so 窗口并做完相对重定位。
/// 符号解析（dlsym）在用户态做：这里只负责"映射 + 修正地址"。
fn sys_dl_open(cur: usize, name_ptr: u64, name_len: u64) -> i64 {
    let (name, nlen) = match take_name(name_ptr, name_len) {
        Some(v) => v,
        None => return E_INVAL,
    };
    let b = file_buf();
    let n = crate::vfs::read(&name[..nlen], b);
    if n <= 0 {
        return -1;
    }
    let pml4 = crate::proc::procs()[cur].pml4;
    match crate::elf::load_shared(
        pml4,
        b.as_ptr() as u64,
        b.as_ptr() as u64 + n as u64,
        crate::proc::USER_SO_BASE,
        crate::proc::USER_SO_SIZE,
    ) {
        Ok(s) => {
            crate::kprint!(
                "[elf] so loaded base={:#x} end={:#x} relocs={}\n",
                s.base,
                s.end,
                s.relocs
            );
            s.base as i64
        }
        Err(e) => {
            crate::kprint!("[elf] so load failed: {}\n", e);
            -2
        }
    }
}

fn sys_net_submit(cur: usize, opb: u64, a: u64, ptr: u64, len: u64) -> i64 {
    let op = (opb & 0xFFFF) as u32;
    let b = ((opb >> 16) & 0xFFFF) as u32;
    let len = len as usize;
    if len > crate::netq::DATA {
        return E_INVAL;
    }
    let mut buf = [0u8; crate::netq::DATA];
    if len > 0 && !proc::copy_from_user(&mut buf[..len], ptr) {
        return E_INVAL;
    }
    crate::netq::submit(op, a as u32, b, &buf[..len], cur as u32)
}

fn sys_net_take(ptr: u64, len: u64) -> i64 {
    if len < 20 {
        return E_INVAL;
    }
    match crate::netq::take() {
        Some((id, op, a, b, n, data)) => {
            let mut hdr = [0u8; 20 + crate::netq::DATA];
            hdr[0..4].copy_from_slice(&id.to_le_bytes());
            hdr[4..8].copy_from_slice(&op.to_le_bytes());
            hdr[8..12].copy_from_slice(&a.to_le_bytes());
            hdr[12..16].copy_from_slice(&b.to_le_bytes());
            hdr[16..20].copy_from_slice(&(n as u32).to_le_bytes());
            hdr[20..20 + n].copy_from_slice(&data[..n]);
            if !proc::copy_to_user(ptr, &hdr[..20 + n]) {
                return E_INVAL;
            }
            (20 + n) as i64
        }
        None => 0,
    }
}

fn sys_net_done(id: u64, status: u64, ptr: u64, len: u64) -> i64 {
    let len = (len as usize).min(crate::netq::DATA);
    let mut buf = [0u8; crate::netq::DATA];
    if len > 0 && !proc::copy_from_user(&mut buf[..len], ptr) {
        return E_INVAL;
    }
    crate::netq::done(id as u32, status as i32, &buf[..len])
}

fn sys_net_result(id: u64, ptr: u64, len: u64) -> i64 {
    let len = (len as usize).min(crate::netq::DATA);
    let mut buf = [0u8; crate::netq::DATA];
    match crate::netq::result(id as u32, &mut buf[..len]) {
        Some(st) => {
            if len > 0 && !proc::copy_to_user(ptr, &buf[..len]) {
                return E_INVAL;
            }
            if st != 0 {
                st as i64
            } else {
                len as i64
            }
        }
        None => E_BUSY,
    }
}

const SOCK_FD_BASE: u64 = 0x100;
const SOCK_FD_BASE_I: i64 = 0x100;

fn sock_idx(fd: u64) -> Option<usize> {
    if fd < SOCK_FD_BASE || fd >= SOCK_FD_BASE + crate::sock::MAXS as u64 {
        return None;
    }
    Some((fd - SOCK_FD_BASE) as usize)
}

fn ip_of(v: u64) -> [u8; 4] {
    [(v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8, v as u8]
}

fn sys_socket(cur: usize, ty: u64, proto: u64) -> i64 {
    let _ = proto;
    if ty != 1 && ty != 2 {
        return E_INVAL;
    }
    match crate::sock::create(cur, ty as u8) {
        i if i >= 0 => SOCK_FD_BASE_I + i,
        e => e,
    }
}

fn sys_bind(cur: usize, fd: u64, ip: u64, port: u64) -> i64 {
    let i = match sock_idx(fd) { Some(i) => i, None => return E_INVAL };
    crate::sock::bind(cur, i, ip_of(ip), port as u16)
}

fn sys_listen(cur: usize, fd: u64, backlog: u64) -> i64 {
    let i = match sock_idx(fd) { Some(i) => i, None => return E_INVAL };
    crate::sock::listen(cur, i, backlog as i32)
}

fn sys_connect(cur: usize, fd: u64, ip: u64, port: u64) -> i64 {
    let i = match sock_idx(fd) { Some(i) => i, None => return E_INVAL };
    crate::sock::connect(cur, i, ip_of(ip), port as u16)
}

fn sys_accept(cur: usize, fd: u64) -> i64 {
    let i = match sock_idx(fd) { Some(i) => i, None => return E_INVAL };
    match crate::sock::accept(cur, i) {
        n if n >= 0 => SOCK_FD_BASE_I + n,
        e => e,
    }
}

fn sys_sendto(cur: usize, fd: u64, ip: u64, port: u64, packed: u64) -> i64 {
    let i = match sock_idx(fd) { Some(i) => i, None => return E_INVAL };
    let ptr = packed & 0xFFFF_FFFF;
    let len = (packed >> 32) as usize;
    crate::sock::sendto(cur, i, ip_of(ip), port as u16, ptr, len)
}

fn sys_sock_recv(cur: usize, fd: u64, ptr: u64, cap: u64) -> i64 {
    let i = match sock_idx(fd) { Some(i) => i, None => return E_INVAL };
    let n = (cap as usize).min(2048);
    let mut buf = [0u8; 2048];
    let r = crate::sock::recv(cur, i, &mut buf[..n]);
    if r > 0 {
        if !proc::copy_to_user(ptr, &buf[..r as usize]) {
            return E_INVAL;
        }
    }
    r
}

fn sys_recvfrom(cur: usize, fd: u64, ptr: u64, cap: u64, src: u64) -> i64 {
    let i = match sock_idx(fd) { Some(i) => i, None => return E_INVAL };
    let r = sys_sock_recv(cur, fd, ptr, cap);
    if r > 0 && src != 0 {
        if let Some((ip, port)) = crate::sock::sock_name(cur, i, true) {
            let mut sa = [0u8; 8];
            sa[0..4].copy_from_slice(&ip);
            sa[4..6].copy_from_slice(&port.to_le_bytes());
            let _ = proc::copy_to_user(src, &sa);
        }
    }
    r
}

fn sys_sock_shm(cur: usize, fd: u64, rx: bool) -> i64 {
    let i = match sock_idx(fd) { Some(i) => i, None => return E_INVAL };
    crate::sock::window(cur, i, rx)
}

fn sys_recv_off(cur: usize, fd: u64) -> i64 {
    let i = match sock_idx(fd) { Some(i) => i, None => return E_INVAL };
    crate::sock::recv_off(cur, i)
}

fn sys_sock_close(cur: usize, fd: u64) -> i64 {
    let i = match sock_idx(fd) { Some(i) => i, None => return E_INVAL };
    crate::sock::close(cur, i)
}

fn sys_sock_name(cur: usize, fd: u64, peer: u64, ptr: u64) -> i64 {
    let i = match sock_idx(fd) { Some(i) => i, None => return E_INVAL };
    match crate::sock::sock_name(cur, i, peer != 0) {
        Some((ip, port)) => {
            let mut sa = [0u8; 8];
            sa[0..4].copy_from_slice(&ip);
            sa[4..6].copy_from_slice(&port.to_le_bytes());
            if proc::copy_to_user(ptr, &sa) { 0 } else { E_INVAL }
        }
        None => E_INVAL,
    }
}

fn sys_shutdown(cur: usize, fd: u64, how: u64) -> i64 {
    let i = match sock_idx(fd) { Some(i) => i, None => return E_INVAL };
    crate::sock::shutdown(cur, i, how as i32)
}

fn cap_for(pid_idx: usize, slot: u64, need: u8) -> Option<Cap> {
    proc::procs()[pid_idx].cspace.lookup(slot as usize, need)
}

fn sys_send(cur: usize, slot: u64, ptr: u64) -> i64 {
    let cap = match cap_for(cur, slot, RIGHT_SEND) {
        Some(c) => c,
        None => return E_INVAL,
    };
    let id = match cap.endpoint_id() {
        Some(id) if is_valid(id) => id,
        _ => return E_INVAL,
    };
    let mut msg = Msg::EMPTY;
    if !proc::copy_from_user(&mut msg.data[..], ptr) {
        return E_INVAL;
    }

    let ps = proc::procs();
    let ep = &mut endpoints()[id];

    // 情况 1：接收方已在等待 -> 直接投递并唤醒
    if ep.receiver_pid != 0 {
        let rpid = ep.receiver_pid - 1;
        let buf = ps[rpid].blocked_buf;
        ep.receiver_pid = 0;
        if !proc::copy_to_user_in(rpid, buf, &msg.data) {
            return E_INVAL;
        }
        proc::set_state(rpid, State::Runnable);
        ps[rpid].last_sender = cur + 1;
        let fr = ps[rpid].saved_rsp as *mut TrapFrame;
        unsafe {
            (*fr).rax = (cur + 1) as u64;
        }
        proc::note_ipc();
        return 0;
    }
    // 情况 2：入队（有界缓冲，满了返回忙，由发送者重试）
    if ep.qn >= QLEN {
        return E_BUSY;
    }
    let slot = (ep.qh + ep.qn) % QLEN;
    ep.q[slot] = msg;
    ep.qn += 1;
    proc::note_ipc();
    0
}

fn sys_recv(cur: usize, slot: u64, buf: u64) -> i64 {
    let cap = match cap_for(cur, slot, RIGHT_RECV) {
        Some(c) => c,
        None => return E_INVAL,
    };
    let id = match cap.endpoint_id() {
        Some(id) if is_valid(id) => id,
        _ => return E_INVAL,
    };
    if !proc::user_ptr_ok(buf, MSG_LEN as u64) {
        return E_INVAL;
    }

    let ps = proc::procs();
    let ep = &mut endpoints()[id];

    // 情况 1：队列里有消息 -> 直接取走
    if ep.qn > 0 {
        let msg = ep.q[ep.qh];
        ep.qh = (ep.qh + 1) % QLEN;
        ep.qn -= 1;
        if !proc::copy_to_user(buf, &msg.data) {
            return E_INVAL;
        }
        proc::note_ipc();
        return 0;
    }
    if ep.receiver_pid != 0 {
        return E_BUSY;
    }
    // 情况 2：无人发送 -> 阻塞接收者，并记录它要写入的用户缓冲区
    ep.receiver_pid = cur + 1;
    ps[cur].blocked_buf = buf;
    ps[cur].blocked_ep = id;
    proc::set_state(cur, State::BlockedRecv);
    0
}

/// 非阻塞接收：有挂起发送者就取走，否则立刻返回 -2（不阻塞当前进程）。
fn sys_try_recv(cur: usize, slot: u64, buf: u64) -> i64 {
    let cap = match cap_for(cur, slot, RIGHT_RECV) {
        Some(c) => c,
        None => return E_INVAL,
    };
    let id = match cap.endpoint_id() {
        Some(id) if is_valid(id) => id,
        _ => return E_INVAL,
    };
    if !proc::user_ptr_ok(buf, MSG_LEN as u64) {
        return E_INVAL;
    }
    let ps = proc::procs();
    let _ = &ps;
    let ep = &mut endpoints()[id];
    if ep.qn > 0 {
        let msg = ep.q[ep.qh];
        ep.qh = (ep.qh + 1) % QLEN;
        ep.qn -= 1;
        if !proc::copy_to_user(buf, &msg.data) {
            return E_INVAL;
        }
        proc::note_ipc();
        return 1;
    }
    if ep.receiver_pid != 0 {
        return E_BUSY;
    }
    E_TIMEOUT
}

fn sys_pipe(cur: usize, uptr: u64) -> i64 {
    if !proc::user_ptr_ok(uptr, 16) {
        return E_INVAL;
    }
    let id = match crate::pipe::create() {
        Some(i) => i,
        None => return -11,
    };
    let ps = proc::procs();
    let mut a: Option<usize> = None;
    let mut b: Option<usize> = None;
    for i in 0..proc::NFDS {
        if !ps[cur].fds[i].used {
            if a.is_none() { a = Some(i); } else if b.is_none() { b = Some(i); break; }
        }
    }
    let (a, b) = match (a, b) {
        (Some(a), Some(b)) => (a, b),
        _ => { crate::pipe::close_reader(id); crate::pipe::close_writer(id); return -12; }
    };
    ps[cur].fds[a] = proc::Fd {
        used: true, pos: 0, size: 0, flags: 0,
        name: [0; 32], nlen: 0, kind: 1, pipe: id,
    };
    ps[cur].fds[b] = proc::Fd {
        used: true, pos: 0, size: 0, flags: F_ALLOW_W,
        name: [0; 32], nlen: 0, kind: 2, pipe: id,
    };
    // 管道端引用计数
    let p = crate::pipe::ps_mut();
    p[id as usize].readers = 1;
    p[id as usize].writers = 1;
    let mut nums = [0u8; 16];
    let fa = (FD_BASE + a as u64).to_le_bytes();
    let fb = (FD_BASE + b as u64).to_le_bytes();
    nums[..8].copy_from_slice(&fa);
    nums[8..].copy_from_slice(&fb);
    if !proc::copy_to_user(uptr, &nums) {
        return E_INVAL;
    }
    0
}

fn sys_execve(cur: usize, f: &mut crate::proc::TrapFrame, name: u64, nlen: u64, argpack: u64, optp: u64) -> i64 {
    if nlen == 0 || nlen > 15 || !proc::user_ptr_ok(name, nlen) {
        return E_INVAL;
    }
    let mut nm = [0u8; 16];
    if !proc::copy_from_user(&mut nm[..nlen as usize], name) {
        return E_INVAL;
    }
    // a2 低 8 位放应用号，高位放"可选参数"长度；a3 是参数串的用户态指针
    let arg = argpack & 0xFF;
    let optlen = ((argpack >> 8) & 0xFF) as usize;
    let mut opt = [0u8; 32];
    if optlen > 0 && optlen <= 31 && proc::user_ptr_ok(optp, optlen as u64)
        && proc::copy_from_user(&mut opt[..optlen], optp)
    {
        kprint!("[execve] argv={}\n", optlen);
    } else {
        for i in 0..optlen.min(31) { opt[i] = 0; }
        // 复制失败就当没有参数
    }
    let opt_s: &[u8] = if optlen > 0 { &opt[..optlen.min(31)] } else { &[] };
    kprint!("[execve] sys enter name_len={}\n", nlen);
    static mut IMG: [u8; 1 << 20] = [0; 1 << 20];
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(IMG) };
    // 整个 execve（读盘 + 重载页表）期间关中断：IRQ 在页表切换中途进来会炸 ISR
    unsafe { core::arch::asm!("cli", options(nomem, nostack)); }
    let n = crate::vfs::read(&nm[..nlen as usize], &mut buf[..]);
    kprint!("[execve] read bytes={}\n", n);
    if n <= 0 {
        return -2; // ENOENT
    }
    let r = crate::proc::execve(cur, f, &buf[..n as usize], arg, opt_s);
    kprint!("[execve] back rip={:#x} rdi={} ret={}\n", f.rip, f.rdi, r);
    // iret 回用户时重新打开中断
    f.rflags |= 0x200;
    r
}

static mut SPARGV: [u8; 32] = [0; 32];
static mut SPARGN: usize = 0;

fn sys_set_argv(_cur: usize, ptr: u64, len: u64) -> i64 {
    let n = (len as usize).min(31);
    let mut b = [0u8; 32];
    if n > 0 && !crate::proc::copy_from_user(&mut b[..n], ptr) {
        return E_INVAL;
    }
    unsafe {
        let a = &mut *core::ptr::addr_of_mut!(SPARGV);
        a[..n].copy_from_slice(&b[..n]);
        SPARGN = n;
    }
    n as i64
}

fn sys_get_argv(ptr: u64, max: u64) -> i64 {
    let n = unsafe { SPARGN }.min(max as usize);
    if n == 0 {
        return 0;
    }
    let a = unsafe { &*core::ptr::addr_of!(SPARGV) };
    if !crate::proc::copy_to_user(ptr, &a[..n]) {
        return E_INVAL;
    }
    n as i64
}

/// bsh 调用：内核读 init.elf 映像后直接 spawn，arg=appid，参数串由 SYS_SET_ARGV 提前放好。
fn sys_spawn_app(appid: u64, _a1: u64, _a2: u64, _a3: u64) -> i64 {
    // 用 GRUB 载入的 init.elf 模块映像，而不是内核里再读一遍盘：
    // 内核静态缓冲区那版会把映像端点读偏，子进程直接跳到 0 号地址崩掉。
    let m = crate::proc::app_module();
    kprint!("[spawnapp] app={} img={:#x}..{:#x}\n", appid, m.start, m.end);
    if m.start == 0 || m.end <= m.start {
        return -2;
    }
    match crate::proc::spawn(b"app", &m, appid, &[]) {
        Ok(pid) => pid as i64,
        Err(_e) => -1,
    }
}

fn sys_wait(cur: usize, pid: u64) -> i64 {
    let me = procs_pid(cur);
    let ps = crate::proc::procs();
    let mut found = false;
    for i in 0..crate::proc::MAX_PROCS {
        if ps[i].ppid == me && (pid == 0 || ps[i].pid == pid as usize) && ps[i].pid != 0 {
            if crate::proc::state_of(i) == crate::proc::State::Exited {
                let code = ps[i].exit_code;
                let pid = ps[i].pid;
                ps[i] = crate::proc::Proc::EMPTY;
                crate::proc::set_state(i, crate::proc::State::Unused);
                return if pid == 0 { code } else { (code & 0xFF) };
            }
            found = true;
        }
    }
    if found { -11 } else { -10 }
}

fn procs_pid(i: usize) -> usize {
    crate::proc::procs()[i].pid
}

fn sys_exit(cur: usize, code: u64) -> i64 {
    crate::irq::release(cur);
    proc::set_state(cur, State::Exited);
    let p = &mut proc::procs()[cur];
    p.exit_code = code as i64;
    kprint!("[kernel] pid {} exited (code {})\n", p.pid, code as i64);
    0
}

fn sys_debug_write(ptr: u64, len: u64) -> i64 {
    if len == 0 || len > 512 {
        return E_INVAL;
    }
    let n = len as usize;
    let mut buf = [0u8; 512];
    if !proc::copy_from_user(&mut buf[..n], ptr) {
        return E_INVAL;
    }
    serial_write_bytes(&buf[..n]);
    len as i64
}

fn sys_grant(cur: usize, slot: u64, target: u64, dst_slot: u64, rights: u64) -> i64 {
    let cap = match cap_for(cur, slot, RIGHT_GRANT) {
        Some(c) => c,
        None => return E_INVAL,
    };
    let t = target as usize;
    if t >= MAX_PROCS || dst_slot >= crate::cap::SLOTS as u64 {
        return E_INVAL;
    }
    if proc::state_of(t) == State::Unused {
        return E_INVAL;
    }
    // 权限单调：新能力权限 = 请求权限 ∩ 原能力权限，绝不放大
    let new_rights = (rights as u8) & cap.rights;
    if new_rights == 0 {
        return E_INVAL;
    }
    // 对象本身不可替换：只能转授同一对象、更窄的权限
    let new_cap = Cap {
        kind: cap.kind,
        rights: new_rights,
    };
    if !proc::procs()[t].cspace.insert_at(dst_slot as usize, new_cap) {
        return E_BUSY;
    }
    0
}

// ---------------------------------------------------------------- 设备抽象

fn sys_port_in(cur: usize, slot: u64, port: u64, size: u64) -> i64 {
    let cap = match cap_for(cur, slot, RIGHT_IN) {
        Some(c) => c,
        None => return E_INVAL,
    };
    if port > 0xFFFF || !matches!(size, 1 | 2 | 4) {
        return E_INVAL;
    }
    let p = port as u16;
    if !cap.port_covers(p, size as u16) {
        return E_INVAL;
    }
    let v = unsafe {
        match size {
            1 => crate::io::inb(p) as u64,
            2 => crate::io::inw(p) as u64,
            _ => crate::io::inl(p) as u64,
        }
    };
    v as i64
}

fn sys_port_out(cur: usize, slot: u64, port: u64, size: u64, value: u64) -> i64 {
    let cap = match cap_for(cur, slot, RIGHT_OUT) {
        Some(c) => c,
        None => return E_INVAL,
    };
    if port > 0xFFFF || !matches!(size, 1 | 2 | 4) {
        return E_INVAL;
    }
    let p = port as u16;
    if !cap.port_covers(p, size as u16) {
        return E_INVAL;
    }
    unsafe {
        match size {
            1 => crate::io::outb(p, value as u8),
            2 => crate::io::outw(p, value as u16),
            _ => crate::io::outl(p, value as u32),
        }
    }
    0
}

/// 把设备物理区间映射到调用者的用户窗口。
/// va 必须 4KiB 对齐、落在 [USER_DEV_BASE, USER_DEV_LIMIT) 内、且未被占用。
fn sys_map_device(cur: usize, slot: u64, va: u64) -> i64 {
    let cap = match cap_for(cur, slot, RIGHT_MAP_R) {
        Some(c) => c,
        None => return E_INVAL,
    };
    let (pa, len) = match cap.mem_region() {
        Some(r) => r,
        None => return E_INVAL,
    };
    if va & 0xFFF != 0 || va < proc::USER_DEV_BASE || va >= proc::USER_DEV_LIMIT {
        return E_INVAL;
    }
    if len == 0 || va + len > proc::USER_DEV_LIMIT {
        return E_INVAL;
    }
    let writable = cap.rights & RIGHT_MAP_W != 0;
    let pml4 = proc::procs()[cur].pml4;
    if !paging::map_device(pml4, va, pa, len, writable) {
        return E_BUSY;
    }
    va as i64
}

fn sys_irq_wait(cur: usize, slot: u64, timeout_ms: u64) -> i64 {
    let cap = match cap_for(cur, slot, RIGHT_WAIT) {
        Some(c) => c,
        None => return E_INVAL,
    };
    let line = match cap.irq_line() {
        Some(l) => l,
        None => return E_INVAL,
    };
    let r = crate::irq::wait(cur, line);
    if r == crate::irq::WOULD_BLOCK {
        // 已经登记为等待者并放行了该线：标记阻塞，返回 0（唤醒时 rax 会被改成线号）
        let p = &mut proc::procs()[cur];
        p.blocked_ep = line as usize;
        if timeout_ms > 0 {
            let ticks = (timeout_ms * 100 / 1000).max(1);
            p.wake_at = crate::arch::ticks() + ticks;
        } else {
            p.wake_at = 0;
        }
        proc::set_state(cur, State::BlockedIrq);
        return 0;
    }
    r
}

// ---------------------------------------------------------------- 文件系统

const FILE_BUF_LEN: usize = 64 * 1024;

fn file_buf() -> &'static mut [u8; FILE_BUF_LEN] {
    static mut B: [u8; FILE_BUF_LEN] = [0; FILE_BUF_LEN];
    unsafe { &mut *core::ptr::addr_of_mut!(B) }
}

/// 从用户态取 1..15 字节的文件名（顺便校验指针范围）。
fn take_name(ptr: u64, len: u64) -> Option<([u8; 16], usize)> {
    if len == 0 || len > 15 {
        return None;
    }
    let mut buf = [0u8; 16];
    if !proc::copy_from_user(&mut buf[..len as usize], ptr) {
        return None;
    }
    Some((buf, len as usize))
}

fn sys_fs_list(idx: u64, buf: u64, buflen: u64) -> i64 {
    if buflen < 4 || buflen > 64 {
        return E_INVAL;
    }
    match crate::vfs::list(idx as usize) {
        Some((name, nlen, size)) => {
            let mut out = [0u8; 64];
            let n = (nlen as u64).min(buflen - 1) as usize;
            out[..n].copy_from_slice(&name[..n]);
            out[n] = 0;
            if !proc::copy_to_user(buf, &out[..n + 1]) {
                return E_INVAL;
            }
            size as i64
        }
        None => -1,
    }
}

fn sys_fs_read(name_ptr: u64, name_len: u64, buf: u64, max: u64) -> i64 {
    if max == 0 || max > FILE_BUF_LEN as u64 {
        return E_INVAL;
    }
    let (name, nlen) = match take_name(name_ptr, name_len) {
        Some(v) => v,
        None => return E_INVAL,
    };
    let b = file_buf();
    let n = crate::vfs::read(&name[..nlen], &mut b[..max as usize]);
    if n < 0 {
        return -1;
    }
    if !proc::copy_to_user(buf, &b[..n as usize]) {
        return E_INVAL;
    }
    n
}

fn sys_fs_write(name_ptr: u64, name_len: u64, buf: u64, len: u64) -> i64 {
    if len > FILE_BUF_LEN as u64 {
        return E_INVAL;
    }
    let (name, nlen) = match take_name(name_ptr, name_len) {
        Some(v) => v,
        None => return E_INVAL,
    };
    // 设备写（dev/wm、dev/wme）走独立缓冲并关中断入队：
    // 多个应用会并发写窗口协议，用共享 file_buf 会互相踩，把命令行撕裂成半截。
    if nlen >= 4 && &name[..4] == b"dev/" {
        let mut lb = [0u8; 512];
        if len as usize > lb.len() {
            return E_INVAL;
        }
        if len > 0 && !proc::copy_from_user(&mut lb[..len as usize], buf) {
            return E_INVAL;
        }
        let mut flags: u64 = 0;
        unsafe {
            core::arch::asm!("pushfq", "pop {}", out(reg) flags);
            core::arch::asm!("cli");
        }
        let r = crate::vfs::write(&name[..nlen], &lb[..len as usize]);
        unsafe {
            if flags & 0x200 != 0 {
                core::arch::asm!("sti");
            }
        }
        return r;
    }
    let b = file_buf();
    if len > 0 && !proc::copy_from_user(&mut b[..len as usize], buf) {
        return E_INVAL;
    }
    crate::vfs::write(&name[..nlen], &b[..len as usize])
}

/// 多卷调用把 (卷号, 名字长度) 打包进一个 u64：低 8 位长度，bit8 起卷号。
fn unpack_vol(packed: u64) -> Option<(usize, u64)> {
    let nlen = packed & 0xFF;
    let vol = ((packed >> 8) & 0xFF) as usize;
    if nlen == 0 || nlen > 15 || vol == 0 {
        return None;
    }
    Some((vol, nlen))
}

fn sys_fs_vlist(vol: u64, idx: u64, buf: u64, buflen: u64) -> i64 {
    if buflen < 4 || buflen > 64 {
        return E_INVAL;
    }
    let mut out = [0u8; 64];
    let n = crate::volume::list(vol as usize, idx as usize, &mut out[..buflen as usize]);
    if n < 0 {
        return -1;
    }
    if !proc::copy_to_user(buf, &out[..n as usize + 1]) {
        return E_INVAL;
    }
    crate::volume::stat(vol as usize, &out[..n as usize])
}

fn sys_fs_vread(packed: u64, name_ptr: u64, buf: u64, max: u64) -> i64 {
    let (vol, nlen) = match unpack_vol(packed) {
        Some(v) => v,
        None => return E_INVAL,
    };
    if max == 0 || max > FILE_BUF_LEN as u64 {
        return E_INVAL;
    }
    let (name, l) = match take_name(name_ptr, nlen) {
        Some(v) => v,
        None => return E_INVAL,
    };
    let b = file_buf();
    let n = crate::volume::read(vol, &name[..l], &mut b[..max as usize]);
    if n < 0 {
        return n;
    }
    if !proc::copy_to_user(buf, &b[..n as usize]) {
        return E_INVAL;
    }
    n
}

fn sys_fs_vwrite(packed: u64, name_ptr: u64, buf: u64, len: u64) -> i64 {
    let (vol, nlen) = match unpack_vol(packed) {
        Some(v) => v,
        None => return E_INVAL,
    };
    if len > FILE_BUF_LEN as u64 {
        return E_INVAL;
    }
    let (name, l) = match take_name(name_ptr, nlen) {
        Some(v) => v,
        None => return E_INVAL,
    };
    let b = file_buf();
    if len > 0 && !proc::copy_from_user(&mut b[..len as usize], buf) {
        return E_INVAL;
    }
    crate::volume::write(vol, &name[..l], &b[..len as usize])
}

fn sys_fs_vdelete(packed: u64, name_ptr: u64) -> i64 {
    let (vol, nlen) = match unpack_vol(packed) {
        Some(v) => v,
        None => return E_INVAL,
    };
    let (name, l) = match take_name(name_ptr, nlen) {
        Some(v) => v,
        None => return E_INVAL,
    };
    crate::volume::delete(vol, &name[..l])
}

fn sys_fs_vinfo(vol: u64, buf_ptr: u64, len: u64) -> i64 {
    let vol = vol as usize;
    if vol == 0 || crate::volume::get(vol).is_none() {
        return E_INVAL;
    }
    let mut out = [0u8; 64];
    let mut pos = 0usize;
    let mut push = |out: &mut [u8; 64], pos: &mut usize, b: u8| {
        if *pos < 58 { out[*pos] = b; *pos += 1; }
    };
    let kind = crate::volume::kind_name(vol).as_bytes();
    for &b in kind { push(&mut out, &mut pos, b); }
    push(&mut out, &mut pos, b' ');
    let label = crate::volume::label(vol).as_bytes();
    for &b in label { push(&mut out, &mut pos, b); }
    push(&mut out, &mut pos, b' ');
    let mut v = crate::volume::sectors(vol);
    let mut ds = [0u8; 20];
    let mut dn = 0usize;
    if v == 0 { ds[0] = b'0'; dn = 1; }
    while v > 0 && dn < 19 { ds[dn] = b'0' + (v % 10) as u8; v /= 10; dn += 1; }
    while dn > 0 { dn -= 1; push(&mut out, &mut pos, ds[dn]); }
    for &b in b" sect" { push(&mut out, &mut pos, b); }
    let n = pos.min(len as usize);
    if proc::copy_to_user(buf_ptr, &out[..n]) {
        n as i64
    } else {
        E_INVAL
    }
}

fn sys_fs_vstat(packed: u64, name_ptr: u64) -> i64 {
    let (vol, nlen) = match unpack_vol(packed) {
        Some(v) => v,
        None => return E_INVAL,
    };
    let (name, l) = match take_name(name_ptr, nlen) {
        Some(v) => v,
        None => return E_INVAL,
    };
    crate::volume::stat(vol, &name[..l])
}

fn sys_fs_stat(name_ptr: u64, name_len: u64) -> i64 {

    let (name, nlen) = match take_name(name_ptr, name_len) {
        Some(v) => v,
        None => return E_INVAL,
    };
    crate::vfs::stat(&name[..nlen])
}

fn sys_fs_delete(name_ptr: u64, name_len: u64) -> i64 {

    let (name, nlen) = match take_name(name_ptr, name_len) {
        Some(v) => v,
        None => return E_INVAL,
    };
    crate::vfs::delete(&name[..nlen])
}

/// 帧缓冲信息：{addr:u64, pitch:u32, width:u32, height:u32, bpp:u32}
fn sys_fb_info(buf: u64) -> i64 {
    let fb = match crate::fb::info() {
        Some(f) => f,
        None => return E_INVAL,
    };
    let mut out = [0u8; 24];
    out[0..8].copy_from_slice(&fb.addr.to_le_bytes());
    out[8..12].copy_from_slice(&fb.pitch.to_le_bytes());
    out[12..16].copy_from_slice(&fb.width.to_le_bytes());
    out[16..20].copy_from_slice(&fb.height.to_le_bytes());
    out[20..24].copy_from_slice(&(fb.bpp as u32).to_le_bytes());
    if !proc::copy_to_user(buf, &out) {
        return E_INVAL;
    }
    0
}


// ---------------------------------------------------------------- Unix 式 fd 层
// 语义：open/read/write/lseek/close。SFS1 的读是「整文件」，所以每个 fd 第一次
// 访问时把内容读进一块内核暂存区（SCRATCH），之后的 read 都从这里切片。

const FD_BASE: u64 = 3;
const F_ALLOW_W: u8 = 0x01;
const F_CREAT: u8 = 0x40;

static mut SCRATCH: [u8; 65536] = [0; 65536];
static mut SCR_LEN: i64 = -1;
static mut SCR_NAME: [u8; 32] = [0; 32];
static mut SCR_NLEN: u8 = 0;

fn scratch_for(name: &[u8]) -> i64 {
    unsafe {
        if SCR_LEN >= 0 && SCR_NLEN as usize == name.len() && SCR_NAME[..name.len()] == *name {
            return SCR_LEN;
        }
        let n = {
            let s: &mut [u8; 65536] = &mut *core::ptr::addr_of_mut!(SCRATCH);
            crate::vfs::read(name, s)
        };
        SCR_LEN = if n < 0 { -1 } else { n };
        SCR_NAME[..name.len()].copy_from_slice(name);
        SCR_NLEN = name.len() as u8;
        SCR_LEN
    }
}

fn fd_slot(fd: u64) -> Option<usize> {
    if fd < FD_BASE || fd >= FD_BASE + proc::NFDS as u64 {
        return None;
    }
    Some((fd - FD_BASE) as usize)
}

fn sys_open(cur: usize, name: u64, nlen: u64, flags: u64) -> i64 {
    if nlen == 0 || nlen > 15 || !proc::user_ptr_ok(name, nlen) {
        return E_INVAL;
    }
    let mut nm = [0u8; 32];
    if !proc::copy_from_user(&mut nm[..nlen as usize], name) {
        return E_INVAL;
    }
    let nm = &nm[..nlen as usize];

    let size = crate::vfs::stat(nm);
    if size < 0 && (flags as u8 & F_CREAT) == 0 {
        return E_INVAL;
    }

    let ps = proc::procs();
    let mut slot = None;
    for i in 0..proc::NFDS {
        if !ps[cur].fds[i].used {
            slot = Some(i);
            break;
        }
    }
    let slot = match slot {
        Some(v) => v,
        None => return E_BUSY,
    };
    let f = &mut ps[cur].fds[slot];
    f.used = true;
    f.pos = 0;
    f.size = if size > 0 { size as u64 } else { 0 };
    f.flags = if (flags as u8 & 0x3) != 0 { F_ALLOW_W } else { 0 };
    f.name[..nm.len()].copy_from_slice(nm);
    f.nlen = nm.len() as u8;
    if size > 0 {
        scratch_for(nm);
    }
    (FD_BASE + slot as u64) as i64
}

fn sys_close(cur: usize, fd: u64) -> i64 {
    match fd_slot(fd) {
        Some(i) => {
            let ps = proc::procs();
            if !ps[cur].fds[i].used {
                return E_INVAL;
            }
            let f = ps[cur].fds[i];
            if f.kind == 1 {
                crate::pipe::close_reader(f.pipe);
            } else if f.kind == 2 {
                crate::pipe::close_writer(f.pipe);
            }
            ps[cur].fds[i] = proc::Fd::EMPTY;
            0
        }
        None => E_INVAL,
    }
}

fn sys_read(cur: usize, fd: u64, buf: u64, n: u64) -> i64 {
    let i = match fd_slot(fd) {
        Some(i) => i,
        None => return E_INVAL,
    };
    let ps = proc::procs();
    if !ps[cur].fds[i].used || ps[cur].fds[i].flags & F_ALLOW_W != 0 {
        return E_INVAL;
    }
    if ps[cur].fds[i].kind != 0 {
        if ps[cur].fds[i].kind != 1 {
            return E_INVAL;
        }
        let id = ps[cur].fds[i].pipe;
        let n = n as usize;
        if n == 0 || n > 512 || !proc::user_ptr_ok(buf, n as u64) {
            return E_INVAL;
        }
        let mut tmp = [0u8; 512];
        let r = crate::pipe::read(id, &mut tmp[..n]);
        if r <= 0 {
            return r as i64;
        }
        if !proc::copy_to_user(buf, &tmp[..r as usize]) {
            return E_INVAL;
        }
        return r as i64;
    }
    let nm = {
        let f = &ps[cur].fds[i];
        let n = f.nlen as usize;
        let mut t = [0u8; 32];
        t[..n].copy_from_slice(&f.name[..n]);
        t
    };
    let nm = &nm[..ps[cur].fds[i].nlen as usize];
    let len = scratch_for(&nm);
    if len < 0 {
        return 0;
    }
    let pos = ps[cur].fds[i].pos;
    let avail = (len as u64).saturating_sub(pos);
    if avail == 0 {
        return 0;
    }
    let m = n.min(avail) as usize;
    unsafe {
        let base = core::ptr::addr_of!(SCRATCH) as *const u8;
        let src: &[u8] = core::slice::from_raw_parts(base.add(pos as usize), m);
        if !proc::copy_to_user(buf, &src) {
            return E_INVAL;
        }
    }
    ps[cur].fds[i].pos += m as u64;
    m as i64
}

fn sys_write(cur: usize, fd: u64, buf: u64, n: u64) -> i64 {
    let i = match fd_slot(fd) {
        Some(i) => i,
        None => { crate::kprint!("[pipe] write bad fd {:#x}\n", fd); return E_INVAL; }
    };
    let ps = proc::procs();
    if !ps[cur].fds[i].used || ps[cur].fds[i].flags & F_ALLOW_W == 0 {
        return E_INVAL;
    }
    if ps[cur].fds[i].kind != 0 {
        if ps[cur].fds[i].kind != 2 {
            return E_INVAL;
        }
        let id = ps[cur].fds[i].pipe;
        let n = n as usize;
        if n == 0 || n > 512 || !proc::user_ptr_ok(buf, n as u64) {
            return E_INVAL;
        }
        let mut tmp = [0u8; 512];
        if !proc::copy_from_user(&mut tmp[..n], buf) {
            return E_INVAL;
        }
        return crate::pipe::write(id, &tmp[..n]) as i64;
    }
    let nm = {
        let f = &ps[cur].fds[i];
        let n = f.nlen as usize;
        let mut t = [0u8; 32];
        t[..n].copy_from_slice(&f.name[..n]);
        t
    };
    let nm = &nm[..ps[cur].fds[i].nlen as usize];
    let mut len = scratch_for(&nm);
    if len < 0 {
        len = 0;
    }
    let pos = ps[cur].fds[i].pos;
    let end = pos + n;
    if end > 65536 {
        return E_INVAL;
    }
    unsafe {
        if !proc::copy_from_user(&mut SCRATCH[pos as usize..end as usize], buf) {
            return E_INVAL;
        }
    }
    let total = end.max(len as u64) as usize;
    let written = crate::vfs::write(&nm, unsafe { &SCRATCH[..total] });
    if written < 0 {
        return E_INVAL;
    }
    unsafe {
        SCR_LEN = total as i64;
    }
    ps[cur].fds[i].pos = end;
    ps[cur].fds[i].size = total as u64;
    n as i64
}

fn sys_lseek(cur: usize, fd: u64, off: u64, whence: u64) -> i64 {
    let i = match fd_slot(fd) {
        Some(i) => i,
        None => return E_INVAL,
    };
    let ps = proc::procs();
    if !ps[cur].fds[i].used {
        return E_INVAL;
    }
    let size = ps[cur].fds[i].size;
    let curpos = ps[cur].fds[i].pos;
    let newpos: i64 = match whence {
        0 => off as i64,
        1 => curpos as i64 + off as i64,
        2 => size as i64 + off as i64,
        _ => return E_INVAL,
    };
    if newpos < 0 {
        return E_INVAL;
    }
    ps[cur].fds[i].pos = newpos as u64;
    newpos
}

fn sys_sleep(cur: usize, ms: u64) -> i64 {
    let ticks = (ms * 100 / 1000).max(1);
    let p = &mut proc::procs()[cur];
    p.wake_at = crate::arch::ticks() + ticks;
    proc::set_state(cur, State::BlockedSleep);
    0
}

fn sys_irq_ack(cur: usize, slot: u64) -> i64 {
    let cap = match cap_for(cur, slot, RIGHT_ACK) {
        Some(c) => c,
        None => return E_INVAL,
    };
    match cap.irq_line() {
        Some(l) => crate::irq::ack(l),
        None => E_INVAL,
    }
}
