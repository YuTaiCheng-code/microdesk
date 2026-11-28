//! 最小 PCI 枚举：只做配置空间读写（0xCF8 / 0xCFC），够找 AHCI 和 NVMe 控制器。
//! 没有任何 PCIe ECAM / MSI-X 支持：AHCI 和 NVMe 驱动都用轮询。

use crate::io::{inl, outl};

const CFG_ADDR: u16 = 0x0CF8;
const CFG_DATA: u16 = 0x0CFC;

pub fn cfg_read(bus: u8, dev: u8, func: u8, off: u8) -> u32 {
    let addr = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((dev as u32) << 11)
        | ((func as u32) << 8)
        | ((off as u32) & 0xFC);
    unsafe {
        outl(CFG_ADDR, addr);
        inl(CFG_DATA)
    }
}

pub fn cfg_write(bus: u8, dev: u8, func: u8, off: u8, v: u32) {
    let addr = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((dev as u32) << 11)
        | ((func as u32) << 8)
        | ((off as u32) & 0xFC);
    unsafe {
        outl(CFG_ADDR, addr);
        outl(CFG_DATA, v);
    }
}

#[derive(Clone, Copy)]
pub struct Dev {
    pub bus: u8,
    pub dev: u8,
    pub func: u8,
    pub vendor: u16,
    pub device: u16,
    pub class: u8,
    pub subclass: u8,
    pub prog_if: u8,
    /// 6 个 BAR 的原始值（未做 64 位合并）
    pub bars: [u32; 6],
}

impl Dev {
    /// 取第 n 个 BAR 的物理地址（处理 64-bit BAR）
    pub fn bar(&self, n: usize) -> u64 {
        let v = self.bars[n];
        if v & 1 != 0 {
            return (v & 0xFFFF_FFF0) as u64; // IO BAR
        }
        let lo = (v & 0xFFFF_FFF0) as u64;
        if v & 0x4 != 0 && n + 1 < 6 {
            lo | ((self.bars[n + 1] as u64) << 32)
        } else {
            lo
        }
    }
}

/// 扫描 bus 0..8 上的所有设备（QEMU 的 AHCI/NVMe 都在 bus 0）
pub fn scan(mut f: impl FnMut(&Dev)) {
    for bus in 0..8u8 {
        for dev in 0..32u8 {
            // 先读 vendor，0xFFFF 表示没有设备
            let v = cfg_read(bus, dev, 0, 0);
            if v & 0xFFFF == 0xFFFF || v & 0xFFFF == 0 {
                continue;
            }
            let hdr = cfg_read(bus, dev, 0, 0x0C);
            let multifunc = (hdr >> 16) & 0x80 != 0;
            let nfunc = if multifunc { 8 } else { 1 };
            for func in 0..nfunc {
                let vd = cfg_read(bus, dev, func, 0);
                if vd & 0xFFFF == 0xFFFF {
                    continue;
                }
                let cls = cfg_read(bus, dev, func, 0x08);
                let mut bars = [0u32; 6];
                for (i, b) in bars.iter_mut().enumerate() {
                    *b = cfg_read(bus, dev, func, 0x10 + (i as u8) * 4);
                }
                let d = Dev {
                    bus,
                    dev,
                    func,
                    vendor: (vd & 0xFFFF) as u16,
                    device: (vd >> 16) as u16,
                    class: (cls >> 24) as u8,
                    subclass: ((cls >> 16) & 0xFF) as u8,
                    prog_if: ((cls >> 8) & 0xFF) as u8,
                    bars,
                };
                f(&d);
            }
        }
    }
}

pub fn find(class: u8, subclass: u8, prog_if: Option<u8>) -> Option<Dev> {
    let mut found: Option<Dev> = None;
    scan(|d| {
        if found.is_none()
            && d.class == class
            && d.subclass == subclass
            && prog_if.map_or(true, |p| d.prog_if == p)
        {
            found = Some(*d);
        }
    });
    found
}
