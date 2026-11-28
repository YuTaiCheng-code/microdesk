//! 系统盘（IDE 主盘）上的文件系统后端。
//!
//! 以前系统盘固定是自造的 SFS1；现在改成真 FAT16/32，并把路径解析交给 `fat.rs`
//! 的多级目录实现，所以 `a/b/c.txt` 这种写法可以直接用。
//! 如果盘上不是 FAT，就退回老的 SFS1，保证旧镜像还能启动。

use crate::block::Kind;
use crate::fs;
use crate::fat::Fat;

static mut SYS: Option<Fat> = None;
static mut IS_FAT: bool = false;
static mut READY: bool = false;

pub fn init() -> bool {
    if !crate::ata::present() {
        fs::init();
        unsafe { READY = true };
        return true;
    }
    if let Some(f) = Fat::probe(Kind::Ata) {
        unsafe {
            SYS = Some(f);
            IS_FAT = true;
            READY = true;
        }
        return true;
    }
    fs::init();
    unsafe {
        READY = true;
        IS_FAT = false;
    }
    true
}

fn fat() -> Option<&'static Fat> {
    unsafe {
        if !IS_FAT {
            return None;
        }
        SYS.as_ref()
    }
}

pub fn label() -> &'static str {
    match fat() { Some(f) => f.label(), None => "sfs1" }
}

pub fn is_fat() -> bool {
    unsafe { IS_FAT }
}

pub fn ready() -> bool {
    unsafe { READY }
}

pub fn read(path: &[u8], out: &mut [u8]) -> i64 {
    kprint!("[sysdisk] read {} len={}\n", core::str::from_utf8(path).unwrap_or("?"), out.len());
    match fat() {
        Some(f) => f.read_path(path, out),
        None => fs::read_file(path, out),
    }
}

pub fn write(path: &[u8], data: &[u8]) -> i64 {
    match fat() {
        Some(f) => {
            // 先按多级路径走：父目录不存在会失败，这里自动补建父目录
            let mut parent = [0u8; 128];
            let mut plen = 0usize;
            let mut last = 0usize;
            for (i, &c) in path.iter().enumerate() {
                if c == b'/' {
                    if plen < parent.len() {
                        parent[plen] = c;
                        plen += 1;
                    }
                    last = plen;
                } else if plen < parent.len() {
                    parent[plen] = c;
                    plen += 1;
                }
            }
            if last > 0 {
                let p = if last > 0 && parent[last - 1] == b'/' { &parent[..last - 1] } else { &parent[..last] };
                if f.stat_path(p) < 0 {
                    let _ = f.mkdir(p);
                }
            }
            f.write_path(path, data)
        }
        None => fs::write_file(path, data),
    }
}

pub fn stat(path: &[u8]) -> i64 {
    match fat() {
        Some(f) => f.stat_path(path),
        None => fs::stat(path),
    }
}

pub fn delete(path: &[u8]) -> i64 {
    match fat() {
        Some(f) => f.delete_path(path),
        None => fs::delete(path),
    }
}

pub fn mkdir(path: &[u8]) -> i64 {
    match fat() {
        Some(f) => f.mkdir(path),
        None => -1,
    }
}

/// 列目录：path 为空串表示根
pub fn list(path: &[u8], idx: usize) -> Option<([u8; 16], usize, u32, bool)> {
    match fat() {
        Some(f) => {
            let mut nm = [0u8; 12];
            let mut size = 0u32;
            let mut dir = false;
            if f.list_path(path, idx, &mut nm, &mut size, &mut dir) {
                let mut out = [0u8; 16];
                let mut n = 0usize;
                while n < 12 && nm[n] != 0 {
                    out[n] = nm[n];
                    n += 1;
                }
                Some((out, n, size, dir))
            } else {
                None
            }
        }
        None => fs::list(idx).map(|(n, l, s)| (n, l, s, false)),
    }
}

pub fn count(path: &[u8]) -> u32 {
    match fat() {
        Some(f) => f.count_path(path),
        None => fs::file_count(),
    }
}
