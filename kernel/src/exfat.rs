//! exFAT 驱动：读根目录、按名字读文件（NoFatChain 连续文件与普通簇链）。
//! 写：新建/覆盖文件走高簇连续分配（NoFatChain），改簇位图 + 目录项，不动 FAT 链。

use crate::block::{self, Kind};

#[derive(Clone, Copy)]
pub struct ExFat {
    pub kind: Kind,
    bps: u32,
    spc: u32,
    fat_off: u32,
    fat_len: u32,
    heap_off: u32,
    nclus: u32,
    root_clus: u32,
}

fn rd16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn rd32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn rd64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes([
        b[o], b[o + 1], b[o + 2], b[o + 3], b[o + 4], b[o + 5], b[o + 6], b[o + 7],
    ])
}

static mut BMBUF: [u8; 8192] = [0; 8192];

impl ExFat {
    pub fn probe(kind: Kind) -> Option<ExFat> {
        let mut sb = [0u8; 512];
        if !block::read(kind, 0, 1, &mut sb) {
            return None;
        }
        if &sb[3..11] != b"EXFAT   " {
            return None;
        }
        let bps = 1u32 << sb[108];
        let spc = 1u32 << sb[109];
        let fat_off = rd32(&sb, 80);
        let fat_len = rd32(&sb, 84);
        let heap_off = rd32(&sb, 88);
        let nclus = rd32(&sb, 92);
        let root_clus = rd32(&sb, 96);
        if bps != 512 || spc == 0 || root_clus < 2 {
            return None;
        }
        Some(ExFat {
            kind,
            bps,
            spc,
            fat_off,
            fat_len,
            heap_off,
            nclus,
            root_clus,
        })
    }

