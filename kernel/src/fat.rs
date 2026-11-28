//! FAT16 / FAT32 驱动（读写根目录，够文件管理器用）。
//! 只支持 8.3 短名，不做 LFN；写入时按 8.3 规则生成短名。

use crate::block::{self, Kind};

#[derive(Clone, Copy)]
pub struct Fat {
    pub kind: Kind,
    pub fat32: bool,
    spc: u32,
    rsvd: u32,
    nfats: u32,
    root_ent: u32,
    pub total_sec: u64,
    fat_sz: u32,
    root_clus: u32,
    fat_start: u64,
    root_start: u64,
    data_start: u64,
    pub nclus: u32,
}

fn rd16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn rd32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

impl Fat {
    /// 探 BPB；kind 指定底层块设备
    pub fn probe(kind: Kind) -> Option<Fat> {
        let mut sb = [0u8; 512];
        if !block::read(kind, 0, 1, &mut sb) {
            return None;
        }
        if &sb[510..512] != [0x55, 0xAA] {
            return None;
        }
        let bps = rd16(&sb, 11);
        if bps != 512 {
            return None;
        }
        let spc = sb[13] as u32;
        let rsvd = rd16(&sb, 14) as u32;
        let nfats = sb[16] as u32;
        let root_ent = rd16(&sb, 17) as u32;
        let ts16 = rd16(&sb, 19) as u32;
        let fat_sz16 = rd16(&sb, 22) as u32;
        let ts32 = rd32(&sb, 32);
        let fat_sz32 = rd32(&sb, 36);
        let root_clus = rd32(&sb, 44);
        if spc == 0 || nfats == 0 || rsvd == 0 {
            return None;
        }
        let total_sec = if ts16 != 0 { ts16 as u64 } else { ts32 as u64 };
        let fat32_pre = root_ent == 0;
        let fat_sz = if fat32_pre { fat_sz32 } else { fat_sz16 };
        if total_sec == 0 || fat_sz == 0 {
            return None;
        }
        let fat32 = fat32_pre;
        let root_start = rsvd as u64 + (nfats * fat_sz) as u64;
        let root_secs = ((root_ent as u64 * 32) + 511) / 512;
        let data_start = if fat32 {
            rsvd as u64 + (nfats * fat_sz) as u64
        } else {
            root_start + root_secs
        };
        let nclus = ((total_sec - data_start) / spc as u64) as u32;
        Some(Fat {
            kind,
            fat32,
            spc,
            rsvd,
            nfats,
            root_ent,
            total_sec,
            fat_sz,
            root_clus,
            fat_start: rsvd as u64,
            root_start,
            data_start,
            nclus,
        })
    }

