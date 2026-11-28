//! 卷管理器：把探测到的 (块设备, 文件系统) 组合成"卷 1 / 卷 2"。
//! 卷 0 是 IDE 上的 SFS1（走老的 FS_* 系统调用），卷 1=AHCI、卷 2=NVMe。
//! 各操作只在 `impl Vol` 里做一次分派，避免每个函数重复 fat/exfat 判断。

use crate::block::{self, Kind};
use crate::exfat::ExFat;
use crate::fat::Fat;

#[derive(Clone, Copy)]
pub struct Vol {
    pub kind: Kind,
    pub label: &'static str,
    pub fat: Option<Fat>,
    pub exfat: Option<ExFat>,
    pub sectors: u64,
}

const EMPTY: Vol = Vol {
    kind: Kind::Ata,
    label: "none",
    fat: None,
    exfat: None,
    sectors: 0,
};

static mut VOLS: [Vol; 2] = [EMPTY; 2];

/// 探测一块盘：先试 FAT，再试 exFAT
fn probe(kind: Kind) -> Vol {
    let sectors = block::sectors(kind);
    let mut v = Vol { kind, label: "raw", fat: None, exfat: None, sectors };
    if let Some(f) = Fat::probe(kind) {
        v.label = f.label();
        v.fat = Some(f);
    } else if let Some(x) = ExFat::probe(kind) {
        v.label = x.label();
        v.exfat = Some(x);
    }
    v
}

pub fn init() {
    let devices = [
        (crate::ahci::present(), Kind::Ahci),
        (crate::nvme::present(), Kind::Nvme),
    ];
    for (i, (present, kind)) in devices.iter().enumerate() {
        if !*present {
            continue;
        }
        let v = probe(*kind);
        unsafe { VOLS[i] = v };
        crate::kprint!("[vol] {} {} {} sectors, {}\n", i + 1, kind.name(), v.sectors, v.label);
    }
}

pub fn get(id: usize) -> Option<&'static Vol> {
    let idx = id.checked_sub(1)?;
    let v = unsafe { VOLS.get(idx)? };
    if v.sectors == 0 { None } else { Some(v) }
}

impl Vol {
    pub fn read(&self, name: &[u8], out: &mut [u8]) -> i64 {
        if let Some(f) = self.fat {
            f.read_file(name, out)
        } else if let Some(x) = self.exfat {
            x.read_file(name, out)
        } else {
            -1
        }
    }

    pub fn write(&self, name: &[u8], data: &[u8]) -> i64 {
        if let Some(f) = self.fat {
            f.write_file(name, data)
        } else if let Some(x) = self.exfat {
            x.write_file(name, data)
        } else {
            -1
        }
    }

    pub fn delete(&self, name: &[u8]) -> i64 {
        if let Some(f) = self.fat {
            f.delete(name)
        } else if let Some(x) = self.exfat {
            x.delete(name)
        } else {
            -1
        }
    }

    pub fn stat(&self, name: &[u8]) -> i64 {
        if let Some(f) = self.fat {
            f.stat(name)
        } else if let Some(x) = self.exfat {
            x.stat(name)
        } else {
            -1
        }
    }

    pub fn count(&self) -> i64 {
        if let Some(f) = self.fat {
            f.count() as i64
        } else if let Some(x) = self.exfat {
            x.count() as i64
        } else {
            0
        }
    }

    pub fn list(&self, idx: usize, out: &mut [u8]) -> i64 {
        let mut nm = [0u8; 64];
        let mut nm12 = [0u8; 12];
        let mut sz = 0u32;
        let is_fat = self.fat.is_some();
        let ok = if let Some(f) = self.fat {
            f.list(idx, &mut nm12, &mut sz)
        } else if let Some(x) = self.exfat {
            x.list(idx, &mut nm, &mut sz)
        } else {
            false
        };
        if is_fat && ok {
            nm[..12].copy_from_slice(&nm12);
        }
        if !ok {
            return -1;
        }
        let n = nm.iter().position(|&c| c == 0).unwrap_or(nm.len());
        let take = n.min(out.len());
        out[..take].copy_from_slice(&nm[..take]);
        take as i64
    }
}

pub fn list(id: usize, idx: usize, out: &mut [u8]) -> i64 {
    get(id).map_or(-1, |v| v.list(idx, out))
}

pub fn read(id: usize, name: &[u8], out: &mut [u8]) -> i64 {
    get(id).map_or(-1, |v| v.read(name, out))
}

pub fn write(id: usize, name: &[u8], data: &[u8]) -> i64 {
    get(id).map_or(-1, |v| v.write(name, data))
}

pub fn delete(id: usize, name: &[u8]) -> i64 {
    get(id).map_or(-1, |v| v.delete(name))
}

pub fn stat(id: usize, name: &[u8]) -> i64 {
    get(id).map_or(-1, |v| v.stat(name))
}

pub fn count(id: usize) -> i64 {
    get(id).map_or(-1, |v| v.count())
}

pub fn sectors(id: usize) -> u64 {
    get(id).map_or(0, |v| v.sectors)
}

pub fn label(id: usize) -> &'static str {
    get(id).map_or("none", |v| v.label)
}

pub fn dbg_fat(id: usize) -> Option<(u64, u64, u32, u32, u32, bool)> {
    get(id).and_then(|v| v.fat.map(|f| f.dbg()))
}

pub fn kind_name(id: usize) -> &'static str {
    get(id).map_or("-", |v| v.kind.name())
}
