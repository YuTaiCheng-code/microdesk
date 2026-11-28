//! 能力（capability）：进程只能持有显式授予的对象，不能凭空构造引用。
//!
//! 四类对象，权限位按对象类型解释（同一位在不同对象上含义不同）：
//!   Endpoint   bit0 = SEND    bit1 = RECV    bit2 = GRANT
//!   IoPort     bit0 = IN      bit1 = OUT
//!   Irq        bit0 = WAIT    bit1 = ACK
//!   Mem        bit0 = MAP(读) bit1 = MAP(写)  （仅设备物理区间，非普通内存）

pub const RIGHT_SEND: u8 = 1 << 0;
pub const RIGHT_RECV: u8 = 1 << 1;
pub const RIGHT_GRANT: u8 = 1 << 2;

pub const RIGHT_IN: u8 = 1 << 0;
pub const RIGHT_OUT: u8 = 1 << 1;
pub const RIGHT_WAIT: u8 = 1 << 0;
pub const RIGHT_ACK: u8 = 1 << 1;
pub const RIGHT_MAP_R: u8 = 1 << 0;
pub const RIGHT_MAP_W: u8 = 1 << 1;

pub const SLOTS: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CapKind {
    /// 端点，用于会合式 IPC
    Endpoint(usize),
    /// I/O 端口区间 [base, base+len)
    IoPort(u16, u16),
    /// 中断线号 0..16
    Irq(u8),
    /// 设备物理内存区间 [pa, pa+len)，4KiB 对齐
    Mem(u64, u64),
}

#[derive(Clone, Copy)]
pub struct Cap {
    pub kind: CapKind,
    pub rights: u8,
}

impl Cap {
    pub const EMPTY: Cap = Cap { kind: CapKind::Endpoint(0), rights: 0 };

    pub const fn endpoint(id: usize, rights: u8) -> Cap {
        Cap { kind: CapKind::Endpoint(id), rights }
    }

    pub const fn port(base: u16, len: u16, rights: u8) -> Cap {
        Cap { kind: CapKind::IoPort(base, len), rights }
    }

    pub const fn irq(line: u8, rights: u8) -> Cap {
        Cap { kind: CapKind::Irq(line), rights }
    }

    pub const fn mem(pa: u64, len: u64, rights: u8) -> Cap {
        Cap { kind: CapKind::Mem(pa, len), rights }
    }

    pub fn endpoint_id(&self) -> Option<usize> {
        match self.kind {
            CapKind::Endpoint(id) => Some(id),
            _ => None,
        }
    }

    /// 端口能力是否覆盖 [port, port+size)
    pub fn port_covers(&self, port: u16, size: u16) -> bool {
        match self.kind {
            CapKind::IoPort(base, len) => {
                let lo = base as u32;
                let hi = lo + len as u32;
                let p = port as u32;
                let e = p + size as u32;
                size != 0 && p >= lo && e <= hi
            }
            _ => false,
        }
    }

    pub fn irq_line(&self) -> Option<u8> {
        match self.kind {
            CapKind::Irq(l) => Some(l),
            _ => None,
        }
    }

    pub fn mem_region(&self) -> Option<(u64, u64)> {
        match self.kind {
            CapKind::Mem(pa, len) => Some((pa, len)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Cspace {
    pub slots: [Option<Cap>; SLOTS],
}

impl Cspace {
    pub const EMPTY: Cspace = Cspace { slots: [None; SLOTS] };

    /// 只有 rights 包含 need 时才能拿到能力；否则返回 None（不泄露任何信息）。
    pub fn lookup(&self, idx: usize, need: u8) -> Option<Cap> {
        if idx >= SLOTS {
            return None;
        }
        match self.slots[idx] {
            Some(c) if c.rights & need == need => Some(c),
            _ => None,
        }
    }

    pub fn insert_at(&mut self, idx: usize, cap: Cap) -> bool {
        if idx >= SLOTS || self.slots[idx].is_some() {
            return false;
        }
        self.slots[idx] = Some(cap);
        true
    }

    pub fn first_free(&self) -> Option<usize> {
        self.slots.iter().position(|s| s.is_none())
    }
}