    pub fn label(&self) -> &'static str {
        if self.fat32 {
            "fat32"
        } else if self.nclus < 4085 {
            "fat12"
        } else {
            "fat16"
        }
    }

    fn clus_lba(&self, clu: u32) -> u64 {
        self.data_start + (clu as u64 - 2) * self.spc as u64
    }

    fn fat_read(&self, clu: u32) -> u32 {
        if self.fat32 {
            let off = clu as u64 * 4;
            let sec = self.fat_start + off / 512;
            let mut b = [0u8; 512];
            if !block::read(self.kind, sec, 1, &mut b) {
                return 0x0FFF_FFFF;
            }
            rd32(&b, (off % 512) as usize) & 0x0FFF_FFFF
        } else {
            let off = clu as u64 * 2;
            let sec = self.fat_start + off / 512;
            let mut b = [0u8; 512];
            if !block::read(self.kind, sec, 1, &mut b) {
                return 0xFFFF;
            }
            rd16(&b, (off % 512) as usize) as u32
        }
    }

    fn fat_set(&self, clu: u32, val: u32) -> bool {
        for f in 0..self.nfats {
            if self.fat32 {
                let off = clu as u64 * 4;
                let sec = self.fat_start + f as u64 * self.fat_sz as u64 + off / 512;
                let mut b = [0u8; 512];
                if !block::read(self.kind, sec, 1, &mut b) {
                    return false;
                }
                let i = (off % 512) as usize;
                b[i..i + 4].copy_from_slice(&(val & 0x0FFF_FFFF).to_le_bytes());
                if !block::write(self.kind, sec, 1, &b) {
                    return false;
                }
            } else {
                let off = clu as u64 * 2;
                let sec = self.fat_start + f as u64 * self.fat_sz as u64 + off / 512;
                let mut b = [0u8; 512];
                if !block::read(self.kind, sec, 1, &mut b) {
                    return false;
                }
                let i = (off % 512) as usize;
                b[i..i + 2].copy_from_slice(&(val as u16).to_le_bytes());
                if !block::write(self.kind, sec, 1, &b) {
                    return false;
                }
            }
        }
        true
    }

    fn eoc(&self) -> u32 {
        if self.fat32 { 0x0FFF_FFFF } else { 0xFFFF }
    }

    /// 分配一个空簇并接到 prev 上（prev=0 表示新链头）
    fn alloc_clus(&self, prev: u32) -> Option<u32> {
        // 线性扫太慢（写 256KB 要扫上百万次 FAT），用上次位置做提示
        static mut HINT: u32 = 2;
        let start = unsafe { if HINT < 2 { 2 } else { HINT } };
        let end = self.nclus + 2;
        let mut c = start;
        let mut guard = 0u32;
        while guard < self.nclus {
            if c >= end { c = 2; }
            if self.fat_read(c) == 0 {
                self.fat_set(c, self.eoc());
                if prev != 0 {
                    self.fat_set(prev, c);
                }
                unsafe { HINT = c + 1 };
                return Some(c);
            }
            c += 1;
            guard += 1;
        }
        None
    }

    /// 根目录项迭代：返回 (index, 32 字节项)
    fn root_entries(&self, mut f: impl FnMut(u32, &[u8; 32]) -> bool) -> bool {
        let mut idx = 0u32;
        let mut buf = [0u8; 512];
        if self.fat32 {
            let mut clu = if self.root_clus < 2 { 2 } else { self.root_clus };
            let mut guard = 0;
            while clu >= 2 && clu < self.eoc() && guard < self.nclus {
                let lba = self.clus_lba(clu);
                for s in 0..self.spc as u64 {
                    if !block::read(self.kind, lba + s, 1, &mut buf) {
                        return false;
                    }
                    for e in buf.chunks(32) {
                        let arr: &[u8; 32] = e.try_into().unwrap();
                        if arr[0] == 0 {
                            return true;
                        }
                        if !f(idx, arr) {
                            return true;
                        }
                        idx += 1;
                    }
                }
                clu = self.fat_read(clu);
                guard += 1;
            }
        } else {
            let secs = ((self.root_ent as u64 * 32) + 511) / 512;
            for s in 0..secs {
                if !block::read(self.kind, self.root_start + s, 1, &mut buf) {
                    return false;
                }
                for e in buf.chunks(32) {
                    let arr: &[u8; 32] = e.try_into().unwrap();
                    if arr[0] == 0 {
                        return true;
                    }
                    if !f(idx, arr) {
                        return true;
                    }
                    idx += 1;
                }
            }
        }
        true
    }

    fn short_name(e: &[u8; 32]) -> Option<([u8; 12], u8, u32, u32)> {
        if e[0] == 0xE5 || e[11] == 0x0F || e[11] & 0x08 != 0 {
            return None;
        }
        if e[11] & 0x10 != 0 {
            return None;
        }
        let mut nm = [0u8; 12];
        let mut n = 0;
        for i in 0..8 {
            if e[i] == b' ' {
                break;
            }
            nm[n] = e[i];
            n += 1;
        }
        let mut ext = [0u8; 4];
        let mut en = 0;
        for i in 8..11 {
            if e[i] == b' ' {
                break;
            }
            ext[en] = e[i];
            en += 1;
        }
        if en > 0 {
            nm[n] = b'.';
            n += 1;
            for k in 0..en {
                nm[n] = ext[k];
                n += 1;
            }
        }
        let clu = rd16(e, 26) as u32 | ((rd16(e, 20) as u32) << 16);
        Some((nm, n as u8, clu, rd32(e, 28)))
    }

    pub fn list(&self, want: usize, out_name: &mut [u8; 12], out_size: &mut u32) -> bool {
        let mut found = false;
        let mut i = 0usize;
        self.root_entries(|_, e| {
            if let Some((nm, _, _, sz)) = Self::short_name(e) {
                if i == want {
                    *out_name = nm;
                    *out_size = sz;
                    found = true;
                    return false;
                }
                i += 1;
            }
            true
        });
        found
    }

    pub fn dbg(&self) -> (u64, u64, u32, u32, u32, bool) {
        (self.root_start, self.data_start, self.fat_sz, self.root_ent, self.nclus, self.fat32)
    }

    pub fn count(&self) -> u32 {
        let mut n = 0;
        self.root_entries(|_, e| {
            if Self::short_name(e).is_some() {
                n += 1;
            }
            true
        });
        n
    }

    /// 按名字找根目录项，返回 (目录扇区, 项偏移, 起始簇, 大小)
    fn find(&self, name: &[u8]) -> Option<(u64, usize, u32, u32)> {
        let mut res = None;
        let mut sec_i = 0u64;
        let mut slot = 0usize;
        self.root_entries(|_, e| {
            if let Some((nm, nlen, clu, sz)) = Self::short_name(e) {
                let nlen = nlen as usize;
                if nlen == name.len() && nm[..nlen].eq_ignore_ascii_case(name) {
                    res = Some((sec_i, slot, clu, sz));
                    return false;
                }
            }
            slot += 1;
            if slot == 16 {
                slot = 0;
                sec_i += 1;
            }
            true
        })
        .then_some(())?;
        res
    }

    fn walk(&self, start: u32, n: usize, out: &mut [u8]) -> usize {
        let mut clu = start;
        let mut got = 0usize;
        let cap = self.spc as usize * 512;
        let mut guard = 0;
        while clu >= 2 && clu < self.eoc() && got < n && guard <= self.nclus {
            let mut buf = [0u8; 4096];
            let bytes = cap.min(4096);
            if !block::read(self.kind, self.clus_lba(clu), (bytes / 512) as u32, &mut buf[..bytes]) {
                break;
            }
            let take = bytes.min(n - got);
            out[got..got + take].copy_from_slice(&buf[..take]);
            got += take;
            clu = self.fat_read(clu);
            guard += 1;
        }
        got
    }

    pub fn read_file(&self, name: &[u8], out: &mut [u8]) -> i64 {
        match self.find(name) {
            Some((_, _, clu, sz)) => {
                let want = (sz as usize).min(out.len());
                let got = self.walk(clu, want, out);
                got as i64
            }
            None => -1,
        }
    }

    pub fn stat(&self, name: &[u8]) -> i64 {
        match self.find(name) {
            Some((_, _, _, sz)) => sz as i64,
            None => -1,
        }
    }

    /// 写根目录文件：存在则覆盖（先截断），不存在则新建 8.3 项
    pub fn write_file(&self, name: &[u8], data: &[u8]) -> i64 {
        // 8.3 名
        let mut nm8 = [b' '; 8];
        let mut ext3 = [b' '; 3];
        let mut base_len = 0usize;
        let mut in_ext = false;
        let mut en = 0usize;
        for &c in name {
            let u = c.to_ascii_uppercase();
            if c == b'.' {
                in_ext = true;
                continue;
            }
            if c == 0 || c == b' ' {
                break;
            }
            if in_ext {
                if en < 3 {
                    ext3[en] = u;
                    en += 1;
                }
            } else if base_len < 8 {
                nm8[base_len] = u;
                base_len += 1;
            }
        }
        if base_len == 0 {
            return -1;
        }
        let mut entry = [0u8; 32];
        entry[..8].copy_from_slice(&nm8);
        entry[8..11].copy_from_slice(&ext3);
        entry[11] = 0x20;

        // 簇数
        let cap = self.spc as usize * 512;
        let need = (data.len() + cap - 1) / cap;
        if need == 0 {
            // 空文件：找现有项就地清零大小
            if let Some((sec, off, clu, _)) = self.find(name) {
                let mut b = [0u8; 512];
                if !block::read(self.kind, sec, 1, &mut b) {
                    return -1;
                }
                if clu >= 2 {
                    self.free_chain(clu);
                }
                b[off * 32 + 26..off * 32 + 28].copy_from_slice(&0u16.to_le_bytes());
                b[off * 32 + 20..off * 32 + 22].copy_from_slice(&0u16.to_le_bytes());
                b[off * 32 + 28..off * 32 + 32].copy_from_slice(&0u32.to_le_bytes());
                if !block::write(self.kind, sec, 1, &b) {
                    return -1;
                }
                return 0;
            }
            return self.add_entry(&entry, 0, 0);
        }
        if need > 65535 {
            return -1;
        }
        // 已有文件：先释放旧链
        let existing = self.find(name);
        if let Some((_, _, old, _)) = existing {
            if old >= 2 {
                self.free_chain(old);
            }
        }
        let mut first = 0u32;
        let mut prev = 0u32;
        for i in 0..need {
            match self.alloc_clus(prev) {
                Some(c) => {
                    if first == 0 {
                        first = c;
                    }
                    prev = c;
                }
                None => { return -1; }
            }
            let chunk = &data[i * cap..((i + 1) * cap).min(data.len())];
            let mut buf = [0u8; 4096];
            let bytes = cap.min(4096);
            buf[..chunk.len()].copy_from_slice(chunk);
            if !block::write(self.kind, self.clus_lba(prev), (bytes / 512) as u32, &buf[..bytes]) {
                return -1;
            }
        }
        entry[26..28].copy_from_slice(&(first as u16).to_le_bytes());
        entry[20..22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
        entry[28..32].copy_from_slice(&(data.len() as u32).to_le_bytes());
        self.add_entry(&entry, first, data.len() as u32);
        data.len() as i64
    }

    /// 删除根目录文件：目录项标 0xE5，簇链归还 FAT
    pub fn delete(&self, name: &[u8]) -> i64 {
        let (sec_i, slot, clu, _) = match self.find(name) {
            Some(x) => x,
            None => return -1,
        };
        let mut sec = [0u8; 512];
        let lba = self.root_start + sec_i;
        if !block::read(self.kind, lba, 1, &mut sec) {
            return -1;
        }
        let off = slot * 32;
        if sec[off] == 0x00 {
            return -1;
        }
        sec[off] = 0xE5;
        if !block::write(self.kind, lba, 1, &sec) {
            return -1;
        }
        if !self.fat32 {
            // FAT16 根目录项里的起始簇在 26..28
        }
        self.free_chain(clu);
        0
    }

    fn free_chain(&self, start: u32) {
        let mut clu = start;
        let mut guard = 0;
        while clu >= 2 && clu < self.eoc() && guard < self.nclus {
            let next = self.fat_read(clu);
            self.fat_set(clu, 0);
            clu = next;
            guard += 1;
        }
    }

    fn add_entry(&self, entry: &[u8; 32], _clu: u32, _size: u32) -> i64 {
        // 找空槽：先找同名覆盖，再找 0x00 / 0xE5
        let mut sec_i = 0u64;
        let mut slot = 0usize;
        let mut free: Option<(u64, usize)> = None;
        let mut done = false;
        self.root_entries(|_, e| {
            if e[0] == 0xE5 && free.is_none() {
                free = Some((sec_i, slot));
            }
            if e[0] == 0 {
                if free.is_none() {
                    free = Some((sec_i, slot));
                }
                done = true;
                return false;
            }
            slot += 1;
            if slot == 16 {
                slot = 0;
                sec_i += 1;
            }
            true
        });
        // 同名已在根目录：直接改那一项
        let mut n = [0u8; 12];
        let mut k = 0usize;
        for i in 0..8 {
            if entry[i] == b' ' { break; }
            n[k] = entry[i];
            k += 1;
        }
        if entry[8] != b' ' {
            n[k] = b'.';
            k += 1;
            for i in 8..11 {
                if entry[i] == b' ' { break; }
                n[k] = entry[i];
                k += 1;
            }
        }
        let name = &n[..k];
        if let Some((esec, eoff, _, _)) = self.find(name) {
            let abs = if self.fat32 {
                self.clus_lba(self.root_clus) + esec
            } else {
                self.root_start + esec
            };
            let mut b = [0u8; 512];
            if block::read(self.kind, abs, 1, &mut b) {
                b[eoff * 32..eoff * 32 + 32].copy_from_slice(entry);
                if block::write(self.kind, abs, 1, &b) {
                    return 0;
                }
            }
            return -1;
        }
        let target = free;
        let (sec, off) = match target {
            Some(t) => t,
            None => return -1,
        };
        let sec_abs = if self.fat32 {
            self.clus_lba(self.root_clus) + sec
        } else {
            self.root_start + sec
        };
        let _ = done;
        let mut b = [0u8; 512];
        if !block::read(self.kind, sec_abs, 1, &mut b) {
            return -1;
        }
        b[off * 32..off * 32 + 32].copy_from_slice(entry);
        if !block::write(self.kind, sec_abs, 1, &b) {
            return -1;
        }
        // FAT32 根目录满时要扩簇：这里只支持已有槽位
        0
    }
}

