//! 端点（endpoint）：单槽汇合的同步 IPC 对象。
//! 不变量：sender_pid 与 receiver_pid 互斥；两者都为 0 表示空闲。

use crate::cap::Cap;

pub const MSG_LEN: usize = 64;
pub const QLEN: usize = 128;
pub const MAX_EP: usize = 8;

#[derive(Clone, Copy)]
pub struct Msg {
    pub data: [u8; MSG_LEN],
}

impl Msg {
    pub const EMPTY: Msg = Msg { data: [0u8; MSG_LEN] };
}

#[derive(Clone, Copy)]
pub struct Endpoint {
    pub used: bool,
    /// 0 表示无；否则是 pid + 1
    pub sender_pid: usize,
    pub sender_rights: u8,
    pub sender_msg: Msg,
    /// 0 表示无；否则是 pid + 1
    pub receiver_pid: usize,
    /// 消息队列（环形）：把原来的单槽汇合改成有界缓冲，避免双向 IPC 死锁
    pub q: [Msg; QLEN],
    pub qh: usize,
    pub qn: usize,
}

impl Endpoint {
    pub const EMPTY: Endpoint = Endpoint {
        used: false,
        sender_pid: 0,
        sender_rights: 0,
        sender_msg: Msg::EMPTY,
        receiver_pid: 0,
        q: [Msg::EMPTY; QLEN],
        qh: 0,
        qn: 0,
    };
}

static mut ENDPOINTS: [Endpoint; MAX_EP] = [Endpoint::EMPTY; MAX_EP];

pub fn endpoints() -> &'static mut [Endpoint; MAX_EP] {
    unsafe { &mut *core::ptr::addr_of_mut!(ENDPOINTS) }
}

pub fn create() -> Option<usize> {
    let eps = endpoints();
    for i in 0..MAX_EP {
        if !eps[i].used {
            eps[i] = Endpoint::EMPTY;
            eps[i].used = true;
            return Some(i);
        }
    }
    None
}

pub fn is_valid(id: usize) -> bool {
    id < MAX_EP && endpoints()[id].used
}
