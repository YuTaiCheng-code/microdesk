//! multiboot2 信息结构解析（只读，不做任何分配）。

#[derive(Clone, Copy)]
pub struct MemRegion {
    pub base: u64,
    pub len: u64,
    pub kind: u32,
}

impl MemRegion {
    pub const EMPTY: MemRegion = MemRegion { base: 0, len: 0, kind: 0 };
}

#[derive(Clone, Copy)]
pub struct Module {
    pub start: u64,
    pub end: u64,
    pub cmdline: [u8; 32],
    pub cmdline_len: usize,
}

impl Module {
    pub const EMPTY: Module = Module { start: 0, end: 0, cmdline: [0; 32], cmdline_len: 0 };
}

pub const MAX_REGIONS: usize = 64;
pub const MAX_MODULES: usize = 4;

/// multiboot2 framebuffer 标签（type 8）给出的线性帧缓冲信息。
#[derive(Clone, Copy)]
pub struct FbInfo {
    pub addr: u64,
    pub pitch: u32,
    pub width: u32,
    pub height: u32,
    pub bpp: u8,
    pub kind: u8,
}

pub struct BootInfo {
    pub regions: [MemRegion; MAX_REGIONS],
    pub region_count: usize,
    pub modules: [Module; MAX_MODULES],
    pub module_count: usize,
    pub fb: Option<FbInfo>,
}

#[inline]
unsafe fn rd_u32(p: u64) -> u32 {
    core::ptr::read_unaligned(p as *const u32)
}

#[inline]
unsafe fn rd_u64(p: u64) -> u64 {
    core::ptr::read_unaligned(p as *const u64)
}

pub fn parse(base: u64) -> BootInfo {
    let mut bi = BootInfo {
        regions: [MemRegion::EMPTY; MAX_REGIONS],
        region_count: 0,
        modules: [Module::EMPTY; MAX_MODULES],
        module_count: 0,
        fb: None,
    };
    if base == 0 {
        return bi;
    }

    let total = unsafe { rd_u32(base) } as usize;
    if total < 16 || total > (1 << 20) {
        return bi;
    }

    let mut off = 8usize;
    while off + 8 <= total {
        let p = base + off as u64;
        let ty = unsafe { rd_u32(p) };
        let size = unsafe { rd_u32(p + 4) } as usize;
        if size < 8 || off + size > total {
            break;
        }

        match ty {
            3 => {
                // module
                if bi.module_count < MAX_MODULES && size >= 16 {
                    let mut m = Module::EMPTY;
                    m.start = unsafe { rd_u32(p + 8) } as u64;
                    m.end = unsafe { rd_u32(p + 12) } as u64;
                    let name_len = (size - 16).min(31);
                    let name_ptr = p + 16;
                    for i in 0..name_len {
                        let b = unsafe { core::ptr::read_volatile((name_ptr + i as u64) as *const u8) };
                        m.cmdline[i] = b;
                    }
                    m.cmdline_len = name_len;
                    bi.modules[bi.module_count] = m;
                    bi.module_count += 1;
                }
            }
            8 => {
                // framebuffer info: addr u64, pitch u32, width, height, bpp u8, type u8
                if size >= 32 {
                    let addr = unsafe { rd_u64(p + 8) };
                    let pitch = unsafe { rd_u32(p + 16) };
                    let width = unsafe { rd_u32(p + 20) };
                    let height = unsafe { rd_u32(p + 24) };
                    let bpp = unsafe { core::ptr::read_volatile((p + 28) as *const u8) };
                    let kind = unsafe { core::ptr::read_volatile((p + 29) as *const u8) };
                    if width > 0 && height > 0 && bpp > 0 {
                        bi.fb = Some(FbInfo { addr, pitch, width, height, bpp, kind });
                    }
                }
            }
            6 => {
                // memory map
                if size >= 16 {
                    let entry_size = unsafe { rd_u32(p + 8) } as usize;
                    if entry_size >= 24 {
                        let entries_start = p + 16;
                        let entries_bytes = size - 16;
                        let mut i = 0usize;
                        while i + entry_size <= entries_bytes {
                            let e = entries_start + i as u64;
                            if bi.region_count < MAX_REGIONS {
                                let r = MemRegion {
                                    base: unsafe { rd_u64(e) },
                                    len: unsafe { rd_u64(e + 8) },
                                    kind: unsafe { rd_u32(e + 16) },
                                };
                                if r.len > 0 {
                                    bi.regions[bi.region_count] = r;
                                    bi.region_count += 1;
                                }
                            }
                            i += entry_size;
                        }
                    }
                }
            }
            _ => {}
        }

        off = (off + size + 7) & !7usize;
    }

    bi
}