// ---------------------------------------------------------------- 多级目录
// 上面那批函数只认根目录的短名；这里补一层路径解析，让 a/b/c.txt 这种写法成立。
// 目录仍然是 8.3 名（长名未支持），但层级任意深。

#[derive(Clone, Copy)]
pub struct Res {
    pub sec: u64,
    pub off: usize,
    pub clu: u32,
    pub size: u32,
    pub attr: u8,
    pub dir_clu: u32,
    pub in_root: bool,
}

fn name83(name: &[u8]) -> Option<[u8; 11]> {
    let mut nm8 = [b' '; 8];
    let mut ext3 = [b' '; 3];
    let mut base = 0usize;
    let mut en = 0usize;
    let mut in_ext = false;
    for &c in name {
        if c == b'.' {
            in_ext = true;
            continue;
        }
        if c == 0 || c == b' ' {
            break;
        }
        let u = c.to_ascii_uppercase();
        if in_ext {
            if en < 3 { ext3[en] = u; en += 1; }
        } else if base < 8 {
            nm8[base] = u;
            base += 1;
        }
    }
    if base == 0 {
        return None;
    }
    let mut out = [0u8; 11];
    out[..8].copy_from_slice(&nm8);
    out[8..].copy_from_slice(&ext3);
    Some(out)
}

