//! NVMe 驱动（轮询版）：admin 队列 Identify + 一对 I/O 队列做 4 KiB 粒度的读写。
//! 只支持 NVM 命令集、4 KiB 页、单命名空间（NSID=1）。

use crate::frame;
use crate::paging;
use crate::pci;

const BAR_VA: u64 = 0xB100_0000;

const CAP: u64 = 0x00;
const CC: u64 = 0x14;
const CSTS: u64 = 0x1C;
const AQA: u64 = 0x24;
const ASQ: u64 = 0x28;
const ACQ: u64 = 0x30;
const SQ0_TDBL: u64 = 0x1000;

static mut BAR: u64 = 0;
static mut ASQ_P: u64 = 0;
static mut ACQ_P: u64 = 0;
static mut IOSQ: u64 = 0;
static mut IOCQ: u64 = 0;
static mut DBUF: u64 = 0;   // 读缓冲
static mut WDBUF: u64 = 0;  // 写缓冲（与读分开，避免读前清零踩掉写 DMA 源）
static mut SECTORS: u64 = 0;
static mut LBA_SHIFT: u32 = 9;
static mut PRESENT: bool = false;
static mut A_PHASE: bool = true;
static mut I_PHASE: bool = true;
static mut ACQ_HEAD: u32 = 0;
static mut ASQ_TAIL: u32 = 0;
static mut ICQ_HEAD: u32 = 0;
static mut ISQ_TAIL: u32 = 0;
static mut DBUF_OK: bool = false;

fn r32(off: u64) -> u32 {
    unsafe { core::ptr::read_volatile((BAR + off) as *const u32) }
}
fn r64(off: u64) -> u64 {
    unsafe { core::ptr::read_volatile((BAR + off) as *const u64) }
}
fn w32(off: u64, v: u32) {
    unsafe { core::ptr::write_volatile((BAR + off) as *mut u32, v) }
}
fn w64(off: u64, v: u64) {
    unsafe { core::ptr::write_volatile((BAR + off) as *mut u64, v) }
}

fn spin_ready(on: bool) -> bool {
    for _ in 0..2_000_000u32 {
        let ready = r32(CSTS) & 1 != 0;
        if ready == on {
            return true;
        }
    }
    false
}

/// 提交一条 admin 命令并等完成，返回 (status, result_low)
fn admin(op: u8, nsid: u32, prp1: u64, dw10: u32, dw11: u32) -> (u16, u32) {
    unsafe {
        let slot = ASQ_TAIL;
        ASQ_TAIL = (ASQ_TAIL + 1) & 63;
        let e = (ASQ_P + slot as u64 * 64) as *mut u32;
        core::ptr::write_bytes(e as *mut u8, 0, 64);
        core::ptr::write_volatile(e, op as u32);
        core::ptr::write_volatile(e.add(1), nsid);
        core::ptr::write_volatile(e.add(6), prp1 as u32);
        core::ptr::write_volatile(e.add(7), (prp1 >> 32) as u32);
        core::ptr::write_volatile(e.add(10), dw10);
        core::ptr::write_volatile(e.add(11), dw11);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        w32(SQ0_TDBL, ASQ_TAIL);
        let cq = (ACQ_P + (ACQ_HEAD as u64) * 16) as *mut u32;
        for _ in 0..4_000_000u32 {
            let d3 = core::ptr::read_volatile(cq.add(3));
            let phase = ((d3 >> 16) & 1) != 0;
            if phase != unsafe { A_PHASE } {
                continue;
            }
            let st = ((d3 >> 17) & 0x7FFF) as u16;
            let res = core::ptr::read_volatile(cq.add(0));
            ACQ_HEAD = (ACQ_HEAD + 1) & 63;
            if ACQ_HEAD == 0 {
                unsafe { A_PHASE = !A_PHASE };
            }
            w32(SQ0_TDBL + 4, ACQ_HEAD);
            return (st, res);
        }
        (0xFFFF, 0)
    }
}

fn create_queues() -> bool {
    unsafe {
        // IO CQ: qid 1, 64 entries, PC=1
        let (st, _) = admin(0x05, 0, IOCQ, 1 | (63 << 16), 1);
        if st != 0 {
            return false;
        }
        // IO SQ: qid 1, 64 entries, PC=1 | CQID=1
        let (st, _) = admin(0x01, 0, IOSQ, 1 | (63 << 16), 1 | (1 << 16));
        if st != 0 {
            return false;
        }
        true
    }
}

fn identify_ns() -> bool {
    unsafe {
        let mut st = 0u16;
        let mut ok = false;
        for _ in 0..3 {
            unsafe { frame::zero(DBUF); }
            let (s2, _res) = admin(0x06, 1, DBUF, 0, 0); // CNS=0 identify namespace
            st = s2;
            if s2 == 0 {
                let mut v = 0u32;
                for _ in 0..2_000_000u32 {
                    v = core::ptr::read_volatile(DBUF as *const u32);
                    if v != 0 { break; }
                }
                if v != 0 { ok = true; break; }
            }
        }
        if st != 0 {
            return false;
        }
        if !ok {
            return false;
        }
        let size = core::ptr::read_volatile(DBUF as *const u64);
        let flbas = core::ptr::read_volatile((DBUF + 26) as *const u8) & 0x0F;
        let lbaf = core::ptr::read_volatile((DBUF + 128 + (flbas as u64) * 4) as *const u32);
        let ds = ((lbaf >> 16) & 0xFF) as u32; // log2(bytes)
        SECTORS = size;
        LBA_SHIFT = if ds >= 9 && ds <= 12 { ds } else { 9 };
        size > 0
    }
}

