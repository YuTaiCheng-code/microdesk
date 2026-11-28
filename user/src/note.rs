//! Notepad：Windows 记事本风格的单文档编辑器。
//! 白底、菜单栏、文本区、竖直滚动条、状态栏；Esc 保存到打开时指定的路径。

const SYS_FS_WRITE: u64 = 15;
const SYS_FS_READ: u64 = 14;
const SYS_SLEEP: u64 = 19;

const APP_ID: u32 = 90;
const WIN_W: i32 = 560;
const WIN_H: i32 = 360;

// 服务端给应用的内容区是 (窗口宽 - 12, 窗口高 - 44)，坐标原点在内容区左上角
const CW: i32 = WIN_W - 12;
const CH: i32 = WIN_H - 44;
const MENU_H: i32 = 22;
const TEXT_Y: i32 = MENU_H + 4;
const TEXT_H: i32 = CH - MENU_H - 20;
const LINE_H: i32 = 18;
const ROWS: usize = 12;
const COLS: usize = 64;
const TX: i32 = 6;

const C_BLACK: i32 = 0;
const C_WHITE: i32 = 7;
const C_GRAY: i32 = 8;
const C_BLUE: i32 = 1;

static mut BUF: [u8; 2048] = [0; 2048];
static mut LEN: usize = 0;
static mut CUR: usize = 0;
static mut PATH: [u8; 40] = [0; 40];
static mut PNL: usize = 0;
static mut TOP: usize = 0;      // 第一行可见行号
static mut DIRTY: bool = false;
static mut STATUS: [u8; 48] = [0; 48];
static mut STATUSN: usize = 0;

fn sys4(n: u64, a: u64, b: u64, c: u64, d: u64) -> i64 {
    unsafe { crate::sys4(n, a, b, c, d) as i64 }
}
fn send(s: &[u8]) -> i64 {
    sys4(SYS_FS_WRITE, b"dev/wm".as_ptr() as u64, 6, s.as_ptr() as u64, s.len() as u64)
}
fn read_ev(out: &mut [u8]) -> i64 {
    sys4(SYS_FS_READ, b"dev/wme".as_ptr() as u64, 7, out.as_mut_ptr() as u64, out.len() as u64)
}
fn sleep(ms: u64) { sys4(SYS_SLEEP, ms, 0, 0, 0); }
fn fs_write(name: &[u8], data: &[u8]) -> i64 {
    sys4(SYS_FS_WRITE, name.as_ptr() as u64, name.len() as u64, data.as_ptr() as u64, data.len() as u64)
}
fn fs_read(name: &[u8], out: &mut [u8]) -> i64 {
    sys4(SYS_FS_READ, name.as_ptr() as u64, name.len() as u64, out.as_mut_ptr() as u64, out.len() as u64)
}
fn dbg(s: &[u8]) { sys4(5, s.as_ptr() as u64, s.len() as u64, 0, 0); }

fn path() -> &'static [u8] {
    unsafe { if PNL == 0 { b"notes/note.txt" } else { &(&*core::ptr::addr_of!(PATH))[..PNL] } }
}

fn set_path_from_kernel() {
    unsafe {
        let dst = &mut *core::ptr::addr_of_mut!(PATH);
        let n = sys4(62, dst.as_mut_ptr() as u64, 39, 0, 0);
        if n > 0 { PNL = n as usize; }
    }
}

fn set_path_from_argv(argv: u64) {
    if argv == 0 { return; }
    let p = argv as *const u8;
    unsafe {
        let dst = &mut *core::ptr::addr_of_mut!(PATH);
        let mut n = 0usize;
        while n < 39 {
            let c = *p.add(n);
            if c == 0 || c == b' ' || c == b'\n' { break; }
            dst[n] = c; n += 1;
        }
        PNL = n;
    }
}

fn push_num(b: &mut [u8], n: &mut usize, v: i32) {
    let mut u = if v < 0 { (-v) as u32 } else { v as u32 };
    let mut t = [0u8; 6]; let mut k = 0;
    loop { t[k] = b'0' + (u % 10) as u8; k += 1; u /= 10; if u == 0 { break; } }
    while k > 0 { k -= 1; b[*n] = t[k]; *n += 1; }
}

static mut RSLOT: i32 = 0;

