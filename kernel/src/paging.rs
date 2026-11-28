//! 四级页表操作。内核物理地址 = 虚拟地址（恒等映射）。

use crate::frame;

pub const PTE_P: u64 = 1 << 0;
pub const PTE_W: u64 = 1 << 1;
pub const PTE_U: u64 = 1 << 2;
pub const PTE_PS: u64 = 1 << 7;
pub const PTE_PCD: u64 = 1 << 4;   // cache disable（MMIO 必须）
pub const PTE_PWT: u64 = 1 << 3;   // write-through
pub const PTE_NX: u64 = 1 << 63;
pub const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

#[inline]
fn entry_ptr(table: u64, idx: usize) -> *mut u64 {
    unsafe { (table as *mut u64).add(idx) }
}

#[inline]
pub fn cr3() -> u64 {
    let v: u64;
    unsafe {
        core::arch::asm!("mov {}, cr3", out(reg) v, options(nomem, nostack, preserves_flags));
    }
    v & ADDR_MASK
}

pub fn set_cr3(pml4: u64) {
    unsafe {
        core::arch::asm!("mov cr3, {}", in(reg) pml4, options(nomem, nostack, preserves_flags));
    }
}

fn indices(va: u64) -> [usize; 4] {
    [
        ((va >> 39) & 0x1FF) as usize,
        ((va >> 30) & 0x1FF) as usize,
        ((va >> 21) & 0x1FF) as usize,
        ((va >> 12) & 0x1FF) as usize,
    ]
}

/// 新建一个地址空间：
///  - PML4[0] 指向一份**私有 PDPT**，其内容拷贝自内核 PDPT（只有 [0] 是内核 1GiB 恒等映射，
///    页表项 U=0，用户态不可访问）；
///  - 这样用户窗口（1GiB..2GiB，PDPT[1]）的中间页表是每个进程私有的，不会互相串改。
pub fn new_address_space() -> Option<u64> {
    let pml4 = frame::alloc()?;
    frame::zero(pml4);
    let pdpt = frame::alloc()?;
    frame::zero(pdpt);

    let kernel_pml4 = cr3();
    let kernel_pdpt = unsafe { *entry_ptr(kernel_pml4, 0) } & ADDR_MASK;
    // 拷贝 512 个 PDPT 项（内核只有第 0 项有效）
    unsafe {
        core::ptr::copy_nonoverlapping(
            kernel_pdpt as *const u64,
            pdpt as *mut u64,
            512,
        );
    }
    // U=1 让用户态可以穿透这一层去访问自己的窗口；内核恒等映射的最终页/2M 页 U=0，
    // 因此用户态仍无法访问内核内存。
    unsafe {
        *entry_ptr(pml4, 0) = pdpt | PTE_P | PTE_W | PTE_U;
    }
    Some(pml4)
}

/// 确保 va 处有 4K 映射；返回最终 PTE 指针。
fn walk_create(pml4: u64, va: u64) -> Option<*mut u64> {
    let idx = indices(va);
    let mut table = pml4;
    for level in 0..3 {
        let e = unsafe { *entry_ptr(table, idx[level]) };
        if e & PTE_P == 0 {
            let nt = frame::alloc()?;
            frame::zero(nt);
            unsafe {
                *entry_ptr(table, idx[level]) = nt | PTE_P | PTE_W | PTE_U;
            }
            table = nt;
        } else {
            table = e & ADDR_MASK;
        }
    }
    Some(unsafe { entry_ptr(table, idx[3]) })
}

/// 只查表，不创建。
pub fn walk(pml4: u64, va: u64) -> Option<*mut u64> {
    let idx = indices(va);
    let mut table = pml4;
    for level in 0..3 {
        let e = unsafe { *entry_ptr(table, idx[level]) };
        if e & PTE_P == 0 {
            return None;
        }
        if level == 2 && e & PTE_PS != 0 {
            return None;
        }
        table = e & ADDR_MASK;
    }
    let p = unsafe { entry_ptr(table, idx[3]) };
    let e = unsafe { *p };
    if e & PTE_P == 0 {
        None
    } else {
        Some(p)
    }
}

