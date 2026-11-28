//! 动态链接冒烟测试：dlopen("hello.so") + 自己解析 .dynsym 做 dlsym。
//!
//! 分工：
//!   - 内核 SYS_DL_OPEN 负责把 ET_DYN 映射到 USER_SO_BASE 并修好 RELATIVE/GLOB_DAT；
//!   - 用户态负责按 ELF 节表找 .dynsym/.dynstr，把符号名换成"基址 + st_value"。

use crate::{sys3, sys4, write};

const SYS_FS_READ: u64 = 14;
const SYS_DL_OPEN: u64 = 63;
const SYS_EXIT: u64 = 4;
const SYS_SLEEP: u64 = 19;

const SHT_DYNSYM: u32 = 11;

fn read_u16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn read_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn read_u64(b: &[u8], o: usize) -> u64 {
    let mut v = [0u8; 8];
    v.copy_from_slice(&b[o..o + 8]);
    u64::from_le_bytes(v)
}

/// 在内存里的 ELF 镜像中按名字找导出符号，返回"相对该镜像基址"的偏移
fn dynsym_lookup(img: &[u8], want: &[u8]) -> Option<u64> {
    if img.len() < 64 || &img[0..4] != b"\x7fELF" || img[4] != 2 {
        return None;
    }
    let shoff = read_u64(img, 0x28) as usize;
    let shent = read_u16(img, 0x3A) as usize;
    let shnum = read_u16(img, 0x3C) as usize;
    if shoff == 0 || shent < 64 || shnum == 0 || shoff + shnum * shent > img.len() {
        return None;
    }
    for i in 0..shnum {
        let sh = shoff + i * shent;
        if read_u32(img, sh + 4) != SHT_DYNSYM {
            continue;
        }
        let sym_off = read_u64(img, sh + 0x18) as usize;
        let sym_size = read_u64(img, sh + 0x20) as usize;
        let entsize = read_u64(img, sh + 0x38) as usize;
        if entsize < 24 || sym_off + sym_size > img.len() {
            return None;
        }
        // sh_link 指向 .dynstr
        let link = read_u32(img, sh + 0x28) as usize;
        if link >= shnum {
            return None;
        }
        let str_sh = shoff + link * shent;
        let str_off = read_u64(img, str_sh + 0x18) as usize;
        let str_size = read_u64(img, str_sh + 0x20) as usize;
        if str_off + str_size > img.len() {
            return None;
        }
        let n = sym_size / entsize;
        for k in 0..n {
            let sym = sym_off + k * entsize;
            let name_off = read_u32(img, sym) as usize;
            if name_off >= str_size {
                continue;
            }
            let name = &img[str_off + name_off..str_off + str_size];
            let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            if &name[..end] == want {
                return Some(read_u64(img, sym + 8));
            }
        }
        return None;
    }
    None
}

pub fn run() -> ! {
    write(b"dyn: dlopen hello.so\n");
    let mut name = [0u8; 16];
    name[..8].copy_from_slice(b"hello.so");
    let r = unsafe { sys3(SYS_DL_OPEN, name.as_ptr() as u64, 8, 0) } as i64;
    if r <= 0 {
        write(b"dyn: dlopen failed\n");
        unsafe { sys3(SYS_EXIT, 1, 0, 0) };
        loop {}
    }
    write(b"dyn: so base loaded\n");

    // 为了 dlsym，把同一个文件再读进来解析节表（内核只负责映射）
    static mut IMG: [u8; 32768] = [0; 32768];
    let img = unsafe { &mut *core::ptr::addr_of_mut!(IMG) };
    let n = unsafe {
        sys4(
            SYS_FS_READ,
            b"hello.so".as_ptr() as u64,
            8,
            img.as_mut_ptr() as u64,
            img.len() as u64,
        )
    };
    if (n as i64) <= 0 {
        write(b"dyn: read hello.so failed\n");
        unsafe { sys3(SYS_EXIT, 1, 0, 0) };
        loop {}
    }
    let img = &img[..n as usize];

    let sym_add = match dynsym_lookup(img, b"hello_add") {
        Some(v) => v,
        None => {
            write(b"dyn: dlsym hello_add failed\n");
            unsafe { sys3(SYS_EXIT, 1, 0, 0) };
            loop {}
        }
    };
    let sym_mul = dynsym_lookup(img, b"hello_mul").unwrap_or(0);
    let base = r as u64;

    unsafe {
        let f: extern "C" fn(i32, i32) -> i32 =
            core::mem::transmute(base + sym_add);
        let g: extern "C" fn(i32, i32) -> i32 =
            core::mem::transmute(base + sym_mul);
        let a = f(2, 3);
        let m = g(6, 7);
        let mut buf = [0u8; 64];
        let mut k = 0;
        for ch in b"dyn: hello_add(2,3)=" {
            buf[k] = *ch;
            k += 1;
        }
        buf[k] = b'0' + a as u8;
        k += 1;
        buf[k] = b'\n';
        k += 1;
        write(&buf[..k]);

        let mut buf2 = [0u8; 64];
        let mut k = 0;
        for ch in b"dyn: hello_mul(6,7)=" {
            buf2[k] = *ch;
            k += 1;
        }
        if m >= 10 {
            buf2[k] = b'0' + (m / 10) as u8;
            k += 1;
        }
        buf2[k] = b'0' + (m % 10) as u8;
        k += 1;
        buf2[k] = b'\n';
        k += 1;
        write(&buf2[..k]);
    }
    write(b"dyn: done\n");
    loop {
        unsafe { sys3(SYS_SLEEP, 50, 0, 0) };
    }
}