/// R：窗口内的实心矩形（服务端按槽保存，每次重绘重新编号）
fn rect(x: i32, y: i32, w: i32, h: i32, c: i32, _filled: bool) {
    let mut b = [0u8; 80]; let mut n = 0;
    let slot = unsafe { RSLOT };
    unsafe { RSLOT = RSLOT + 1 };
    b[n] = b'R'; n += 1;
    for v in [APP_ID as i32, slot, x, y, w, h, c] {
        b[n] = b' '; n += 1;
        push_num(&mut b, &mut n, v);
    }
    b[n] = b'\n'; n += 1;
    let _ = send(&b[..n]);
}

static mut SLOT: i32 = 0;

/// G：按像素坐标画一段文字（服务端为每个窗口维护固定数量的文字槽）
fn text(x: i32, y: i32, col: i32, s: &[u8]) {
    let mut b = [0u8; 96]; let mut n = 0;
    let slot = unsafe { SLOT };
    unsafe { SLOT = (SLOT + 1) % 16 };
    b[n] = b'G'; n += 1;
    for v in [APP_ID as i32, slot, x, y, 1, col] {
        b[n] = b' '; n += 1;
        push_num(&mut b, &mut n, v);
    }
    b[n] = b' '; n += 1;
    for &c in s { if n < 90 { b[n] = c; n += 1; } }
    b[n] = b'\n'; n += 1;
    let _ = send(&b[..n]);
}

fn set_status(s: &[u8]) {
    unsafe {
        let st = &mut *core::ptr::addr_of_mut!(STATUS);
        let n = s.len().min(47);
        st[..n].copy_from_slice(&s[..n]);
        STATUSN = n;
    }
}

fn caret_pos() -> (usize, usize) {
    unsafe {
        let buf = &*core::ptr::addr_of!(BUF);
        let len = LEN;
        let cur = CUR.min(len);
        let (mut r, mut c) = (0usize, 0usize);
        for i in 0..cur {
            if buf[i] == b'\n' { r += 1; c = 0; } else { c += 1; }
        }
        (r, c)
    }
}

fn render() {
    unsafe {
        send(b"X 90\n");
        SLOT = 0;
        RSLOT = 0;
        // 窗口整体：白底（文本区）、浅灰菜单/状态栏
        rect(0, 0, CW, MENU_H, C_GRAY, true);
        rect(0, MENU_H, CW - 24, TEXT_H, C_WHITE, true);
        // 菜单文字
        text(8, 3, C_BLACK, b"File   Edit   Format   View   Help");
        // 滚动条
        rect(CW - 24, MENU_H, 24, TEXT_H, 8, true);
        rect(CW - 22, MENU_H + 2, 20, TEXT_H - 4, 8, false);
        let total = {
            let buf = &*core::ptr::addr_of!(BUF);
            buf[..LEN].iter().filter(|&&c| c == b'\n').count() + 1
        };
        if total > ROWS {
            let track = TEXT_H - 8;
            let thumb = (track * ROWS as i32 / total as i32).max(18);
            let pos = if total > ROWS { track * TOP as i32 / (total - ROWS) as i32 } else { 0 };
            rect(CW - 22, MENU_H + 4 + pos, 20, thumb, 7, true);
        }
        // 正文
        let buf = &*core::ptr::addr_of!(BUF);
        let mut row = 0usize;
        let mut start = 0usize;
        let mut drawn = 0usize;
        let mut srow = 0usize;
        for i in 0..=LEN {
            if i == LEN || buf[i] == b'\n' {
                if srow >= TOP && drawn < ROWS {
                    let seg = &buf[start..i.min(start + COLS)];
                    let mut t = [b' '; 80];
                    let m = seg.len().min(COLS);
                    for k in 0..m { t[k] = seg[k]; }
                    // 去掉行尾空格，避免无谓绘制
                    let mut e = m;
                    while e > 0 && t[e - 1] == b' ' { e -= 1; }
                    text(TX, TEXT_Y + drawn as i32 * LINE_H, C_BLACK, &t[..e]);
                    drawn += 1;
                }
                srow += 1;
                start = i + 1;
                if i == LEN { break; }
            }
        }
        // 状态栏
        rect(0, MENU_H + TEXT_H, CW, CH - MENU_H - TEXT_H, C_GRAY, true);
        let (r, c) = caret_pos();
        let mut st = [0u8; 48]; let mut sn = 0usize;
        for &b in b"Ln " { st[sn] = b; sn += 1; }
        sn += { let mut q = sn; push_num(&mut st, &mut q, (r + 1) as i32); q - sn };
        for &b in b", Col " { st[sn] = b; sn += 1; }
        sn += { let mut q = sn; push_num(&mut st, &mut q, (c + 1) as i32); q - sn };
        if DIRTY { for &b in b"   *" { st[sn] = b; sn += 1; } }
        let sk = &*core::ptr::addr_of!(STATUS);
        if STATUSN > 0 {
            for &b in b"    " { st[sn] = b; sn += 1; }
            for k in 0..STATUSN { if sn < 47 { st[sn] = sk[k]; sn += 1; } }
        }
        text(8, MENU_H + TEXT_H + 3, C_BLACK, &st[..sn]);
        // 光标
        let (cr, cc) = caret_pos();
        if cr >= TOP && cr - TOP < ROWS {
            rect(TX + (cc.min(COLS)) as i32 * 8, TEXT_Y + (cr - TOP) as i32 * LINE_H, 2, LINE_H - 4, C_BLACK, true);
        }
        let _ = row; row = 0; let _ = row;
    }
}

