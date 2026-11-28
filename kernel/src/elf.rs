//! 最小 ELF64 加载器：只处理 PT_LOAD，要求目标地址落在调用者给定的窗口内。

use crate::frame;
use crate::paging;

pub const ET_EXEC: u16 = 2;
pub const PT_LOAD: u32 = 1;
pub const PF_W: u32 = 2;
pub const PF_X: u32 = 1;

pub struct Loaded {
    pub entry: u64,
    pub image_end: u64,
}

#[inline]
unsafe fn rd_u16(p: u64) -> u16 {
    core::ptr::read_unaligned(p as *const u16)
}
#[inline]
unsafe fn rd_u32(p: u64) -> u32 {
    core::ptr::read_unaligned(p as *const u32)
}
#[inline]
unsafe fn rd_u64(p: u64) -> u64 {
    core::ptr::read_unaligned(p as *const u64)
}

/// 把模块 [mod_start, mod_end) 作为 ELF 载入 pml4 地址空间。
/// 该地址空间必须已经把 [window_base, window_base + window_size) 映射好（RW+U）。
pub fn load(
    pml4: u64,
    mod_start: u64,
    mod_end: u64,
    window_base: u64,
    window_size: u64,
) -> Result<Loaded, &'static str> {
    if mod_end <= mod_start || mod_start == 0 {
        return Err("empty module");
    }
    let ident = unsafe { core::ptr::read_volatile(mod_start as *const u32) };
    if ident != 0x464C_457F {
        return Err("not an ELF file");
    }
    let class = unsafe { core::ptr::read_volatile((mod_start + 4) as *const u8) };
    if class != 2 {
        return Err("not ELF64");
    }
    let e_type = unsafe { rd_u16(mod_start + 16) };
    if e_type != ET_EXEC {
        return Err("not ET_EXEC");
    }

    let entry = unsafe { rd_u64(mod_start + 0x18) };
    let phoff = unsafe { rd_u64(mod_start + 0x20) };
    let phentsize = unsafe { rd_u16(mod_start + 0x36) } as u64;
    let phnum = unsafe { rd_u16(mod_start + 0x38) } as u64;
    if phentsize < 56 || phnum == 0 || phnum > 32 {
        return Err("bad phdr table");
    }

    let window_end = window_base + window_size;
    let mut image_end = window_base;

    for i in 0..phnum {
        let ph = mod_start + phoff + i * phentsize;
        if ph + 56 > mod_end {
            return Err("phdr out of module");
        }
        let p_type = unsafe { rd_u32(ph) };
        if p_type != PT_LOAD {
            continue;
        }
        let p_flags = unsafe { rd_u32(ph + 4) };
        let p_offset = unsafe { rd_u64(ph + 8) };
        let p_vaddr = unsafe { rd_u64(ph + 0x10) };
        let p_filesz = unsafe { rd_u64(ph + 0x20) };
        let p_memsz = unsafe { rd_u64(ph + 0x28) };

        if p_memsz == 0 {
            continue;
        }
        if p_filesz > p_memsz {
            return Err("filesz > memsz");
        }
        let seg_end = p_vaddr.checked_add(p_memsz).ok_or("segment overflow")?;
        if p_vaddr < window_base || seg_end > window_end {
            return Err("segment outside user window");
        }
        let file_end = mod_start
            .checked_add(p_offset)
            .and_then(|v| v.checked_add(p_filesz))
            .ok_or("file range overflow")?;
        if file_end > mod_end || p_offset >= (mod_end - mod_start) {
            return Err("segment data out of module");
        }

        let page_start = p_vaddr & !0xFFF;
        let page_end = (seg_end + 0xFFF) & !0xFFF;
        let mut va = page_start;
        while va < page_end {
            let pa = paging::translate(pml4, va).ok_or("window not pre-mapped")?;
            // 复制本页与 [p_vaddr, p_vaddr+p_filesz) 的交集
            let copy_start = va.max(p_vaddr);
            let copy_end = (va + 4096).min(p_vaddr + p_filesz);
            if copy_start < copy_end {
                let src = mod_start + p_offset + (copy_start - p_vaddr);
                let dst = pa + (copy_start - va);
                let n = (copy_end - copy_start) as usize;
                unsafe {
                    core::ptr::copy_nonoverlapping(src as *const u8, dst as *mut u8, n);
                }
            }
            // 依据段属性重新设置页权限：可写 / 可执行
            let mut flags = paging::PTE_U | paging::PTE_P;
            if p_flags & PF_W != 0 {
                flags |= paging::PTE_W;
            }
            if p_flags & PF_X == 0 {
                flags |= paging::PTE_NX;
            }
            if !paging::merge_flags(pml4, va, flags) {
                return Err("merge_flags failed");
            }
            va += 4096;
        }

        if seg_end > image_end {
            image_end = seg_end;
        }
    }

    if entry < window_base || entry >= window_end {
        return Err("entry outside user window");
    }
    // entry 页必须存在
    if paging::translate(pml4, entry & !0xFFF).is_none() {
        return Err("entry not mapped");
    }

    Ok(Loaded { entry, image_end })
}

/// 把整个窗口映射为 RW+U+NX 的匿名内存（初始装载区 + 栈都用它）。
pub fn map_window(pml4: u64, base: u64, size: u64) -> Result<(), &'static str> {
    let mut va = base;
    let end = base + size;
    while va < end {
        let pa = frame::alloc().ok_or("out of frames while mapping window")?;
        frame::zero(pa);
        if !paging::map(pml4, va, pa, paging::PTE_W | paging::PTE_U | paging::PTE_NX) {
            return Err("map failed");
        }
        va += 4096;
    }
    Ok(())
}
