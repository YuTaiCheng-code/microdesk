//! 物理页帧分配器：位图 + first-fit（支持连续多帧，供内核栈使用）。
//! 只管理 1MiB..1GiB 且 multiboot2 标记为可用的物理内存。

use crate::mb2::BootInfo;

pub const PAGE_SIZE: u64 = 4096;
pub const MAX_FRAMES: usize = 1 << 18; // 256K frames = 1GiB
const WORDS: usize = MAX_FRAMES / 64;
const LOW_LIMIT: u64 = 0x0010_0000; // 1MiB 以下保留
const HIGH_LIMIT: u64 = 0x4000_0000; // 恒等映射只覆盖 1GiB

static mut BITMAP: [u64; WORDS] = [!0u64; WORDS];
static mut HINT: usize = 1;
static mut FREE_COUNT: usize = 0;

#[inline]
fn bitmap() -> &'static mut [u64; WORDS] {
    unsafe { &mut *core::ptr::addr_of_mut!(BITMAP) }
}

#[inline]
fn set_used(f: usize) {
    bitmap()[f / 64] |= 1u64 << (f % 64);
}

#[inline]
fn clear_used(f: usize) {
    bitmap()[f / 64] &= !(1u64 << (f % 64));
}

#[inline]
fn is_used(f: usize) -> bool {
    bitmap()[f / 64] & (1u64 << (f % 64)) != 0
}

extern "C" {
    static __kernel_start: u8;
    static __kernel_end: u8;
}

fn reserve_range(start: u64, end: u64) {
    let s = (start & !(PAGE_SIZE - 1)) / PAGE_SIZE;
    let e = ((end + PAGE_SIZE - 1) & !(PAGE_SIZE - 1)) / PAGE_SIZE;
    let mut i = s as usize;
    while i < (e as usize).min(MAX_FRAMES) {
        if !is_used(i) {
            set_used(i);
            unsafe {
                FREE_COUNT -= 1;
            }
        }
        i += 1;
    }
}

pub fn init(info: &BootInfo) {
    // 全部标记为占用
    for w in bitmap().iter_mut() {
        *w = !0u64;
    }
    unsafe {
        FREE_COUNT = 0;
    }

    for r in 0..info.region_count {
        let reg = info.regions[r];
        if reg.kind != 1 {
            continue;
        }
        let mut start = reg.base.max(LOW_LIMIT);
        let end = (reg.base.saturating_add(reg.len)).min(HIGH_LIMIT);
        start = (start + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
        let end = end & !(PAGE_SIZE - 1);
        let mut a = start;
        while a + PAGE_SIZE <= end {
            let f = (a / PAGE_SIZE) as usize;
            if f < MAX_FRAMES && is_used(f) {
                clear_used(f);
                unsafe {
                    FREE_COUNT += 1;
                }
            }
            a += PAGE_SIZE;
        }
    }

    // 内核自身与 GRUB 模块必须保留
    let ks = unsafe { core::ptr::addr_of!(__kernel_start) as u64 };
    let ke = unsafe { core::ptr::addr_of!(__kernel_end) as u64 };
    reserve_range(ks, ke);
    for i in 0..info.module_count {
        let m = info.modules[i];
        reserve_range(m.start, m.end);
    }
    // 低 1MiB 与多引导信息本身
    reserve_range(0, LOW_LIMIT);
    // 预留 64KiB 给窗口请求环（固定物理地址，谁都不许分配）
    reserve_range(0x0100_0000, 0x0101_0000);
    if info.region_count == 0 {
        // 兜底：没有 mmap 就假定 1MiB..256MiB
        let mut a = LOW_LIMIT;
        while a < 0x1000_0000 {
            let f = (a / PAGE_SIZE) as usize;
            if is_used(f) {
                clear_used(f);
                unsafe {
                    FREE_COUNT += 1;
                }
            }
            a += PAGE_SIZE;
        }
        reserve_range(ks, ke);
        reserve_range(0, LOW_LIMIT);
    }

    unsafe {
        HINT = 1;
    }
}

pub fn page_is_used(pa: u64) -> bool { is_used((pa/PAGE_SIZE) as usize) }

pub fn free_frames() -> usize {
    unsafe { FREE_COUNT }
}

/// 分配一帧，返回物理地址（未清零）。
pub fn alloc() -> Option<u64> {
    let mut i = unsafe { HINT };
    let mut scanned = 0usize;
    while scanned < MAX_FRAMES {
        if i >= MAX_FRAMES {
            i = 1;
        }
        if !is_used(i) {
            set_used(i);
            unsafe {
                FREE_COUNT -= 1;
                HINT = i + 1;
            }
            return Some((i as u64) * PAGE_SIZE);
        }
        i += 1;
        scanned += 1;
    }
    None
}

/// 分配连续 n 帧，返回起始物理地址。
pub fn alloc_contiguous(n: usize) -> Option<u64> {
    if n == 0 || n > 1024 {
        return None;
    }
    let mut run = 0usize;
    let mut start = 1usize;
    let mut i = 1usize;
    while i < MAX_FRAMES {
        if is_used(i) {
            run = 0;
            i += 1;
            start = i;
        } else {
            if run == 0 {
                start = i;
            }
            run += 1;
            if run == n {
                for f in start..start + n {
                    set_used(f);
                }
                unsafe {
                    FREE_COUNT -= n;
                    HINT = start + n;
                }
                return Some((start as u64) * PAGE_SIZE);
            }
            i += 1;
        }
    }
    None
}

pub fn zero(phys: u64) {
    unsafe {
        core::ptr::write_bytes(phys as *mut u8, 0, PAGE_SIZE as usize);
    }
}