fn entry_name11(e: &[u8; 32]) -> [u8; 11] {
    let mut n = [0u8; 11];
    n.copy_from_slice(&e[..11]);
    n
}

impl Fat {
    /// 遍历目录：根目录走固定区，子目录走簇链。回调 (lba, 项内偏移, 项)
    fn dir_walk(&self, dir_clu: u32, in_root: bool, mut f: impl FnMut(u64, usize, &[u8; 32]) -> bool) -> bool {
        let mut buf = [0u8; 512];
        if in_root || !self.fat32 {
            if in_root {
                let secs = ((self.root_ent as u64 * 32) + 511) / 512;
                for s in 0..secs {
                    let lba = self.root_start + s;
                    if !block::read(self.kind, lba, 1, &mut buf) { return false; }
                    for (i, e) in buf.chunks(32).enumerate() {
                        let arr: &[u8; 32] = e.try_into().unwrap();
                        if arr[0] == 0 { let _ = f(lba, i * 32, arr); return true; }
                        if !f(lba, i * 32, arr) { return true; }
                    }
                }
                return true;
            }
        }
        let mut clu = dir_clu;
        let mut guard = 0;
        while clu >= 2 && clu < self.eoc() && guard < self.nclus {
            let lba = self.clus_lba(clu);
            for s in 0..self.spc as u64 {
                if !block::read(self.kind, lba + s, 1, &mut buf) { return false; }
                for (i, e) in buf.chunks(32).enumerate() {
                    let arr: &[u8; 32] = e.try_into().unwrap();
                    if arr[0] == 0 { let _ = f(lba + s, i * 32, arr); return true; }
                    if !f(lba + s, i * 32, arr) { return true; }
                }
            }
            clu = self.fat_read(clu);
            guard += 1;
        }
        true
    }

