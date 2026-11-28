//! AHCI（SATA）驱动：轮询 + DMA，只做 IDENTIFY / READ DMA EXT / WRITE DMA EXT / FLUSH EXT。
//!
//! QEMU 里对应 `-device ich9-ahci` + 一块挂在 SATA 端口上的硬盘。
//! 一条命令最多搬 8 个扇区（一个 4 KiB 页），够文件系统按块读写。

use crate::frame;
use crate::paging;
use crate::pci;

const ABAR_VA: u64 = 0xB000_0000;

const HBA_GHC: u64 = 0x04;
const HBA_PI: u64 = 0x0C;

const PX_CLB: u64 = 0x00;
const PX_CLBU: u64 = 0x04;
const PX_FB: u64 = 0x08;
const PX_FBU: u64 = 0x0C;
const PX_IS: u64 = 0x10;
const PX_IE: u64 = 0x14;
const PX_CMD: u64 = 0x18;
const PX_TFD: u64 = 0x20;
const PX_SIG: u64 = 0x24;
const PX_SSTS: u64 = 0x28;
const PX_SERR: u64 = 0x30;
const PX_CI: u64 = 0x38;

const CMD_ST: u32 = 1 << 0;
const CMD_SUD: u32 = 1 << 1;
const CMD_POD: u32 = 1 << 2;
const CMD_FRE: u32 = 1 << 4;
const CMD_FR: u32 = 1 << 14;
const CMD_CR: u32 = 1 << 15;

const ATA_IDENTIFY: u8 = 0xEC;
const ATA_READ_DMA_EXT: u8 = 0x25;
const ATA_WRITE_DMA_EXT: u8 = 0x35;
const ATA_FLUSH_EXT: u8 = 0xEA;

static mut ABAR: u64 = 0;
static mut PORT: u32 = 0;
static mut SECTORS: u64 = 0;
static mut CLB: u64 = 0;
static mut FIS: u64 = 0;
static mut BUF: u64 = 0;
static mut PRESENT: bool = false;

fn r32(off: u64) -> u32 {
    unsafe { core::ptr::read_volatile((ABAR + off) as *const u32) }
}

fn w32(off: u64, v: u32) {
    unsafe { core::ptr::write_volatile((ABAR + off) as *mut u32, v) }
}

fn port_off(reg: u64) -> u64 {
    0x100 + 0x80 * unsafe { PORT } as u64 + reg
}

fn port_r(reg: u64) -> u32 {
    r32(port_off(reg))
}

fn port_w(reg: u64, v: u32) {
    w32(port_off(reg), v)
}

fn wait_ci_clear() -> bool {
    for _ in 0..2_000_000u32 {
        let ci = port_r(PX_CI);
        let is = port_r(PX_IS);
        if ci == 0 {
            return is & 0x4000_0000 == 0; // PxIS.TFES
        }
        if is & 0x4000_0000 != 0 {
            return false;
        }
    }
    false
}

/// 发一条 ATA 命令（H2D FIS + 1 个 PRDT 表项）
fn issue(cmd: u8, lba: u64, count: u16, write: bool, bytes: u32) -> bool {
    unsafe {
        if !wait_ci_clear() {
            return false;
        }
        let clb = CLB as *mut u8;
        core::ptr::write_bytes(clb, 0, 32);
        // ---- command header ----
        let h = clb as *mut u32;
        let prdtl = if bytes == 0 { 0 } else { 1 };
        core::ptr::write_volatile(h, 5 | (if write { 1 << 6 } else { 0 }) | (prdtl << 16)); // CFL=5, W, PRDTL
        core::ptr::write_volatile(h.add(1), prdtl * 16); // PRDT byte count
        core::ptr::write_volatile(h.add(2), FIS as u32); // CTBA
        core::ptr::write_volatile(h.add(3), (FIS >> 32) as u32);
        // ---- PRDT（在命令表里，偏移 0x80）----
        if bytes != 0 {
            let p = (FIS + 128) as *mut u32;
            core::ptr::write_volatile(p, BUF as u32);
            core::ptr::write_volatile(p.add(1), (BUF >> 32) as u32);
            core::ptr::write_volatile(p.add(2), 0); // reserved
            // flags_size：低 22 位是字节数-1，bit31 是 I
            core::ptr::write_volatile(p.add(3), (bytes - 1) | (1 << 31));
        }
        // ---- H2D FIS ----
        let f = FIS as *mut u8;
        core::ptr::write_bytes(f, 0, 64);
        core::ptr::write_volatile(f.add(0), 0x27); // FIS type: H2D
        core::ptr::write_volatile(f.add(1), 0x80); // C=1, command
        core::ptr::write_volatile(f.add(2), cmd);
        core::ptr::write_volatile(f.add(3), 0); // feature low
        core::ptr::write_volatile(f.add(4), (lba & 0xFF) as u8);
        core::ptr::write_volatile(f.add(5), ((lba >> 8) & 0xFF) as u8);
        core::ptr::write_volatile(f.add(6), ((lba >> 16) & 0xFF) as u8);
        core::ptr::write_volatile(f.add(7), (1 << 6) as u8); // device: LBA
        core::ptr::write_volatile(f.add(8), ((lba >> 24) & 0xFF) as u8);
        core::ptr::write_volatile(f.add(9), ((lba >> 32) & 0xFF) as u8);
        core::ptr::write_volatile(f.add(10), ((lba >> 40) & 0xFF) as u8);
        core::ptr::write_volatile(f.add(11), 0);
        core::ptr::write_volatile(f.add(12), (count & 0xFF) as u8);
        core::ptr::write_volatile(f.add(13), ((count >> 8) & 0xFF) as u8);
        // 刷掉写缓冲，再敲 CI
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        port_w(PX_IS, 0xFFFF_FFFF);
        port_w(PX_CI, 1);
        let r = wait_ci_clear();
        r
    }
}

