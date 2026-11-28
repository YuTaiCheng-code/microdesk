//! 图形计算器：一个纯用户态程序，只用窗口服务的绘图原语（矩形 / 文本槽 / 按钮）。
//!
//! 它不碰帧缓冲，也不做命中测试——按钮由图形服务器绘制和命中，点中后只回一个槽号：
//!   客户端写 dev/wm ： C <id> <w> <h> <标题> | R <id> <slot> <x> <y> <w> <h> <color>
//!                     G <id> <slot> <x> <y> <scale> <color> <文本> | B <id> <slot> <x> <y> <w> <h> <color> <标签>
//!   客户端读 dev/wme ： K <id> <slot> <lx> <ly>   按钮被点
//!                     Y <id> <code>             键盘（只有在窗口活动时才会收到）
//!                     P <id> <lx> <ly> <btn>    鼠标移动（同上）
//!
//! 20 个按钮（4×5），整数/小数四则运算，显示用 2 倍字号。

use crate::sys4;

const SYS_FS_READ: u64 = 14;
const SYS_FS_WRITE: u64 = 15;
const SYS_SLEEP: u64 = 19;

const APP_ID: u32 = 70;
const BW: i32 = 81;
const BH: i32 = 44;
const GAP: i32 = 8;

fn fs_read(name: &[u8], out: &mut [u8]) -> i64 {
    unsafe { sys4(SYS_FS_READ, name.as_ptr() as u64, name.len() as u64, out.as_mut_ptr() as u64, out.len() as u64) as i64 }
}
fn fs_write(name: &[u8], data: &[u8]) -> i64 {
    unsafe { sys4(SYS_FS_WRITE, name.as_ptr() as u64, name.len() as u64, data.as_ptr() as u64, data.len() as u64) as i64 }
}
fn sleep_ms(ms: u64) {
    unsafe {
        sys4(SYS_SLEEP, ms, 0, 0, 0);
    }
}

fn put(dst: &mut [u8], n: &mut usize, s: &[u8]) {
    for &b in s {
        if *n < dst.len() {
            dst[*n] = b;
            *n += 1;
        }
    }
}
fn put_num(dst: &mut [u8], n: &mut usize, mut v: i32) {
    if v < 0 {
        put(dst, n, b"-");
        v = -v;
    }
    let mut tmp = [0u8; 8];
    let mut k = 0usize;
    if v == 0 {
        tmp[0] = b'0';
        k = 1;
    }
    while v > 0 && k < 8 {
        tmp[k] = b'0' + (v % 10) as u8;
        v /= 10;
        k += 1;
    }
    while k > 0 {
        k -= 1;
        put(dst, n, &[tmp[k]]);
    }
}

fn send(dst: &[u8]) {
    let _ = fs_write(b"dev/wm", dst);
}

// ---------------- 状态 ----------------
static mut CUR: [u8; 20] = [0; 20];
static mut CN: usize = 0;
static mut ACC: f64 = 0.0;
static mut HAS_ACC: bool = false;
static mut OP: u8 = 0; // 0 无, 1 +, 2 -, 3 *, 4 /
static mut ERR: bool = false;
static mut JUST_EQ: bool = false;

fn cur_val() -> f64 {
    unsafe {
        let mut v = 0.0f64;
        let mut frac = 0.0f64;
        let mut div = 1.0f64;
        let mut dot = false;
        let mut neg = false;
        let mut i = 0usize;
        if CN > 0 && CUR[0] == b'-' {
            neg = true;
            i = 1;
        }
        while i < CN {
            let b = CUR[i];
            if b == b'.' {
                dot = true;
            } else if b >= b'0' && b <= b'9' {
                let d = (b - b'0') as f64;
                if dot {
                    div *= 10.0;
                    frac += d / div;
                } else {
                    v = v * 10.0 + d;
                }
            }
            i += 1;
        }
        let r = v + frac;
        if neg { -r } else { r }
    }
}