/// 一条 IO 命令：opcode 0x01/0x02/0x00(flush)，最多 8 个 512B 扇区
fn io_cmd(op: u8, nsid: u32, slba: u64, nlb: u32, write: bool, prp: u64) -> bool {
    unsafe {
        let slot = ISQ_TAIL;
        ISQ_TAIL = (ISQ_TAIL + 1) & 63;
        let e = (IOSQ + slot as u64 * 64) as *mut u32;
        core::ptr::write_bytes(e as *mut u8, 0, 64);
        core::ptr::write_volatile(e, op as u32);
        core::ptr::write_volatile(e.add(1), nsid);
        core::ptr::write_volatile(e.add(6), prp as u32);
        core::ptr::write_volatile(e.add(7), (prp >> 32) as u32);
        core::ptr::write_volatile(e.add(10), slba as u32);
        core::ptr::write_volatile(e.add(11), (slba >> 32) as u32);
        core::ptr::write_volatile(e.add(12), nlb.saturating_sub(1) & 0xFFFF);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        w32(SQ0_TDBL + 8, ISQ_TAIL); // qid=1 SQ tail
        for _ in 0..4_000_000u32 {
            // 必须读队头对应的 CQ 项，而不是固定 slot 0
            let cq = (IOCQ + (ICQ_HEAD as u64) * 16) as *mut u32;
            let d3 = core::ptr::read_volatile(cq.add(3));
            let phase = ((d3 >> 16) & 1) != 0;
            let st = (d3 >> 17) & 0x7FFF;
            if phase != I_PHASE {
                continue;
            }
                ICQ_HEAD = (ICQ_HEAD + 1) & 63;
            if ICQ_HEAD == 0 {
                I_PHASE = !I_PHASE;
            }
            w32(SQ0_TDBL + 12, ICQ_HEAD); // qid=1 CQ head
            if st != 0 {
                unsafe { DBUF_OK = false; }
                return false;
            }
            return true;
        }
        let _ = write;
        unsafe { DBUF_OK = false; }
    }
    false
}

pub fn init() -> bool {
    let dev = match pci::find(0x01, 0x08, Some(0x02)) {
        Some(d) => d,
        None => {
            return false;
        }
    };
    let cmd = pci::cfg_read(dev.bus, dev.dev, dev.func, 0x04);
    pci::cfg_write(dev.bus, dev.dev, dev.func, 0x04, cmd | 0x6);
    let bar = dev.bar(0);
    if bar == 0 {
        return false;
    }
    if !paging::map_device(paging::cr3(), BAR_VA, bar, 0x4000, true) {
        return false;
    }
    unsafe {
        BAR = BAR_VA;
        let cap = r64(CAP);
        let mqes = (cap & 0xFFFF) as u32;
        let dstrd = ((cap >> 32) & 0xF) as u32;
        if mqes < 5 {
            return false;
        }
        // 关控制器
        w32(CC, r32(CC) & !1);
        if !spin_ready(false) {
            return false;
        }
        let asq = frame::alloc().unwrap_or(0);
        let acq = frame::alloc().unwrap_or(0);
        let isq = frame::alloc().unwrap_or(0);
        let icq = frame::alloc().unwrap_or(0);
        let dbuf = frame::alloc().unwrap_or(0);
        let wdbuf = frame::alloc().unwrap_or(0);
        if asq == 0 || acq == 0 || isq == 0 || icq == 0 || dbuf == 0 || wdbuf == 0 {
            return false;
        }
        for f in [asq, acq, isq, icq, dbuf, wdbuf] {
            frame::zero(f);
        }
        ASQ_P = asq;
        ACQ_P = acq;
        IOSQ = isq;
        IOCQ = icq;
        DBUF = dbuf;
        WDBUF = wdbuf;
        w64(ASQ, asq);
        w64(ACQ, acq);
        w32(AQA, 63 | (63 << 16));
        // CC: EN=1, IOSQES=6, IOCQES=4
        w32(CC, 1 | (6 << 16) | (4 << 20));
        if !spin_ready(true) {
            return false;
        }
    }
    if !create_queues() || !identify_ns() {
        return false;
    }
    unsafe { PRESENT = true };
    true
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
        // QEMU 有时先把 CQ 写好、DMA 稍后才落地：整页清零当哨兵
        unsafe { frame::zero(DBUF); }
        if !io_cmd(0x02, 1, lba + done as u64, n, false, unsafe { DBUF }) {
            return false;
        }
        unsafe {
            let mut guard = 0u32;
            while core::ptr::read_volatile(DBUF as *const u32) == 0 && guard < 2_000_000 {
                guard += 1;
            }
        }
        unsafe {
            core::ptr::copy_nonoverlapping(
                DBUF as *const u8,
                buf.as_mut_ptr().add(done as usize * 512),
                n as usize * 512,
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
        unsafe {
            core::ptr::copy_nonoverlapping(
                buf.as_ptr().add(done as usize * 512),
                WDBUF as *mut u8,
                n as usize * 512,
            );
        }
        if !io_cmd(0x01, 1, lba + done as u64, n, true, unsafe { WDBUF }) {
            return false;
        }
        // QEMU 的完成中断可能早于 DMA 落地：等一会儿再复用/返回
        unsafe {
            for _ in 0..200_000u32 {
                core::ptr::read_volatile(WDBUF as *const u8);
            }
        }
        done += n;
    }
    io_cmd(0x00, 0xFFFF_FFFF, 0, 0, false, unsafe { WDBUF }) // flush
}