pub fn dump_chain(pml4: u64, va: u64) -> (u64, u64, u64) {
    let idx = indices(va);
    let e0 = unsafe { *entry_ptr(pml4, idx[0]) };
    let pdpt = e0 & ADDR_MASK;
    let e1 = unsafe { *entry_ptr(pdpt, idx[1]) };
    let pd = e1 & ADDR_MASK;
    let e2 = unsafe { *entry_ptr(pd, idx[2]) };
    (e0, e1, e2)
}

pub fn translate_any(pml4: u64, va: u64) -> Option<u64> {
    let idx = indices(va);
    let mut table = pml4;
    for level in 0..3 {
        let e = unsafe { *entry_ptr(table, idx[level]) };
        if e & PTE_P == 0 { return None; }
        if level == 2 && e & PTE_PS != 0 {
            return Some((e & ADDR_MASK & !0x1F_FFFF) | (va & 0x1F_FFFF));
        }
        table = e & ADDR_MASK;
    }
    let e = unsafe { *entry_ptr(table, idx[3]) };
    if e & PTE_P == 0 { None } else { Some((e & ADDR_MASK) | (va & 0xFFF)) }
}

pub fn translate(pml4: u64, va: u64) -> Option<u64> {
    walk(pml4, va).map(|p| (unsafe { *p } & ADDR_MASK) | (va & 0xFFF))
}

pub fn map(pml4: u64, va: u64, pa: u64, flags: u64) -> bool {
    match walk_create(pml4, va) {
        Some(p) => {
            unsafe {
                *p = (pa & ADDR_MASK) | (flags & !ADDR_MASK) | PTE_P;
            }
            true
        }
        None => false,
    }
}

/// 把设备物理区间映射进用户地址空间（MMIO）。
///  - 只建 4K 页，不合并不检查已有映射：已映射则返回 false（避免覆盖别人的页）
///  - 标志固定为 P|U|NX|PCD|PWT，可选 W（不缓存、不可执行）
pub fn map_device(pml4: u64, va: u64, pa: u64, len: u64, writable: bool) -> bool {
    if va & 0xFFF != 0 || pa & 0xFFF != 0 || len == 0 {
        return false;
    }
    let pages = (len + 0xFFF) / 0x1000;
    for i in 0..pages {
        let v = va + i * 0x1000;
        let p = pa + i * 0x1000;
        if walk(pml4, v).is_some() {
            return false; // 该 VA 已有映射，拒绝（不静默覆盖）
        }
        let mut flags = PTE_P | PTE_U | PTE_NX | PTE_PCD | PTE_PWT;
        if writable {
            flags |= PTE_W;
        }
        if !map(pml4, v, p, flags) {
            return false;
        }
    }
    true
}

pub fn set_flags(pml4: u64, va: u64, flags: u64) -> bool {
    match walk(pml4, va) {
        Some(p) => {
            let pa = unsafe { *p } & ADDR_MASK;
            unsafe {
                *p = pa | (flags & !ADDR_MASK) | PTE_P;
            }
            true
        }
        None => false,
    }
}

/// 合并页标志，并强制 W^X：一旦某页被要求可执行，就不再保留可写。
pub fn merge_flags(pml4: u64, va: u64, flags: u64) -> bool {
    match walk(pml4, va) {
        Some(p) => {
            let e = unsafe { *p };
            let pa = e & ADDR_MASK;
            let mut exec = (e & PTE_NX) == 0;
            let mut writable = (e & PTE_W) != 0;
            if flags & PTE_NX == 0 {
                exec = true;
            }
            if flags & PTE_W != 0 {
                writable = true;
            }
            let mut ne = pa | PTE_P | PTE_U;
            if writable && !exec {
                ne |= PTE_W;
            }
            if !exec {
                ne |= PTE_NX;
            }
            unsafe {
                *p = ne;
            }
            true
        }
        None => false,
    }
}

pub fn invlpg(va: u64) {
    unsafe {
        core::arch::asm!("invlpg [{}]", in(reg) va, options(nostack, preserves_flags));
    }
}