fn set_cur_str(s: &[u8]) {
    unsafe {
        CN = 0;
        for &b in s {
            if CN < 19 {
                CUR[CN] = b;
                CN += 1;
            }
        }
        CUR[CN] = 0;
    }
}

/// f64 -> 文本（最多 4 位小数，去尾零；|v| >= 1e15 用科学计数法的近似）
fn fmt_f(v: f64, out: &mut [u8]) -> usize {
    let mut n = 0usize;
    if v != v {
        put(out, &mut n, b"nan");
        return n;
    }
    let mut x = v;
    if x < 0.0 {
        put(out, &mut n, b"-");
        x = -x;
    }
    if x >= 1e15 {
        put(out, &mut n, b"too big");
        return n;
    }
    let ip = x as i64;
    let mut frac = ((x - ip as f64) * 10000.0 + 0.5) as i64;
    let mut ip2 = ip;
    if frac >= 10000 {
        frac = 0;
        ip2 += 1;
    }
    let mut tmp = [0u8; 20];
    let mut k = 0usize;
    let mut u = ip2 as u64;
    if u == 0 {
        tmp[0] = b'0';
        k = 1;
    }
    while u > 0 && k < 20 {
        tmp[k] = b'0' + (u % 10) as u8;
        u /= 10;
        k += 1;
    }
    while k > 0 {
        k -= 1;
        put(out, &mut n, &[tmp[k]]);
    }
    if frac > 0 {
        put(out, &mut n, b".");
        let mut digits = [b'0'; 4];
        for j in (0..4).rev() {
            digits[j] = b'0' + (frac % 10) as u8;
            frac /= 10;
        }
        let mut end = 4usize;
        while end > 0 && digits[end - 1] == b'0' {
            end -= 1;
        }
        put(out, &mut n, &digits[..end]);
    }
    n
}

fn apply(a: f64, b: f64, op: u8) -> f64 {
    match op {
        1 => a + b,
        2 => a - b,
        3 => a * b,
        4 => {
            if b == 0.0 {
                unsafe { ERR = true };
                0.0
            } else {
                a / b
            }
        }
        _ => b,
    }
}

fn op_char(op: u8) -> u8 {
    match op {
        1 => b'+',
        2 => b'-',
        3 => b'x',
        4 => b'/',
        _ => b' ',
    }
}

// ---------------- 绘制 ----------------
fn send_num(slot: i32, x: i32, y: i32, scale: i32, color: u8, text: &[u8]) {
    let mut b = [0u8; 60];
    let mut n = 0usize;
    put(&mut b, &mut n, b"G ");
    put_num(&mut b, &mut n, APP_ID as i32);
    put(&mut b, &mut n, b" ");
    put_num(&mut b, &mut n, slot);
    put(&mut b, &mut n, b" ");
    put_num(&mut b, &mut n, x);
    put(&mut b, &mut n, b" ");
    put_num(&mut b, &mut n, y);
    put(&mut b, &mut n, b" ");
    put_num(&mut b, &mut n, scale);
    put(&mut b, &mut n, b" ");
    put_num(&mut b, &mut n, color as i32);
    put(&mut b, &mut n, b" ");
    put(&mut b, &mut n, text);
    if n < b.len() {
        b[n] = b'\n';
        n += 1;
    }
    send(&b[..n]);
}