pub fn app_main(argv: u64) -> ! {
    dbg(b"note: enter\n");
    set_path_from_argv(argv);
    set_path_from_kernel();
    let mut tries = 0;
    loop {
        let r = send(b"C 90 560 360 Notepad\n");
        if r > 0 { break; }
        tries += 1;
        sleep(100);
        if tries > 20 { break; }
    }
    unsafe {
        let buf = &mut *core::ptr::addr_of_mut!(BUF);
        let n = fs_read(path(), buf);
        if n > 0 { LEN = n as usize; CUR = LEN; }
        set_status(b"Ready");
    }
    render();
    let mut ev = [0u8; 256];
    loop {
        let got = read_ev(&mut ev);
        if got <= 0 { sleep(30); continue; }
        let mut off = 0usize;
        while off < got as usize {
            let mut end = off;
            while end < got as usize && ev[end] != b'\n' { end += 1; }
            let l = &ev[off..end];
            off = end + 1;
            if l.len() < 3 { continue; }
            let mut v = [0i32; 4];
            let mut nv = 0usize;
            let mut i = 1usize;
            while i < l.len() && nv < 4 {
                while i < l.len() && l[i] == b' ' { i += 1; }
                let mut neg = false;
                if i < l.len() && l[i] == b'-' { neg = true; i += 1; }
                let mut x = 0i32; let mut any = false;
                while i < l.len() && l[i].is_ascii_digit() {
                    x = x * 10 + (l[i] - b'0') as i32; i += 1; any = true;
                }
                if any { v[nv] = if neg { -x } else { x }; nv += 1; }
            }
            if nv < 2 || v[0] != APP_ID as i32 { continue; }
            match l[0] {
                b'Y' => {
                    let code = v[1];
                    let mut need_render = true;
                    unsafe {
                        let buf = &mut *core::ptr::addr_of_mut!(BUF);
                        let len = LEN;
                        match code {
                            32..=126 => if len < 2047 {
                                for j in (CUR..len).rev() { buf[j + 1] = buf[j]; }
                                buf[CUR] = code as u8;
                                LEN += 1; CUR += 1;
                            },
                            10 => if len < 2047 {
                                for j in (CUR..len).rev() { buf[j + 1] = buf[j]; }
                                buf[CUR] = b'\n';
                                LEN += 1; CUR += 1;
                            },
                            8 => if CUR > 0 {
                                for j in CUR..len { buf[j - 1] = buf[j]; }
                                LEN -= 1; CUR -= 1;
                            },
                            27 => {
                                let n = fs_write(path(), &(&*core::ptr::addr_of!(BUF))[..LEN]);
                                if n >= 0 { set_status(b"Saved"); DIRTY = false; } else { set_status(b"Save failed"); }
                            },
                            0x80 => if CUR > 0 { CUR -= 1; },
                            0x81 => if CUR < len { CUR += 1; },
                            _ => { need_render = false; }
                        }
                    }
                    if need_render { render(); }
                }
                b'M' => {}
                _ => {}
            }
        }
    }
}