    pub fn label(&self) -> &'static str {
        "exfat"
    }

    fn clus_lba(&self, c: u32) -> u64 {
        self.heap_off as u64 + (c as u64 - 2) * self.spc as u64
    }

    fn next(&self, c: u32) -> u32 {
        let off = c as u64 * 4;
        let sec = self.fat_off as u64 + off / 512;
        let mut b = [0u8; 512];
        if !block::read(self.kind, sec, 1, &mut b) {
            return 0xFFFF_FFFF;
        }
        rd32(&b, (off % 512) as usize)
    }

    fn read_clus(&self, c: u32, out: &mut [u8]) -> bool {
        let bytes = self.spc as usize * self.bps as usize;
        let n = bytes.min(out.len());
        block::read(self.kind, self.clus_lba(c), (n / 512) as u32, &mut out[..n])
    }

    /// 遍历根目录的 32 字节项，回调收到 (类型, 项)
    fn each_root(&self, mut f: impl FnMut(u8, &[u8; 32])) {
        let mut buf = [0u8; 4096];
        let mut clu = self.root_clus;
        let mut guard = 0;
        let bytes = (self.spc as usize * 512).min(4096);
        while clu >= 2 && clu < self.nclus + 2 && guard < self.nclus {
            if !self.read_clus(clu, &mut buf) {
                return;
            }
            for e in buf[..bytes].chunks(32) {
                let a: &[u8; 32] = e.try_into().unwrap();
                if a[0] == 0 {
                    return;
                }
                f(a[0], a);
            }
            clu = self.next(clu);
            guard += 1;
        }
    }

    pub fn count(&self) -> u32 {
        let mut n = 0;
        self.each_root(|t, _| {
            if t == 0x85 {
                n += 1;
            }
        });
        n
    }

    /// 按第 want 个文件返回名字和大小
    pub fn list(&self, want: usize, out_name: &mut [u8; 64], out_size: &mut u32) -> bool {
        let mut idx = 0usize;
        let mut got = false;
        let mut cur_name = [0u8; 64];
        let mut cur_len = 0usize;
        let mut cur_size = 0u32;
        let mut stage = 0u8; // 0=none 1=file 2=stream 3=name
        self.each_root(|t, e| {
            match t {
                0x85 => {
                    stage = 1;
                    cur_len = 0;
                    cur_size = 0;
                }
                0xC0 if stage == 1 => {
                    stage = 2;
                    cur_size = rd64(e, 20).min(u32::MAX as u64) as u32;
                    let nl = e[3] as usize;
                    let _ = nl;
                }
                0xC1 if stage == 2 => {
                    // 名字是 UTF-16LE，这里只取 ASCII 部分
                    for w in 0..15 {
                        let lo = e[2 + w * 2];
                        if lo == 0 {
                            break;
                        }
                        if cur_len < 64 {
                            cur_name[cur_len] = if lo < 0x80 { lo } else { b'?' };
                            cur_len += 1;
                        }
                    }
                    if idx == want {
                        let n = cur_len.min(64);
                        for i in 0..64 {
                            out_name[i] = if i < n { cur_name[i] } else { 0 };
                        }
                        *out_size = cur_size;
                        got = true;
                        return;
                    }
                    idx += 1;
                    stage = 0;
                }
                _ => {}
            }
        });
        got
    }

    fn find(&self, name: &[u8]) -> Option<(u32, u64, bool)> {
        let mut match_name = false;
        let mut first = 0u32;
        let mut size = 0u64;
        let mut nf = false;
        let mut res = None;
        let mut cur = [0u8; 64];
        let mut cur_len = 0usize;
        self.each_root(|t, e| {
            match t {
                0x85 => {
                    match_name = false;
                }
                0xC0 => {
                    nf = e[1] & 0x02 != 0;
                    first = rd32(e, 20);
                    size = rd64(e, 8).max(rd64(e, 24));
                }
                0xC1 => {
                    for w in 0..15 {
                        let lo = e[2 + w * 2];
                        if lo == 0 {
                            break;
                        }
                        if cur_len < 64 {
                            cur[cur_len] = if lo < 0x80 { lo } else { b'?' };
                            cur_len += 1;
                        }
                    }
                    if cur_len == name.len() && cur[..cur_len].eq_ignore_ascii_case(name) {
                        res = Some((first, size, nf));
                        match_name = true;
                        return;
                    }
                    let _ = match_name;
                    cur_len = 0;
                }
                _ => {}
            }
        });
        res
    }

    pub fn read_file(&self, name: &[u8], out: &mut [u8]) -> i64 {
        let (first, size, nf) = match self.find(name) {
            Some(x) => x,
            None => return -1,
        };
        let want = (size as usize).min(out.len());
        let clus_bytes = self.spc as usize * 512;
        let mut got = 0usize;
        let mut clu = first;
        let mut guard = 0;
        let mut tmp = [0u8; 4096];
        while got < want && clu >= 2 && guard <= self.nclus {
            let take = clus_bytes.min(4096);
            if !self.read_clus(clu, &mut tmp[..take]) {
                break;
            }
            let n = take.min(want - got);
            out[got..got + n].copy_from_slice(&tmp[..n]);
            got += n;
            clu = if nf { clu + 1 } else { self.next(clu) };
            guard += 1;
        }
        got as i64
    }

    pub fn stat(&self, name: &[u8]) -> i64 {
        match self.find(name) {
            Some((_, sz, _)) => sz as i64,
            None => -1,
        }
    }

    /// 簇位图：(首簇, 字节长度)
    fn bmp_info(&self) -> Option<(u32, u64)> {
        let mut info = None;
        self.each_root(|t, e| {
            if t == 0x81 {
                let len = rd64(e, 24).max(rd64(e, 8));
                info = Some((rd32(e, 20), len));
            }
        });
        info
    }

    /// 读簇位图到静态缓冲（要求位图连续存放，mkfs.exfat 默认如此）
    fn bmp_load(&self) -> Option<u64> {
        let (bc, blen) = self.bmp_info()?;
        if blen as usize > 8192 {
            return None;
        }
        let n = blen as usize;
        let mut b = [0u8; 512];
        let mut done = 0usize;
        while done < n {
            let take = (n - done).min(512);
            if !block::read(self.kind, self.clus_lba(bc) + (done / 512) as u64, 1, &mut b) {
                return None;
            }
            unsafe {
                let base = core::ptr::addr_of_mut!(BMBUF) as *mut u8;
                core::ptr::copy_nonoverlapping(b.as_ptr(), base.add(done), take);
            }
            done += take;
        }
        Some(blen)
    }

    fn bmp_flush(&self, blen: u64) {
        let (bc, _) = match self.bmp_info() { Some(x) => x, None => return };
        let n = (blen as usize).min(8192);
        let mut b = [0u8; 512];
        let mut done = 0usize;
        while done < n {
            let take = (n - done).min(512);
            for x in b.iter_mut() { *x = 0; }
            unsafe {
                let base = core::ptr::addr_of!(BMBUF) as *const u8;
                core::ptr::copy_nonoverlapping(base.add(done), b.as_mut_ptr(), take);
            }
            if !block::write(self.kind, self.clus_lba(bc) + (done / 512) as u64, 1, &b) {
                return;
            }
            done += take;
        }
    }

    fn bit_of(byte: u8, bit: usize) -> bool {
        byte & (1u8 << (bit % 8)) != 0
    }

    /// 找 need 个连续空闲簇：一次性读位图、标记、写回
    fn alloc_run(&self, need: u32) -> Option<u32> {
        if need == 0 {
            return Some(0);
        }
        let blen = self.bmp_load()?;
        let buf = unsafe { &mut *core::ptr::addr_of_mut!(BMBUF) };
        let mut run = 0u32;
        let mut start = 0u32;
        for i in 0..self.nclus {
            let byte = (i / 8) as usize;
            if byte >= blen as usize {
                return None;
            }
            let c = i + 2;
            if Self::bit_of(buf[byte], i as usize) {
                run = 0;
                continue;
            }
            if run == 0 {
                start = c;
            }
            run += 1;
            if run == need {
                for k in 0..need {
                    let bit = (start - 2 + k) as usize;
                    buf[bit / 8] |= 1u8 << (bit % 8);
                }
                self.bmp_flush(blen);
                return Some(start);
            }
        }
        None
    }

    fn free_run(&self, first: u32, n: u32) {
        if n == 0 {
            return;
        }
        let blen = match self.bmp_load() { Some(x) => x, None => return };
        let buf = unsafe { &mut *core::ptr::addr_of_mut!(BMBUF) };
        for k in 0..n {
            let c = first + k;
            if c >= 2 && (c as usize) < (blen as usize) * 8 + 2 {
                let bit = (c - 2) as usize;
                if bit / 8 < blen as usize {
                    buf[bit / 8] &= !(1u8 << (bit % 8));
                }
            }
        }
        self.bmp_flush(blen);
    }

    fn write_data(&self, first: u32, data: &[u8]) -> bool {
        let cb = self.spc as usize * 512;
        let need = (data.len() + cb - 1) / cb;
        let mut buf = [0u8; 4096];
        for i in 0..need {
            for x in buf.iter_mut() {
                *x = 0;
            }
            let lo = i * cb;
            let hi = ((i + 1) * cb).min(data.len());
            let n = hi - lo;
            if n > 4096 || cb > 4096 {
                return false;
            }
            buf[..n].copy_from_slice(&data[lo..hi]);
            let sectors = (cb / 512) as u32;
            if !block::write(self.kind, self.clus_lba(first + i as u32), sectors, &buf[..cb]) {
                return false;
            }
        }
        true
    }

    /// 定位文件目录项：返回 (目录项所在簇, 项下标, 起始簇, 大小, NoFatChain)
    #[allow(clippy::type_complexity)]
    fn find_ent(&self, name: &[u8]) -> Option<(u32, usize, u32, u64, bool)> {
        let mut pos_clus = self.root_clus;
        let mut pos_idx = 0usize;
        let mut guard = 0;
        let cb = (self.spc as usize * 512).min(4096);
        let mut buf = [0u8; 4096];
        let mut set_pos: Option<(u32, usize)> = None;
        let mut first = 0u32;
        let mut size = 0u64;
        let mut nf = false;
        while pos_clus >= 2 && pos_clus < self.nclus + 2 && guard < self.nclus {
            if !self.read_clus(pos_clus, &mut buf) {
                return None;
            }
            for i in 0..cb / 32 {
                let e = &buf[i * 32..i * 32 + 32];
                match e[0] {
                    0 => return None,
                    0x85 => { set_pos = Some((pos_clus, i)); }
                    0xC0 => {
                        nf = e[1] & 0x02 != 0;
                        first = rd32(e, 20);
                        size = rd64(e, 24).max(rd64(e, 8));
                    }
                    0xC1 => {
                        let mut nm = [0u8; 64];
                        let mut nl = 0usize;
                        for w in 0..15 {
                            let lo = e[2 + w * 2];
                            if lo == 0 { break; }
                            if nl < 64 { nm[nl] = if lo < 0x80 { lo } else { b'?' }; nl += 1; }
                        }
                        if nl == name.len() && nm[..nl].eq_ignore_ascii_case(name) {
                            let (c, idx) = set_pos?;
                            return Some((c, idx, first, size, nf));
                        }
                    }
                    _ => {}
                }
            }
            pos_clus = self.next(pos_clus);
            pos_idx += cb / 32;
            guard += 1;
        }
        let _ = pos_idx;
        None
    }

    /// 在根目录里找 count 个连续空槽
    fn find_slots(&self, count: usize) -> Option<(u32, usize)> {
        let mut pos_clus = self.root_clus;
        let mut guard = 0;
        let cb = (self.spc as usize * 512).min(4096);
        let mut buf = [0u8; 4096];
        let n = cb / 32;
        while pos_clus >= 2 && pos_clus < self.nclus + 2 && guard < self.nclus {
            if !self.read_clus(pos_clus, &mut buf) {
                return None;
            }
            let mut run = 0usize;
            let mut start = 0usize;
            for i in 0..n {
                let t = buf[i * 32];
                let free = t == 0 || (t & 0x80) == 0; // 0x00 终止或已删除项
                if free {
                    if run == 0 { start = i; }
                    run += 1;
                    if run == count { return Some((pos_clus, start)); }
                } else {
                    run = 0;
                }
            }
            pos_clus = self.next(pos_clus);
            guard += 1;
        }
        None
    }

    fn set_checksum(entries: &[[u8; 32]], count: usize) -> u16 {
        let mut sum = 0u16;
        for i in 0..count {
            for (b, &v) in entries[i].iter().enumerate() {
                if b == 2 || b == 3 {
                    continue; // 仅 0x85 的 SetChecksum 字段置 0 参与计算（规范做法）
                }
                sum = (sum << 1) | (sum >> 15);
                sum = sum.wrapping_add(v as u16);
            }
        }
        sum
    }

    fn build_set(name: &[u8], first: u32, size: u64, nf: bool) -> [[u8; 32]; 3] {
        let mut set = [[0u8; 32]; 3];
        set[0][0] = 0x85;
        set[0][1] = 0x02; // 2 个次级项
        set[0][4..6].copy_from_slice(&0x20u16.to_le_bytes()); // Archive 属性
        set[1][0] = 0xC0;
        set[1][1] = if nf { 0x02 } else { 0x00 }; // NoFatChain
        set[1][3] = name.len() as u8;
        set[1][8..16].copy_from_slice(&size.to_le_bytes()); // ValidDataLength
        set[1][20..24].copy_from_slice(&(first & 0xFFFF_FFFF).to_le_bytes());
        // DataLength
        let dl = if nf { size } else { size };
        set[1][24..32].copy_from_slice(&dl.to_le_bytes());
        // NameHash：UTF-16 大写名字逐字节 ror1 累加
        let mut hash = 0u16;
        for &c in name.iter().take(15) {
            let up = if c >= b'a' && c <= b'z' { c - 32 } else { c };
            for b in [up, 0u8] {
                hash = (hash >> 1) | (hash << 15);
                hash = hash.wrapping_add(b as u16);
            }
        }
        set[1][4..6].copy_from_slice(&hash.to_le_bytes());
        set[2][0] = 0xC1;
        for (i, &c) in name.iter().take(15).enumerate() {
            set[2][2 + i * 2] = c;
        }
        let ck = Self::set_checksum(&set, 3);
        set[0][2..4].copy_from_slice(&ck.to_le_bytes());
        set
    }

    fn put_set(&self, clus: u32, slot: usize, set: &[[u8; 32]; 3]) -> bool {
        let lba = self.clus_lba(clus) + ((slot * 32) / 512) as u64;
        let mut sec = [0u8; 512];
        let okr = block::read(self.kind, lba, 1, &mut sec);
        if !okr {
            return false;
        }
        let base = (slot * 32) % 512;
        for k in 0..3 {
            let off = base + k * 32;
            sec[off..off + 32].copy_from_slice(&set[k]);
        }
        block::write(self.kind, lba, 1, &sec)
    }

    pub fn write_file(&self, name: &[u8], data: &[u8]) -> i64 {
        if name.is_empty() || name.len() > 15 {
            return -1;
        }
        let cb = (self.spc as usize * 512) as u32;
        let need = ((data.len() as u32 + cb - 1) / cb).max(0);
        let existing = self.find_ent(name);
        let mut types = [0u8; 8];
        let mut ti = 0usize;
        self.each_root(|t, _| { if ti < 8 { types[ti] = t; ti += 1; } });
        let _ = (need, existing.is_some(), self.bmp_info(), self.root_clus, types);
        let first = if need > 0 {
            match self.alloc_run(need) {
                Some(f) => f,
                None => return -1,
            }
        } else {
            0
        };
        if need > 0 && !self.write_data(first, data) {
            self.free_run(first, need);
            return -1;
        }
        match existing {
            Some((c, slot, old, oldsize, oldnf)) => {
                // 释放旧链
                if old >= 2 {
                    let n = if oldnf {
                        ((oldsize as usize + cb as usize - 1) / cb as usize) as u32
                    } else {
                        let mut n = 0u32;
                        let mut x = old;
                        while x >= 2 && x < self.nclus + 2 && n < self.nclus {
                            n += 1;
                            x = self.next(x);
                        }
                        n
                    };
                    self.free_run(old, n);
                }
                // 保留原名字项，重写 0x85/0xC0/0xC1
                let set = Self::build_set(name, first, data.len() as u64, true);
                if !self.put_set(c, slot, &set) {
                    return -1;
                }
            }
            None => {
                let (c, slot) = match self.find_slots(3) {
                    Some(x) => x,
                    None => {
                        if need > 0 { self.free_run(first, need); }
                        return -1;
                    }
                };
                let set = Self::build_set(name, first, data.len() as u64, true);
                if !self.put_set(c, slot, &set) {
                    if need > 0 { self.free_run(first, need); }
                    return -1;
                }
            }
        }
        data.len() as i64
    }

    /// 删除文件：0x85 目录项标 0x05（整组作废），并清簇位图。
    pub fn delete(&self, name: &[u8]) -> i64 {
        let cb = self.spc as usize * self.bps as usize;
        // 位图位置（根目录 0x81 项）
        let mut bmp = (0u32, 0u64);
        self.each_root(|t, e| {
            if t == 0x81 {
                bmp = (rd32(e, 20), rd64(e, 8));
            }
        });
        let mut set: Option<(u32, usize)> = None;
        let mut first = 0u32;
        let mut size = 0u64;
        let mut nf = false;
        let mut nm = [0u8; 64];
        let mut nl = 0usize;
        let mut found = false;
        let mut clu = self.root_clus;
        let mut guard = 0;
        let mut buf = [0u8; 4096];
        while clu >= 2 && clu < self.nclus + 2 && guard < self.nclus && !found {
            let bytes = cb.min(4096);
            if !self.read_clus(clu, &mut buf[..bytes]) {
                return -1;
            }
            let n_ent = bytes / 32;
            for i in 0..n_ent {
                let e = &buf[i * 32..i * 32 + 32];
                if e[0] == 0 {
                    return -1;
                }
                match e[0] {
                    0x85 => { set = Some((clu, i)); nl = 0; }
                    0xC0 => {
                        nf = e[1] & 0x02 != 0;
                        first = rd32(e, 20);
                        size = rd64(e, 8);
                    }
                    0xC1 => {
                        nl = 0;
                        for w in 0..15 {
                            let lo = e[2 + w * 2];
                            if lo == 0 { break; }
                            if nl < 64 { nm[nl] = if lo < 0x80 { lo } else { b'?' }; nl += 1; }
                        }
                        if nl == name.len() && nm[..nl].eq_ignore_ascii_case(name) {
                            found = true;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if found { break; }
            clu = self.next(clu);
            guard += 1;
        }
        if !found {
            return -1;
        }
        let (sc, si) = match set { Some(x) => x, None => return -1 };
        // 找到的目录项位置 = 本次循环的 clu（found 时 clu 是当前簇）
        // 重新定位：删除时按记录的 set 簇切
        let ent_clus = sc;
        let ent_idx = si;
        let lba = self.clus_lba(ent_clus) + ((ent_idx * 32) / 512) as u64;
        let mut sec = [0u8; 512];
        if !block::read(self.kind, lba, 1, &mut sec) {
            return -1;
        }
        let off = (ent_idx * 32) % 512;
        // 整个目录集（0x85 + Secondaries）都要失效，否则残留的 0xC0/0xC1 会被 fsck 判为非法项
        let n_ent = 1 + sec[off + 1] as usize;
        for k in 0..n_ent {
            let o = off + k * 32;
            if o < 512 {
                sec[o] &= 0x7F; // 清 in-use 位 → 0x05/0x40/0x41
            }
        }
        if !block::write(self.kind, lba, 1, &sec) {
            return -1;
        }
        // 归还簇：NoFatChain 按大小推算，否则走 FAT 链
        let cb = self.spc as usize * 512;
        let n_clusters = if nf {
            ((size as usize + cb - 1) / cb) as u32
        } else {
            let mut n = 0u32;
            let mut c = first;
            while c >= 2 && c < self.nclus + 2 && n < self.nclus {
                n += 1;
                c = self.next(c);
            }
            n
        };
        self.free_run(first, n_clusters);
        0
    }
}