fn refresh() {
    // 主显示：当前输入，否则累计值
    let mut d = [0u8; 24];
    let dn;
    unsafe {
        if ERR {
            let s = b"error";
            dn = s.len();
            d[..dn].copy_from_slice(s);
        } else if CN > 0 {
            dn = CN;
            d[..dn].copy_from_slice(&CUR[..CN]);
        } else {
            let v = if HAS_ACC { ACC } else { 0.0 };
            dn = fmt_f(v, &mut d);
        }
    }
    let dx = (336 - dn as i32 * 16).max(10);
    send_num(0, dx, 14, 2, 15, &d[..dn]);
    // 串口镜像一份，便于自动化断言（不影响显示）
    unsafe {
        let mut b = [0u8; 40];
        let mut m = 0usize;
        put(&mut b, &mut m, b"calc disp=");
        put(&mut b, &mut m, &d[..dn]);
        put(&mut b, &mut m, b"\n");
        let _ = sys4(5, b.as_ptr() as u64, m as u64, 0, 0);
    }

    // 次显示：待定运算符 / 提示
    let mut e = [0u8; 24];
    let en;
    unsafe {
        if ERR {
            en = 0;
        } else if OP != 0 {
            let mut m = 0usize;
            put(&mut e, &mut m, b"acc ");
            let mut tmp = [0u8; 20];
            let tn = fmt_f(ACC, &mut tmp);
            put(&mut e, &mut m, &tmp[..tn]);
            put(&mut e, &mut m, b" ");
            put(&mut e, &mut m, &[op_char(OP)]);
            en = m;
        } else if JUST_EQ {
            let s = b"= done";
            en = s.len();
            e[..en].copy_from_slice(s);
        } else {
            en = 0;
        }
    }
    send_num(1, 12, 50, 1, 8, &e[..en]);
}

fn dbg_num(tag: &[u8], v: i32) {
    let mut b = [0u8; 40];
    let mut n = 0usize;
    put(&mut b, &mut n, tag);
    put_num(&mut b, &mut n, v);
    put(&mut b, &mut n, b"\n");
    let mut d = [0u8; 40];
    let mut m = 0usize;
    put(&mut d, &mut m, b"calc key=");
    put_num(&mut d, &mut m, v);
    put(&mut d, &mut m, b"\n");
    unsafe {
        let _ = sys4(5, d.as_ptr() as u64, m as u64, 0, 0);
    }
}

fn key(slot: usize) {
    dbg_num(b"", slot as i32);
    unsafe {
        if ERR && slot != 0 {
            // 出错后除 C 之外的键先清状态
            ERR = false;
            CN = 0;
            HAS_ACC = false;
            OP = 0;
        }
        let ch = match slot {
            0 => b'C',
            1 => b'<',
            2 => b'%',
            3 => b'/',
            4..=6 => 0,
            _ => 0,
        };
        // 槽位 → 键：0 C,1 <-,2 %,3 /,4..6 7,8,9 由下面表格处理
        let table: [u8; 20] = [
            b'C', b'<', b'%', b'/',
            b'7', b'8', b'9', b'x',
            b'4', b'5', b'6', b'-',
            b'1', b'2', b'3', b'+',
            b'0', b'.', b'=',
            b'#',
        ];
        let k = table[slot.min(19)];
        let _ = ch;
        if k == b'#' {
            return;
        }
        if k == b'C' {
            CN = 0;
            ACC = 0.0;
            HAS_ACC = false;
            OP = 0;
            ERR = false;
            JUST_EQ = false;
        } else if k == b'<' {
            if CN > 0 {
                CN -= 1;
            }
        } else if k == b'.' {
            let mut has = false;
            for i in 0..CN {
                if CUR[i] == b'.' {
                    has = true;
                }
            }
            if !has && CN < 14 {
                if CN == 0 {
                    CUR[0] = b'0';
                    CN = 1;
                }
                CUR[CN] = b'.';
                CN += 1;
            }
            JUST_EQ = false;
        } else if k >= b'0' && k <= b'9' {
            if JUST_EQ {
                CN = 0;
                JUST_EQ = false;
            }
            if CN < 14 {
                CUR[CN] = k;
                CN += 1;
            }
        } else if k == b'%' {
            let v = cur_val();
            if HAS_ACC {
                let nv = ACC * v / 100.0;
                ACC = nv;
            } else {
                let nv = v / 100.0;
                let mut tmp = [0u8; 24];
                let tn = fmt_f(nv, &mut tmp);
                set_cur_str(&tmp[..tn]);
            }
        } else if k == b'=' {
            let v = cur_val();
            let a = if HAS_ACC { ACC } else { 0.0 };
            let r = if HAS_ACC && OP != 0 { apply(a, v, OP) } else { v };
            ACC = r;
            HAS_ACC = true;
            OP = 0;
            let mut tmp = [0u8; 24];
            let tn = fmt_f(r, &mut tmp);
            set_cur_str(&tmp[..tn]);
            JUST_EQ = true;
        } else {
            // 四则运算
            let v = cur_val();
            let op = match k {
                b'+' => 1u8,
                b'-' => 2,
                b'x' => 3,
                _ => 4,
            };
            if HAS_ACC && OP != 0 {
                ACC = apply(ACC, v, OP);
            } else {
                ACC = v;
                HAS_ACC = true;
            }
            OP = op;
            CN = 0;
            JUST_EQ = false;
        }

    }
}

