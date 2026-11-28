//! 极简持久化文件系统（SFS1）：一块 ATA 硬盘上的"扁平目录 + 连续区段"。
//!
//! 磁盘布局（512 字节/扇区）：
//!   LBA 0        : 超级块（magic / 版本 / 文件数）
//!   LBA 1..5     : 索引表，64 个 inode，每个 32 字节
//!   LBA 16..     : 数据区（文件连续存放，单文件最多 128 扇区 = 64 KiB）
//!
//! 所有操作在系统调用上下文里执行（IF=0），不需要额外加锁。

use crate::ata;

pub const DISK_SECTORS: u32 = 16_384; // 8 MiB
const INODE_LBA: u32 = 1;
const INODE_COUNT: usize = 64;
const INODE_BYTES: usize = 32;
const INODE_SECTORS: u32 = 4;
const DATA_LBA: u32 = 16;
const MAX_FILE_SECTORS: u32 = 8192;
const MAGIC: u32 = 0x5346_5331; // "SFS1"

#[repr(C)]
#[derive(Clone, Copy)]
struct Inode {
    name: [u8; 16],
    size: u32,
    lba: u32,
    used: u32,
    _pad: u32,
}

impl Inode {
    const EMPTY: Inode = Inode {
        name: [0; 16],
        size: 0,
        lba: 0,
        used: 0,
        _pad: 0,
    };

    fn name_str(&self) -> &[u8] {
        let mut n = 0usize;
        while n < 16 && self.name[n] != 0 {
            n += 1;
        }
        &self.name[..n]
    }

    fn sectors(&self) -> u32 {
        (self.size + 511) / 512
    }
}

static mut INODES: [Inode; INODE_COUNT] = [Inode::EMPTY; INODE_COUNT];
static mut READY: bool = false;
static mut FORMATTED: bool = false;
static mut TOTAL_FILES: u32 = 0;

fn sbuf() -> &'static mut [u8; 512] {
    static mut B: [u8; 512] = [0; 512];
    unsafe { &mut *core::ptr::addr_of_mut!(B) }
}

fn inodes() -> &'static mut [Inode; INODE_COUNT] {
    unsafe { &mut *core::ptr::addr_of_mut!(INODES) }
}

/// 把第 i 个 inode 写回磁盘（所在扇区读出后打补丁，避免整表重写）。
fn flush_inode(i: usize) {
    if !ata::present() {
        return;
    }
    let sector = (i / (512 / INODE_BYTES)) as u32 + INODE_LBA;
    let slot = i % (512 / INODE_BYTES);
    let b = sbuf();
    if !ata::read_sectors(sector, 1, b) {
        return;
    }
    let src = inodes()[i];
    let off = slot * INODE_BYTES;
    b[off..off + 16].copy_from_slice(&src.name);
    b[off + 16..off + 20].copy_from_slice(&src.size.to_le_bytes());
    b[off + 20..off + 24].copy_from_slice(&src.lba.to_le_bytes());
    b[off + 24..off + 28].copy_from_slice(&src.used.to_le_bytes());
    let _ = ata::write_sectors(sector, 1, b);
}

fn write_superblock(files: u32) {
    if !ata::present() {
        return;
    }
    let b = sbuf();
    for x in b.iter_mut() {
        *x = 0;
    }
    b[0..4].copy_from_slice(&MAGIC.to_le_bytes());
    b[4..8].copy_from_slice(&1u32.to_le_bytes());
    b[8..12].copy_from_slice(&files.to_le_bytes());
    let _ = ata::write_sectors(0, 1, b);
}

fn format() {
    // 清空索引表
    for i in 0..INODE_COUNT {
        inodes()[i] = Inode::EMPTY;
    }
    let b = sbuf();
    for s in 0..INODE_SECTORS {
        for x in b.iter_mut() {
            *x = 0;
        }
        let _ = ata::write_sectors(INODE_LBA + s, 1, b);
    }
    write_superblock(0);
    unsafe {
        FORMATTED = true;
        TOTAL_FILES = 0;
    }
}

pub fn init() {
    if !ata::present() {
        return;
    }
    let b = sbuf();
    if !ata::read_sectors(0, 1, b) {
        return;
    }
    let magic = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let mut nfiles = 0u32;
    if magic != MAGIC {
        format();
    } else {
        nfiles = u32::from_le_bytes([b[8], b[9], b[10], b[11]]);
        // 读入索引表
        for s in 0..INODE_SECTORS {
            let b = sbuf();
            if !ata::read_sectors(INODE_LBA + s, 1, b) {
                return;
            }
            for k in 0..(512 / INODE_BYTES) {
                let idx = (s as usize) * (512 / INODE_BYTES) + k;
                if idx >= INODE_COUNT {
                    break;
                }
                let off = k * INODE_BYTES;
                let mut ino = Inode::EMPTY;
                ino.name.copy_from_slice(&b[off..off + 16]);
                ino.size = u32::from_le_bytes([b[off + 16], b[off + 17], b[off + 18], b[off + 19]]);
                ino.lba = u32::from_le_bytes([b[off + 20], b[off + 21], b[off + 22], b[off + 23]]);
                ino.used = u32::from_le_bytes([b[off + 24], b[off + 25], b[off + 26], b[off + 27]]);
                inodes()[idx] = ino;
            }
        }
    }
    unsafe {
        READY = true;
        TOTAL_FILES = nfiles;
    }
}

