//! ATA PIO（LBA28）块设备：只做轮询读写，不依赖中断。
//! 给内核文件系统当"硬盘"用。QEMU IDE 主通道：0x1F0..0x1F7 / 控制口 0x3F6。

use crate::io::{inb, inw, outb, outw};

const DATA: u16 = 0x1F0;
const ERR: u16 = 0x1F1;
const SECCNT: u16 = 0x1F2;
const LBA0: u16 = 0x1F3;
const LBA1: u16 = 0x1F4;
const LBA2: u16 = 0x1F5;
const DRIVE: u16 = 0x1F6;
const CMD: u16 = 0x1F7;
const CTRL: u16 = 0x3F6;

const CMD_READ: u8 = 0x20;
const CMD_WRITE: u8 = 0x30;
const CMD_FLUSH: u8 = 0xE7;
const CMD_IDENT: u8 = 0xEC;

static mut PRESENT: bool = false;
static mut READ_SECTORS: u64 = 0;
static mut WRITE_SECTORS: u64 = 0;
static mut SECTORS: u64 = 0;

pub fn present() -> bool {
    unsafe { PRESENT }
}

pub fn stats() -> (u64, u64) {
    unsafe { (READ_SECTORS, WRITE_SECTORS) }
}

fn delay() {
    unsafe {
        // 读 4 次状态口，给设备足够的建立时间（约 400ns）
        for _ in 0..4 {
            inb(CMD);
        }
    }
}

fn wait_not_busy() -> bool {
    for _ in 0..200_000 {
        let st = unsafe { inb(CMD) };
        if st == 0xFF {
            return false;
        }
        if st & 0x80 == 0 {
            // BSY 清零后检查 ERR/DF
            if st & 0x01 != 0 {
                unsafe {
                    inb(ERR);
                }
                return false;
            }
            return true;
        }
    }
    false
}

fn wait_drq() -> bool {
    for _ in 0..200_000 {
        let st = unsafe { inb(CMD) };
        if st & 0x80 == 0 && st & 0x08 != 0 {
            return true;
        }
        if st & 0x01 != 0 {
            return false;
        }
    }
    false
}

fn setup(lba: u32, count: u8) -> bool {
    unsafe {
        outb(DRIVE, 0xE0 | (((lba >> 24) & 0x0F) as u8));
        outb(CTRL, 0x02); // 关中断，纯轮询
        delay();
        outb(SECCNT, count);
        outb(LBA0, (lba & 0xFF) as u8);
        outb(LBA1, ((lba >> 8) & 0xFF) as u8);
        outb(LBA2, ((lba >> 16) & 0xFF) as u8);
    }
    wait_not_busy()
}

pub fn read_sectors(lba: u32, count: u8, buf: &mut [u8]) -> bool {
    if count == 0 || buf.len() < count as usize * 512 {
        return false;
    }
    if !setup(lba, count) {
        return false;
    }
    unsafe {
        outb(CMD, CMD_READ);
    }
    for s in 0..count as usize {
        if !wait_drq() {
            return false;
        }
        let base = s * 512;
        for w in 0..256 {
            let v = unsafe { inw(DATA) };
            buf[base + w * 2] = (v & 0xFF) as u8;
            buf[base + w * 2 + 1] = (v >> 8) as u8;
        }
    }
    unsafe {
        READ_SECTORS += count as u64;
    }
    true
}

pub fn write_sectors(lba: u32, count: u8, buf: &[u8]) -> bool {
    if count == 0 || buf.len() < count as usize * 512 {
        return false;
    }
    if !setup(lba, count) {
        return false;
    }
    unsafe {
        outb(CMD, CMD_WRITE);
    }
    for s in 0..count as usize {
        if !wait_drq() {
            return false;
        }
        let base = s * 512;
        for w in 0..256 {
            let lo = buf[base + w * 2] as u16;
            let hi = buf[base + w * 2 + 1] as u16;
            unsafe {
                outw(DATA, lo | (hi << 8));
            }
        }
    }
    flush();
    unsafe {
        WRITE_SECTORS += count as u64;
    }
    true
}

pub fn flush() {
    let _ = wait_not_busy();
    unsafe {
        outb(CMD, CMD_FLUSH);
    }
    let _ = wait_not_busy();
}

/// 探测主通道：IDENTIFY 拿容量，再读 LBA0 一次确认真能读。
pub fn init() -> bool {
    let mut buf = [0u8; 512];
    unsafe {
        outb(CTRL, 0x02);
        outb(DRIVE, 0xE0);
        delay();
        outb(SECCNT, 0);
        outb(LBA0, 0);
        outb(LBA1, 0);
        outb(LBA2, 0);
        outb(CMD, CMD_IDENT);
        delay();
        let st = inb(CMD);
        if st != 0 && st != 0xFF && wait_drq() {
            let mut w = [0u16; 256];
            for x in w.iter_mut() {
                *x = inw(DATA);
            }
            let l28 = w[60] as u64 | ((w[61] as u64) << 16);
            let l48 = w[100] as u64
                | ((w[101] as u64) << 16)
                | ((w[102] as u64) << 32)
                | ((w[103] as u64) << 48);
            SECTORS = if l48 > 0 { l48 } else { l28 };
        }
    }
    let ok = unsafe { SECTORS > 0 } && read_sectors(0, 1, &mut buf);
    unsafe {
        PRESENT = ok;
    }
    ok
}

pub fn sectors() -> u64 {
    unsafe { SECTORS }
}
