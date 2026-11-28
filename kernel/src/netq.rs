//! 应用↔网络服务的中转队列（微内核里只做"能力检查 + 消息转运"，不碰协议栈）。
//!
//! 用户态应用通过 SYS_NET_SUBMIT 交一个请求（UDP 发送 / 网关探测），
//! 桌面里的网络服务（netd，持有 NIC 的 CAP_NIC）用 SYS_NET_TAKE 取走、
//! 真正收发帧，再用 SYS_NET_DONE 回填结果；应用用 SYS_NET_RESULT 取回。
//! 这样应用不需要网卡，也不需要复制一份 TCP/IP 栈。

pub const SLOTS: usize = 4;
pub const DATA: usize = 96;

#[derive(Clone, Copy)]
pub struct Req {
    pub id: u32,
    pub op: u32,
    pub a: u32, // op=1: 目的 IP（打包成 u32）; op=2: 端口
    pub b: u32,
    pub len: usize,
    pub status: i32,
    pub state: u8, // 0=空闲 1=待服务 2=已回填 3=服务中
    pub from: u32,
    pub data: [u8; DATA],
}

const EMPTY: Req = Req {
    id: 0,
    op: 0,
    a: 0,
    b: 0,
    len: 0,
    status: -1,
    state: 0,
    from: 0,
    data: [0; DATA],
};

static mut REQS: [Req; SLOTS] = [EMPTY; SLOTS];
static mut NEXT_ID: u32 = 1;

pub fn submit(op: u32, a: u32, b: u32, data: &[u8], from: u32) -> i64 {
    if data.len() > DATA {
        return -1;
    }
    unsafe {
        for _ in 0..SLOTS {
            let id = NEXT_ID;
            NEXT_ID = NEXT_ID.wrapping_add(1);
            let s = (id as usize) % SLOTS;
            let r = &mut REQS[s];
            if r.state == 0 {
                *r = EMPTY;
                r.id = id;
                r.op = op;
                r.a = a;
                r.b = b;
                r.len = data.len();
                r.from = from;
                r.data[..data.len()].copy_from_slice(data);
                r.state = 1;
                return id as i64;
            }
        }
    }
    -2 // 队列满
}

/// netd 取一个待服务请求；返回 (id, op, a, b, len, data)
pub fn take() -> Option<(u32, u32, u32, u32, usize, [u8; DATA])> {
    unsafe {
        // 先进先出：取 id 最小的待处理请求
        let mut best: usize = SLOTS;
        let mut best_id = u32::MAX;
        for i in 0..SLOTS {
            if REQS[i].state == 1 && REQS[i].id < best_id {
                best = i;
                best_id = REQS[i].id;
            }
        }
        if best != SLOTS {
            REQS[best].state = 3;
            let r = REQS[best];
            return Some((r.id, r.op, r.a, r.b, r.len, r.data));
        }
    }
    None
}

pub fn release(id: u32) -> i64 {
    unsafe {
        for i in 0..SLOTS {
            if REQS[i].id == id && REQS[i].state != 0 {
                REQS[i].state = 0;
                return 0;
            }
        }
    }
    -1
}

pub fn done(id: u32, status: i32, data: &[u8]) -> i64 {
    if status == i32::MIN {
        return release(id);
    }
    let n = data.len().min(DATA);
    unsafe {
        for i in 0..SLOTS {
            if REQS[i].state == 3 && REQS[i].id == id {
                REQS[i].status = status;
                REQS[i].len = n;
                REQS[i].data[..n].copy_from_slice(&data[..n]);
                REQS[i].state = 2;
                return 0;
            }
        }
    }
    -1
}

/// 应用取回结果：返回负载长度，status 通过 out 传回（0=成功）
pub fn result(id: u32, out: &mut [u8]) -> Option<i32> {
    unsafe {
        for i in 0..SLOTS {
            if REQS[i].state == 2 && REQS[i].id == id {
                let n = REQS[i].len.min(out.len());
                out[..n].copy_from_slice(&REQS[i].data[..n]);
                let st = REQS[i].status;
                REQS[i].state = 0;
                return Some(st);
            }
        }
    }
    None
}
