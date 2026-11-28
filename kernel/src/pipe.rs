//! 匿名管道：8 个 4KiB 环形缓冲。读空/写满返回 -11（EAGAIN），由调用方重试。

pub const NPIPE: usize = 8;
pub const PBUF: usize = 4096;

#[derive(Clone, Copy)]
pub struct Pipe {
    pub used: bool,
    pub head: usize,
    pub tail: usize,
    pub cnt: usize,
    pub readers: u8,
    pub writers: u8,
    pub buf: [u8; PBUF],
}

impl Pipe {
    pub const EMPTY: Pipe = Pipe {
        used: false,
        head: 0,
        tail: 0,
        cnt: 0,
        readers: 0,
        writers: 0,
        buf: [0; PBUF],
    };
}

static mut PIPES: [Pipe; NPIPE] = [Pipe::EMPTY; NPIPE];

pub fn ps_mut() -> &'static mut [Pipe; NPIPE] {
    unsafe { &mut *core::ptr::addr_of_mut!(PIPES) }
}

pub fn create() -> Option<u8> {
    let p = ps_mut();
    for i in 0..NPIPE {
        if !p[i].used {
            p[i] = Pipe::EMPTY;
            p[i].used = true;
            return Some(i as u8);
        }
    }
    None
}

pub fn read(id: u8, out: &mut [u8]) -> isize {
    let p = ps_mut();
    let q = match p.get_mut(id as usize) {
        Some(q) if q.used => q,
        _ => return -9,
    };
    if q.cnt == 0 {
        if q.writers == 0 {
            return 0; // EOF：写端全关
        }
        return -11;
    }
    let n = out.len().min(q.cnt);
    for i in 0..n {
        out[i] = q.buf[q.head];
        q.head = (q.head + 1) % PBUF;
    }
    q.cnt -= n;
    n as isize
}

pub fn write(id: u8, data: &[u8]) -> isize {
    let p = ps_mut();
    let q = match p.get_mut(id as usize) {
        Some(q) if q.used => q,
        _ => return -9,
    };
    if q.readers == 0 {
        return -9; // 读端已关闭：EPIPE 的简化版
    }
    let room = PBUF - q.cnt;
    if room == 0 {
        return -11;
    }
    let n = data.len().min(room);
    for i in 0..n {
        q.buf[q.tail] = data[i];
        q.tail = (q.tail + 1) % PBUF;
    }
    q.cnt += n;
    n as isize
}

pub fn close_reader(id: u8) {
    let p = ps_mut();
    if let Some(q) = p.get_mut(id as usize) {
        if q.used {
            q.readers = q.readers.saturating_sub(1);
            if q.readers == 0 && q.writers == 0 {
                *q = Pipe::EMPTY;
            }
        }
    }
}

pub fn close_writer(id: u8) {
    let p = ps_mut();
    if let Some(q) = p.get_mut(id as usize) {
        if q.used {
            q.writers = q.writers.saturating_sub(1);
            if q.readers == 0 && q.writers == 0 {
                *q = Pipe::EMPTY;
            }
        }
    }
}