    fn find_in(&self, dir_clu: u32, in_root: bool, nm: &[u8; 11]) -> Option<Res> {
        let mut res = None;
        self.dir_walk(dir_clu, in_root, |lba, off, e| {
            if e[0] == 0xE5 || e[11] == 0x0F || e[11] & 0x08 != 0 {
                return true;
            }
            if entry_name11(e) == *nm {
                let clu = rd16(e, 26) as u32 | ((rd16(e, 20) as u32) << 16);
                res = Some(Res { sec: lba, off, clu, size: rd32(e, 28), attr: e[11], dir_clu, in_root });
                return false;
            }
            true
        });
        res
    }

    /// 逐段解析路径；`create` 为真时父目录不存在会自动建
    fn resolve(&self, path: &[u8], create: bool) -> Option<Res> {
        let mut dir_clu = self.root_clus;
        let mut in_root = true;
        let mut comp_start = 0usize;
        let mut i = 0usize;
        while i <= path.len() {
            if i == path.len() || path[i] == b'/' {
                if i > comp_start {
                    let comp = &path[comp_start..i];
                    let nm = name83(comp)?;
                    let is_last = i == path.len();
                    match self.find_in(dir_clu, in_root, &nm) {
                        Some(r) => {
                            if is_last {
                                return Some(r);
                            }
                            if r.attr & 0x10 == 0 {
                                return None; // 中间段不是目录
                            }
                            dir_clu = r.clu;
                            in_root = false;
                        }
                        None => {
                            if !create {
                                return None;
                            }
                            // 建目录（最后一段留给上层决定是文件还是目录）
                            if is_last {
                                return None;
                            }
                            let clu = self.alloc_clus(0)?;
                            let mut e = [0u8; 32];
                            e[..11].copy_from_slice(&nm);
                            e[11] = 0x10;
                            e[26..28].copy_from_slice(&(clu as u16).to_le_bytes());
                            e[20..22].copy_from_slice(&((clu >> 16) as u16).to_le_bytes());
                            self.add_entry_in(dir_clu, in_root, &e, clu, 0)?;
                            dir_clu = clu;
                            in_root = false;
                        }
                    }
                }
                comp_start = i + 1;
            }
            i += 1;
        }
        None
    }