// ---------------- WM 事件 ----------------
static mut RB: [u8; 80] = [0; 80];
static mut RN: usize = 0;

fn poll_keys() {
    let mut buf = [0u8; 128];
    loop {
        let r = fs_read(b"dev/wme", &mut buf);
        if r <= 0 {
            return;
        }
        let n = r as usize;
        let mut i = 0usize;
        // 先把上次残留的行接上
        let mut lb = [0u8; 128];
        let mut ln = 0usize;
        unsafe {
            for j in 0..RN {
                lb[ln] = RB[j];
                ln += 1;
            }
            RN = 0;
        }
        while i < n {
            if buf[i] == b'\n' {
                lb[ln] = 0;
                handle_line(&lb[..ln]);
                ln = 0;
            } else {
                if ln < lb.len() {
                    lb[ln] = buf[i];
                    ln += 1;
                }
            }
            i += 1;
        }
        unsafe {
            if ln > 0 && ln <= 80 {
                RB[..ln].copy_from_slice(&lb[..ln]);
                RN = ln;
            }
        }
    }
}

/// 把键盘 code 映回按钮槽号：图形服务器只发「键」，几何全在本地定义里
fn key_from_code(c: u8) -> i32 {
    match c {
        b'0' => 16,
        b'1' => 12,
        b'2' => 13,
        b'3' => 14,
        b'4' => 8,
        b'5' => 9,
        b'6' => 10,
        b'7' => 4,
        b'8' => 5,
        b'9' => 6,
        b'.' => 17,
        b'=' => 18,
        b'+' => 15,
        b'-' => 11,
        b'*' | b'x' | b'X' => 7,
        b'/' => 3,
        b'%' => 2,
        b'<' => 1,
        b'c' | b'C' => 0,
        10 | 13 => 18, // Enter 当 =
        8 => 1,        // Backspace 当退格
        27 => 0,       // Esc 清零
        _ => -1,
    }
}

fn handle_key_line(l: &[u8]) {
    let mut p = 1usize;
    let mut id: i32 = 0;
    let mut code: i32 = -1;
    let mut k = 0;
    while p < l.len() && k < 2 {
        while p < l.len() && l[p] == b' ' {
            p += 1;
        }
        let mut v: i32 = 0;
        let mut got = false;
        while p < l.len() && l[p] >= b'0' && l[p] <= b'9' {
            v = v * 10 + (l[p] - b'0') as i32;
            p += 1;
            got = true;
        }
        if !got {
            break;
        }
        if k == 0 {
            id = v;
        } else {
            code = v;
        }
        k += 1;
    }
    if id as u32 != APP_ID || code < 0 {
        return;
    }
    let slot = key_from_code(code as u8);
    if slot >= 0 {
        key(slot as usize);
        refresh();
    }
}