fn identify() {
    unsafe {
        core::ptr::write_bytes(BUF as *mut u8, 0, 512);
        if !issue(ATA_IDENTIFY, 0, 0, false, 512) {
            return;
        }
        let w = BUF as *const u16;
        let lba28 = core::ptr::read_volatile(w.add(60)) as u64
            | ((core::ptr::read_volatile(w.add(61)) as u64) << 16);
        let lba48 = core::ptr::read_volatile(w.add(100)) as u64
            | ((core::ptr::read_volatile(w.add(101)) as u64) << 16)
            | ((core::ptr::read_volatile(w.add(102)) as u64) << 32)
            | ((core::ptr::read_volatile(w.add(103)) as u64) << 48);
        SECTORS = if lba48 > 0 { lba48 } else { lba28 };
        PRESENT = SECTORS > 0;
    }
}

fn port_init(p: u32) {
    unsafe {
        PORT = p;
        // 停掉引擎
        let mut cmd = port_r(PX_CMD);
        cmd &= !(CMD_ST | CMD_FRE);
        port_w(PX_CMD, cmd);
        for _ in 0..200_000 {
            if port_r(PX_CMD) & (CMD_CR | CMD_FR) == 0 {
                break;
            }
        }
        port_w(PX_CLB, CLB as u32);
        port_w(PX_CLBU, (CLB >> 32) as u32);
        port_w(PX_FB, FIS as u32);
        port_w(PX_FBU, (FIS >> 32) as u32);
        port_w(PX_IS, 0xFFFF_FFFF);
        port_w(PX_SERR, 0xFFFF_FFFF);
        port_w(PX_CMD, 0x1000_4000 | CMD_SUD | CMD_POD | CMD_FRE | CMD_ST);
        port_w(PX_IE, 0);
        for _ in 0..200_000 {
            if port_r(PX_CMD) & CMD_FR == 0 {
                break;
            }
        }
    }
}

pub fn init() -> bool {
    let dev = match pci::find(0x01, 0x06, Some(0x01)) {
        Some(d) => d,
        None => {
            return false;
        }
    };
    // 打开 Bus Master + Memory Space，否则 HBA 不会做 DMA
    let cmd = pci::cfg_read(dev.bus, dev.dev, dev.func, 0x04);
    pci::cfg_write(dev.bus, dev.dev, dev.func, 0x04, cmd | 0x6);
    let bar = dev.bar(5);
    if bar == 0 || bar & 0xFFF != 0 {
        return false;
    }
    if !paging::map_device(paging::cr3(), ABAR_VA, bar, 0x2000, true) {
        return false;
    }
    let bar2 = pci::cfg_read(dev.bus, dev.dev, dev.func, 0x24);
    unsafe {
        ABAR = ABAR_VA;
        let clb = frame::alloc().unwrap_or(0);
        let fis = frame::alloc().unwrap_or(0);
        let buf = frame::alloc().unwrap_or(0);
        if clb == 0 || fis == 0 || buf == 0 {
            return false;
        }
        frame::zero(clb);
        frame::zero(fis);
        frame::zero(buf);
        CLB = clb;
        FIS = fis;
        BUF = buf;
        // 打开 AHCI 模式
        w32(HBA_GHC, r32(HBA_GHC) | (1 << 31));
    }
    let pi = r32(HBA_PI);
    for p in 0..32u32 {
        if pi & (1 << p) == 0 {
            continue;
        }
        unsafe { PORT = p };
        let ssts = port_r(PX_SSTS);
        let det = ssts & 0xF;
        let ipm = (ssts >> 8) & 0xF;
        if det != 3 || ipm != 1 {
            continue;
        }
        let sig = port_r(PX_SIG);
        if sig != 0x101 && sig != 0 {
            continue;
        }
        port_init(p);
        identify();
        unsafe {
            core::ptr::write_bytes(BUF as *mut u8, 0xAA, 512);
            let _ = issue(ATA_READ_DMA_EXT, 0, 1, false, 512);
        }
        if unsafe { PRESENT } {
            return true;
        }
    }
    false
}

pub fn present() -> bool {
    unsafe { PRESENT }
}

pub fn sectors() -> u64 {
    unsafe { SECTORS }
}

pub fn read_sectors(lba: u64, count: u32, buf: &mut [u8]) -> bool {
    if !present() {
        return false;
    }
    let mut done = 0u32;
    while done < count {
        let n = (count - done).min(8);
        let bytes = n * 512;
        if !issue(ATA_READ_DMA_EXT, lba + done as u64, n as u16, false, bytes) {
            return false;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(
                BUF as *const u8,
                buf.as_mut_ptr().add((done as usize) * 512),
                bytes as usize,
            );
        }
        done += n;
    }
    true
}

pub fn write_sectors(lba: u64, count: u32, buf: &[u8]) -> bool {
    if !present() {
        return false;
    }
    let mut done = 0u32;
    while done < count {
        let n = (count - done).min(8);
        let bytes = n * 512;
        unsafe {
            core::ptr::copy_nonoverlapping(
                buf.as_ptr().add((done as usize) * 512),
                BUF as *mut u8,
                bytes as usize,
            );
        }
        if !issue(ATA_WRITE_DMA_EXT, lba + done as u64, n as u16, true, bytes) {
            return false;
        }
        done += n;
    }
    issue(ATA_FLUSH_EXT, 0, 0, false, 0)
}
