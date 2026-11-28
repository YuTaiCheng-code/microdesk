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

// ---------------------------------------------------------------- 共享对象(.so)
pub const ET_DYN: u16 = 3;
pub const PT_DYNAMIC: u32 = 2;
const DT_NULL: u64 = 0;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_RELAENT: u64 = 9;
const DT_SYMTAB: u64 = 6;
const DT_SYMENT: u64 = 11;
const R_X86_64_RELATIVE: u32 = 8;
const R_X86_64_64: u32 = 1;
const R_X86_64_GLOB_DAT: u32 = 6;
const R_X86_64_JUMP_SLOT: u32 = 7;

pub struct Shared {
    pub base: u64,
    /// 实际装载到的末尾（未按页对齐）
    pub end: u64,
    pub relocs: u32,
}

/// 把 ET_DYN 共享对象装入 [base, base+size)。
/// 调用前该窗口必须已映射（用户镜像窗口默认整段 RW+NX，这里按段属性重设权限）。
/// 目前实现"静态绑定"的最小动态链接：只处理 PT_LOAD 与 RELA 里的
/// R_X86_64_RELATIVE / R_X86_64_64，足够支撑 -fPIC 编出来的库。
pub fn load_shared(
    pml4: u64,
    mod_start: u64,
    mod_end: u64,
    base: u64,
    size: u64,
) -> Result<Shared, &'static str> {
    if mod_end <= mod_start || mod_start == 0 {
        return Err("empty module");
    }
    if unsafe { core::ptr::read_volatile(mod_start as *const u32) } != 0x464C_457F {
        return Err("not an ELF file");
    }
    if unsafe { core::ptr::read_volatile((mod_start + 4) as *const u8) } != 2 {
        return Err("not ELF64");
    }
    if unsafe { rd_u16(mod_start + 16) } != ET_DYN {
        return Err("not ET_DYN");
    }
    let phoff = unsafe { rd_u64(mod_start + 0x20) };
    let phentsize = unsafe { rd_u16(mod_start + 0x36) } as u64;
    let phnum = unsafe { rd_u16(mod_start + 0x38) } as u64;
    if phentsize < 56 || phnum == 0 || phnum > 32 {
        return Err("bad phdr table");
    }

    let limit = base + size;
    let mut end = base;
    let mut dyn_off = 0u64;
    let mut dyn_sz = 0u64;

    for i in 0..phnum {
        let ph = mod_start + phoff + i * phentsize;
        if ph + 56 > mod_end {
            return Err("phdr out of module");
        }
        let p_type = unsafe { rd_u32(ph) };
        if p_type == PT_DYNAMIC {
            dyn_off = mod_start + unsafe { rd_u64(ph + 8) };
            dyn_sz = unsafe { rd_u64(ph + 0x20) };
            continue;
        }
        if p_type != PT_LOAD {
            continue;
        }
        let p_flags = unsafe { rd_u32(ph + 4) };
        let p_offset = unsafe { rd_u64(ph + 8) };
        let p_vaddr = base + unsafe { rd_u64(ph + 0x10) };
        let p_filesz = unsafe { rd_u64(ph + 0x20) };
        let p_memsz = unsafe { rd_u64(ph + 0x28) };
        if p_memsz == 0 {
            continue;
        }
        if p_filesz > p_memsz {
            return Err("filesz > memsz");
        }
        let seg_end = p_vaddr.checked_add(p_memsz).ok_or("segment overflow")?;
        if seg_end > limit {
            return Err("segment outside shared window");
        }
        let file_end = mod_start + p_offset + p_filesz;
        if file_end > mod_end {
            return Err("segment data out of module");
        }
        let mut va = p_vaddr & !0xFFF;
        let page_end = (seg_end + 0xFFF) & !0xFFF;
        while va < page_end {
            let pa = paging::translate(pml4, va).ok_or("shared window not mapped")?;
            let copy_start = va.max(p_vaddr);
            let copy_end = (va + 4096).min(p_vaddr + p_filesz);
            if copy_start < copy_end {
                let src = mod_start + p_offset + (copy_start - p_vaddr);
                let dst = pa + (copy_start - va);
                let n = (copy_end - copy_start) as usize;
                unsafe { core::ptr::copy_nonoverlapping(src as *const u8, dst as *mut u8, n) };
            }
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
        if seg_end > end {
            end = seg_end;
        }
    }

    // 处理动态段里的重定位
    let mut relocs = 0u32;
    if dyn_off != 0 && dyn_sz >= 16 {
        let mut rela = 0u64;
        let mut relasz = 0u64;
        let mut relaent = 24u64;
        let mut symtab = 0u64;
        let mut syment = 24u64;
        let mut p = dyn_off;
        let dend = dyn_off + dyn_sz;
        while p + 16 <= dend {
            let tag = unsafe { rd_u64(p) };
            let val = unsafe { rd_u64(p + 8) };
            if tag == DT_NULL {
                break;
            }
            match tag {
                DT_RELA => rela = base + val,
                DT_RELASZ => relasz = val,
                DT_RELAENT => relaent = val,
                DT_SYMTAB => symtab = base + val,
                DT_SYMENT => syment = val,
                _ => {}
            }
            p += 16;
        }
        if rela != 0 && relaent >= 24 {
            let mut r = rela;
            let rend = rela + relasz;
            while r + 24 <= rend {
                let r_offset = unsafe { rd_u64(r) };
                let r_info = unsafe { rd_u64(r + 8) };
                let r_addend = unsafe { rd_u64(r + 16) } as i64;
                let r_type = (r_info & 0xFFFF_FFFF) as u32;
                let target = base + r_offset;
                if target >= base && target + 8 <= limit {
                    match r_type {
                        R_X86_64_RELATIVE => unsafe {
                            core::ptr::write_unaligned(
                                target as *mut u64,
                                (base as i64 + r_addend) as u64,
                            );
                        },
                        // 静态绑定：本库内已解析的绝对地址
                        R_X86_64_64 => unsafe {
                            core::ptr::write_unaligned(target as *mut u64, r_addend as u64);
                        },
                        // GOT/PLT 项：按符号表把本库自己的符号地址填进去
                        R_X86_64_GLOB_DAT | R_X86_64_JUMP_SLOT => {
                            let idx = (r_info >> 32) as usize;
                            if symtab == 0 || syment < 24 {
                                return Err("reloc without symtab");
                            }
                            let sym = symtab + (idx as u64) * syment;
                            if sym + 24 > limit {
                                return Err("symtab entry out of module");
                            }
                            let st_value = unsafe { rd_u64(sym + 8) };
                            unsafe {
                                core::ptr::write_unaligned(target as *mut u64, base + st_value);
                            }
                        },
                        _ => return Err("unsupported relocation"),
                    }
                    relocs += 1;
                }
                r += relaent;
            }
        }
    }

    Ok(Shared { base, end, relocs })
}