    fn add_entry_in(&self, dir_clu: u32, in_root: bool, entry: &[u8; 32], first: u32, size: u32) -> Option<()> {
        let mut done = false;
        let mut last_free: Option<(u64, usize)> = None;
        self.dir_walk(dir_clu, in_root, |lba, off, e| {
            if e[0] == 0xE5 || e[0] == 0x00 {
                last_free = Some((lba, off));
                return false;
            }
            true
        });
        let (lba, off) = last_free?;
        let mut sec = [0u8; 512];
        if !block::read(self.kind, lba, 1, &mut sec) { return None; }
        sec[off..off + 32].copy_from_slice(entry);
        sec[off + 26..off + 28].copy_from_slice(&(first as u16).to_le_bytes());
        sec[off + 20..off + 22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
        sec[off + 28..off + 32].copy_from_slice(&size.to_le_bytes());
        if !block::write(self.kind, lba, 1, &sec) { return None; }
        done = true;
        if done { Some(()) } else { None }
    }

    pub fn mkdir(&self, path: &[u8]) -> i64 {
        if self.resolve(path, false).is_some() { return -1; }
        let mut dir_clu = self.root_clus;
        let mut in_root = true;
        let mut comp_start = 0usize;
        let mut i = 0usize;
        while i <= path.len() {
            if i == path.len() || path[i] == b'/' {
                if i > comp_start {
                    let nm = match name83(&path[comp_start..i]) { Some(x) => x, None => return -1 };
                    let last = i == path.len();
                    match self.find_in(dir_clu, in_root, &nm) {
                        Some(r) if r.attr & 0x10 != 0 => { dir_clu = r.clu; in_root = false; }
                        Some(_) => return -1,
                        None => {
                            let clu = match self.alloc_clus(0) { Some(c) => c, None => return -1 };
                            let mut e = [0u8; 32];
                            e[..11].copy_from_slice(&nm);
                            e[11] = 0x10;
                            if self.add_entry_in(dir_clu, in_root, &e, clu, 0).is_none() { return -1; }
                            dir_clu = clu;
                            in_root = false;
                        }
                    }
                    if last { return 0; }
                }
                comp_start = i + 1;
            }
            i += 1;
        }
        -1
    }

    pub fn read_path(&self, path: &[u8], out: &mut [u8]) -> i64 {
        match self.resolve(path, false) {
            Some(r) if r.attr & 0x10 == 0 => {
                let want = (r.size as usize).min(out.len());
                self.walk(r.clu, want, out) as i64
            }
            _ => -1,
        }
    }

    pub fn stat_path(&self, path: &[u8]) -> i64 {
        match self.resolve(path, false) {
            Some(r) if r.attr & 0x10 != 0 => -2,
            Some(r) => r.size as i64,
            None => -1,
        }
    }

    pub fn delete_path(&self, path: &[u8]) -> i64 {
        let r = match self.resolve(path, false) { Some(x) => x, None => return -1 };
        if r.attr & 0x10 != 0 {
            return -2; // 目录非空/不删（保持简单）
        }
        let mut sec = [0u8; 512];
        if !block::read(self.kind, r.sec, 1, &mut sec) { return -1; }
        sec[r.off] = 0xE5;
        if !block::write(self.kind, r.sec, 1, &sec) { return -1; }
        self.free_chain(r.clu);
        0
    }

    pub fn list_path(&self, path: &[u8], want: usize, out_name: &mut [u8; 12], out_size: &mut u32, out_dir: &mut bool) -> bool {
        let (dir_clu, in_root) = if path.is_empty() {
            (self.root_clus, true)
        } else {
            match self.resolve(path, false) {
                Some(r) if r.attr & 0x10 != 0 => (r.clu, false),
                _ => return false,
            }
        };
        let mut idx = 0usize;
        let mut found = false;
        self.dir_walk(dir_clu, in_root, |_, _, e| {
            if e[0] == 0xE5 || e[0] == 0 || e[11] == 0x0F || e[11] & 0x08 != 0 {
                return true;
            }
            let mut nm = [0u8; 12];
            let mut n = 0usize;
            for i in 0..8 {
                if e[i] == b' ' { break; }
                nm[n] = e[i]; n += 1;
            }
            let mut ext = [0u8; 4];
            let mut en = 0usize;
            for i in 8..11 {
                if e[i] == b' ' { break; }
                ext[en] = e[i]; en += 1;
            }
            if en > 0 { nm[n] = b'.'; n += 1; for k in 0..en { nm[n] = ext[k]; n += 1; } }
            if n == 0 || n > 12 { return true; }
            if idx == want {
                *out_name = nm;
                *out_size = rd32(e, 28);
                *out_dir = e[11] & 0x10 != 0;
                found = true;
                return false;
            }
            idx += 1;
            true
        });
        found
    }

    pub fn count_path(&self, path: &[u8]) -> u32 {
        let (dir_clu, in_root) = if path.is_empty() {
            (self.root_clus, true)
        } else {
            match self.resolve(path, false) {
                Some(r) if r.attr & 0x10 != 0 => (r.clu, false),
                _ => return 0,
            }
        };
        let mut n = 0u32;
        self.dir_walk(dir_clu, in_root, |_, _, e| {
            if e[0] != 0xE5 && e[0] != 0 && e[11] != 0x0F && e[11] & 0x08 == 0 { n += 1; }
            true
        });
        n
    }
}

impl Fat {
    /// 按路径写文件：父目录必须已存在
    pub fn write_path(&self, path: &[u8], data: &[u8]) -> i64 {
        let mut sl = 0usize;
        for (i, &c) in path.iter().enumerate() {
            if c == b'/' { sl = i + 1; }
        }
        let (parent, name) = path.split_at(sl);
        let nm = match name83(name) { Some(x) => x, None => return -1 };
        let (dir_clu, in_root) = if parent.is_empty() {
            (self.root_clus, true)
        } else {
            let p = &parent[..parent.len() - 1];
            match self.resolve(p, false) {
                Some(r) if r.attr & 0x10 != 0 => (r.clu, false),
                _ => return -1,
            }
        };
        let cap = self.spc as usize * 512;
        let need = (data.len() + cap - 1) / cap;
        if need > 65535 { return -1; }
        if let Some(old) = self.find_in(dir_clu, in_root, &nm) {
            if old.clu >= 2 { self.free_chain(old.clu); }
        }
        let mut first = 0u32;
        let mut prev = 0u32;
        for i in 0..need {
            match self.alloc_clus(prev) {
                Some(c) => { if first == 0 { first = c; } prev = c; }
                None => { return -1; }
            }
            let chunk = &data[i * cap..((i + 1) * cap).min(data.len())];
            let mut buf = [0u8; 4096];
            let bytes = cap.min(4096);
            buf[..chunk.len()].copy_from_slice(chunk);
            if !block::write(self.kind, self.clus_lba(prev), (bytes / 512) as u32, &buf[..bytes]) {
                return -1;
            }
        }
        let mut entry = [0u8; 32];
        entry[..11].copy_from_slice(&nm);
        entry[11] = 0x20;
        if let Some(old) = self.find_in(dir_clu, in_root, &nm) {
            let mut sec = [0u8; 512];
            if !block::read(self.kind, old.sec, 1, &mut sec) { return -1; }
            sec[old.off + 26..old.off + 28].copy_from_slice(&(first as u16).to_le_bytes());
            sec[old.off + 20..old.off + 22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
            sec[old.off + 28..old.off + 32].copy_from_slice(&(data.len() as u32).to_le_bytes());
            if !block::write(self.kind, old.sec, 1, &sec) { return -1; }
        } else if self.add_entry_in(dir_clu, in_root, &entry, first, data.len() as u32).is_none() {
            return -1;
        }
        data.len() as i64
    }
}