pub fn ready() -> bool {
    unsafe { READY }
}
pub fn formatted() -> bool {
    unsafe { FORMATTED }
}
pub fn file_count() -> u32 {
    let mut n = 0;
    for i in 0..INODE_COUNT {
        if inodes()[i].used != 0 {
            n += 1;
        }
    }
    n
}

fn find(name: &[u8]) -> Option<usize> {
    if name.is_empty() || name.len() > 15 {
        return None;
    }
    for i in 0..INODE_COUNT {
        if inodes()[i].used != 0 && inodes()[i].name_str() == name {
            return Some(i);
        }
    }
    None
}

/// 找一个不与任何现存文件重叠的连续区段（跳过 skip 索引自身）。
fn alloc_run(need: u32, skip: Option<usize>) -> Option<u32> {
    if need == 0 {
        return Some(0);
    }
    let mut candidate = DATA_LBA as u64;
    while candidate + need as u64 <= DISK_SECTORS as u64 {
        let mut blocked = false;
        for i in 0..INODE_COUNT {
            if Some(i) == skip || inodes()[i].used == 0 {
                continue;
            }
            let s = inodes()[i].sectors();
            if s == 0 {
                continue;
            }
            let lo = inodes()[i].lba as u64;
            let hi = lo + s as u64;
            if candidate < hi && (candidate + need as u64) > lo {
                blocked = true;
                candidate = hi;
                break;
            }
        }
        if !blocked {
            return Some(candidate as u32);
        }
    }
    None
}

/// 读取文件内容，返回实际字节数；文件不存在返回 -1。
pub fn read_file(name: &[u8], out: &mut [u8]) -> i64 {
    let idx = match find(name) {
        Some(i) => i,
        None => return -1,
    };
    let ino = inodes()[idx];
    let size = ino.size as usize;
    let n = size.min(out.len());
    let mut done = 0usize;
    let mut lba = ino.lba;
    while done < n {
        let b = sbuf();
        if !ata::read_sectors(lba, 1, b) {
            return done as i64;
        }
        let take = (n - done).min(512);
        out[done..done + take].copy_from_slice(&b[..take]);
        done += take;
        lba += 1;
    }
    done as i64
}

pub fn stat(name: &[u8]) -> i64 {
    match find(name) {
        Some(i) => inodes()[i].size as i64,
        None => -1,
    }
}

pub fn write_file(name: &[u8], data: &[u8]) -> i64 {
    if name.is_empty() || name.len() > 15 {
        return -1;
    }
    let need = ((data.len() + 511) / 512) as u32;
    if need > MAX_FILE_SECTORS {
        return -1;
    }
    let idx = match find(name) {
        Some(i) => i,
        None => {
            let mut slot = None;
            for i in 0..INODE_COUNT {
                if inodes()[i].used == 0 {
                    slot = Some(i);
                    break;
                }
            }
            let i = match slot {
                Some(i) => i,
                None => return -1,
            };
            for x in inodes()[i].name.iter_mut() {
                *x = 0;
            }
            inodes()[i].name[..name.len()].copy_from_slice(name);
            inodes()[i].size = 0;
            inodes()[i].lba = 0;
            inodes()[i].used = 1;
            i
        }
    };

    // 已有区段够用就原地写，否则重新分配
    let existing = inodes()[idx];
    let reuse = existing.lba != 0 && need <= existing.sectors().max(1);
    let target = if reuse {
        existing.lba
    } else {
        match alloc_run(need, Some(idx)) {
            Some(a) => a,
            None => return -1,
        }
    };

    for s in 0..need {
        let b = sbuf();
        for x in b.iter_mut() {
            *x = 0;
        }
        let off = (s as usize) * 512;
        let take = (data.len() - off).min(512);
        b[..take].copy_from_slice(&data[off..off + take]);
        if !ata::write_sectors(target + s, 1, b) {
            return -1;
        }
    }

    inodes()[idx].lba = target;
    inodes()[idx].size = data.len() as u32;
    inodes()[idx].used = 1;
    flush_inode(idx);
    let n = file_count();
    write_superblock(n);
    unsafe {
        TOTAL_FILES = n;
    }
    data.len() as i64
}

pub fn delete(name: &[u8]) -> i64 {
    let idx = match find(name) {
        Some(i) => i,
        None => return -1,
    };
    inodes()[idx] = Inode::EMPTY;
    flush_inode(idx);
    write_superblock(file_count());
    0
}

/// 第 idx 个（按索引表顺序）文件的 (名字, 名字长度, 大小)；越界返回 None。
pub fn list(idx: usize) -> Option<([u8; 16], usize, u32)> {
    let mut seen = 0usize;
    for i in 0..INODE_COUNT {
        if inodes()[i].used == 0 {
            continue;
        }
        if seen == idx {
            return Some((inodes()[i].name, inodes()[i].name_str().len(), inodes()[i].size));
        }
        seen += 1;
    }
    None
}
