//! 块设备抽象层：把 IDE(PATA) / AHCI(SATA) / NVMe 统一成 (read, write, sectors)。
//! 文件系统驱动只依赖这一层，不再各写一遍端口代码。

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ata,
    Ahci,
    Nvme,
}

impl Kind {
    pub fn name(&self) -> &'static str {
        match self {
            Kind::Ata => "ata",
            Kind::Ahci => "sata",
            Kind::Nvme => "nvme",
        }
    }
}

// 所有块操作走一把全局锁：PATA 的 PIO 是一次完整的事务，
// 两个进程同时读同一块盘会互相踩状态机（GUI 刷新文件列表 + shell 读 ELF 就会撞）。
use core::sync::atomic::{AtomicBool, Ordering};

static BUSY: AtomicBool = AtomicBool::new(false);

struct Guard;
impl Guard {
    fn new() -> Guard {
        while BUSY.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            core::hint::spin_loop();
        }
        Guard
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

pub fn read(kind: Kind, lba: u64, count: u32, buf: &mut [u8]) -> bool {
    let _g = Guard::new();
    match kind {
        Kind::Ata => crate::ata::read_sectors(lba as u32, count as u8, buf),
        Kind::Ahci => crate::ahci::read_sectors(lba, count, buf),
        Kind::Nvme => crate::nvme::read_sectors(lba, count, buf),
    }
}

pub fn write(kind: Kind, lba: u64, count: u32, buf: &[u8]) -> bool {
    let _g = Guard::new();
    match kind {
        Kind::Ata => crate::ata::write_sectors(lba as u32, count as u8, buf),
        Kind::Ahci => crate::ahci::write_sectors(lba, count, buf),
        Kind::Nvme => crate::nvme::write_sectors(lba, count, buf),
    }
}

pub fn sectors(kind: Kind) -> u64 {
    match kind {
        Kind::Ata => crate::ata::sectors(),
        Kind::Ahci => crate::ahci::sectors(),
        Kind::Nvme => crate::nvme::sectors(),
    }
}