fn handle_line(l: &[u8]) {
    if l.is_empty() {
        return;
    }
    if l[0] == b'Q' {
        // 服务端已经回收窗口：客户端自行退出（进程退出后槽位由内核回收）
        unsafe { sys4(4, 0, 0, 0, 0) };
        loop {}
    }
    if l[0] == b'Y' {
        handle_key_line(l);
        return;
    }
    if l[0] != b'K' {
        return;
    }
    let mut p = 1usize;
    let mut id: i32 = 0;
    let mut slot: i32 = -1;
    // 手动解析两个整数
    let mut k = 0;
    while p < l.len() && k < 2 {
        while p < l.len() && l[p] == b' ' {
            p += 1;
        }
        let mut neg = false;
        if p < l.len() && l[p] == b'-' {
            neg = true;
            p += 1;
        }
        let mut v: i32 = 0;
        let mut got = false;
        while p < l.len() && l[p] >= b'0' && l[p] <= b'9' {
            v = v * 10 + (l[p] - b'0') as i32;
            p += 1;
            got = true;
        }
        if !got {
            break;
        }
        if neg {
            v = -v;
        }
        if k == 0 {
            id = v;
        } else {
            slot = v;
        }
        k += 1;
    }
    if id as u32 == APP_ID && slot >= 0 {
        key(slot as usize);
        refresh();
    }
}

// ---------------- 启动 ----------------
fn btn(slot: usize, col: usize, row: usize, w: i32, label: &[u8], color: u8) {
    let mut b = [0u8; 60];
    let mut n = 0usize;
    put(&mut b, &mut n, b"B ");
    put_num(&mut b, &mut n, APP_ID as i32);
    put(&mut b, &mut n, b" ");
    put_num(&mut b, &mut n, slot as i32);
    put(&mut b, &mut n, b" ");
    put_num(&mut b, &mut n, 12 + col as i32 * (BW + GAP));
    put(&mut b, &mut n, b" ");
    put_num(&mut b, &mut n, 78 + row as i32 * (BH + GAP));
    put(&mut b, &mut n, b" ");
    put_num(&mut b, &mut n, w);
    put(&mut b, &mut n, b" ");
    put_num(&mut b, &mut n, BH);
    put(&mut b, &mut n, b" ");
    put_num(&mut b, &mut n, color as i32);
    put(&mut b, &mut n, b" ");
    put(&mut b, &mut n, label);
    if n < b.len() {
        b[n] = b'\n';
        n += 1;
    }
    send(&b[..n]);
}

pub fn app_main() -> ! {
    // 建窗：372×404，标题 calculator
    let mut c = [0u8; 64];
    let mut n = 0usize;
    put(&mut c, &mut n, b"C ");
    put_num(&mut c, &mut n, APP_ID as i32);
    put(&mut c, &mut n, b" 372 404 calculator\n");
    send(&c[..n]);

    // 显示屏面板
    let mut r = [0u8; 64];
    let mut n = 0usize;
    put(&mut r, &mut n, b"R ");
    put_num(&mut r, &mut n, APP_ID as i32);
    put(&mut r, &mut n, b" 0 0 0 348 66 0\n");
    send(&r[..n]);

    // 4×5 按钮
    let mut i = 0usize;
    let labels: [[u8; 4]; 4] = [
        [b'C', b'<', b'%', b'/'],
        [b'7', b'8', b'9', b'x'],
        [b'4', b'5', b'6', b'-'],
        [b'1', b'2', b'3', b'+'],
    ];
    for row in 0..4 {
        for col in 0..4 {
            let key = labels[row][col];
            let color = if row == 0 { 3 } else if col == 3 { 12 } else { 7 };
            btn(i, col, row, BW, &[key], color);
            i += 1;
        }
    }
    // 末行：0（双宽）/ . / =
    btn(16, 0, 4, BW * 2 + GAP, b"0", 7);
    btn(17, 2, 4, BW, b".", 7);
    btn(18, 3, 4, BW, b"=", 11);

    refresh();

    loop {
        poll_keys();
        sleep_ms(20);
    }
}
