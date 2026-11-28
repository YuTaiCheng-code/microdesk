//! Paint：一个真正能画图的画图板。
//!
//! 画布由窗口服务持有（位图后端，560x360），客户端只发"线/矩形/椭圆/填充"这类
//! 少量命令；拖动形状时用服务端快照（Y/U）做实时预览，避免闪烁。

use crate::sys4;

const SYS_FS_READ: u64 = 14;
const SYS_FS_WRITE: u64 = 15;
const SYS_SLEEP: u64 = 19;

const APP_ID: i32 = 80;
const CV_W: i32 = 560;
const CV_H: i32 = 360;
const CV_X: i32 = 12;
const CV_Y: i32 = 40;

const WHITE: u8 = 7;

fn dbg(s: &[u8]) {
    unsafe { sys4(5, s.as_ptr() as u64, s.len() as u64, 0, 0) };
}

fn send(data: &[u8]) -> i64 {
    unsafe {
        sys4(
            SYS_FS_WRITE,
            b"dev/wm".as_ptr() as u64,
            6,
            data.as_ptr() as u64,
            data.len() as u64,
        ) as i64
    }
}

/// 拼一行 "字母 数字..."，末尾补 0 方便求长度
fn cmd_bytes(head: u8, vals: &[i32]) -> [u8; 72] {
    let mut b = [0u8; 72];
    let mut n = 0usize;
    b[n] = head;
    n += 1;
    for &v in vals {
        if n >= 66 {
            break;
        }
        b[n] = b' ';
        n += 1;
        let mut u = if v < 0 { (-v) as u32 } else { v as u32 };
        let mut tmp = [0u8; 10];
        let mut k = 0usize;
        loop {
            tmp[k] = b'0' + (u % 10) as u8;
            k += 1;
            u /= 10;
            if u == 0 {
                break;
            }
        }
        while k > 0 {
            k -= 1;
            if n >= 70 {
                break;
            }
            b[n] = tmp[k];
            n += 1;
        }
    }
    b[n] = b'\n';
    n += 1;
    if n < b.len() {
        b[n] = 0;
    }
    b
}

fn cmd(head: u8, vals: &[i32]) {
    let b = cmd_bytes(head, vals);
    let mut len = 0usize;
    while len < b.len() && b[len] != 0 {
        len += 1;
    }
    let _ = send(&b[..len]);
}

const NT: i32 = 8;
const TOOL_X: i32 = 8;
const TOOL_Y: i32 = 8;
const TOOL_W: i32 = 28;
const TOOL_H: i32 = 26;
const TOOL_GAP: i32 = 4;

const PAL_X: i32 = 268;
const PAL_Y: i32 = 9;
const PAL_S: i32 = 22;
const PAL_GAP: i32 = 3;
const PALETTE: [u8; 10] = [0, 8, 6, 9, 1, 2, 3, 10, 4, 5];

const SIZE_X: i32 = 466;
const SIZE_Y: i32 = 8;

struct St {
    tool: i32,
    color: u8,
    thick: i32,
    drawing: bool,
    x0: i32,
    y0: i32,
    lx: i32,
    ly: i32,
}

static mut ST: St = St {
    tool: 0,
    color: 0,
    thick: 2,
    drawing: false,
    x0: 0,
    y0: 0,
    lx: 0,
    ly: 0,
};

fn tool_rect(i: i32) -> (i32, i32, i32, i32) {
    (TOOL_X + i * (TOOL_W + TOOL_GAP), TOOL_Y, TOOL_W, TOOL_H)
}

fn in_rect(x: i32, y: i32, r: (i32, i32, i32, i32)) -> bool {
    x >= r.0 && y >= r.1 && x < r.0 + r.2 && y < r.1 + r.3
}

fn draw_bar() {
    cmd(b'A', &[APP_ID, 0, 0, CV_W, 44, 12, 0]);
    cmd(b'A', &[APP_ID, 0, 44, CV_W, 2, 0, 0]);

    for i in 0..NT {
        let (x, y, w, h) = tool_rect(i);
        let sel = unsafe { ST.tool } == i;
        cmd(b'A', &[APP_ID, x, y, w, h, if sel { 9 } else { 11 }, 0]);
        let c = 0i32;
        match i {
            0 => {
                cmd(b'L', &[APP_ID, x + 6, y + h - 6, x + w - 6, y + 6, c, 1]);
            }
            1 => {
                cmd(b'L', &[APP_ID, x + 6, y + h - 6, x + w - 6, y + 6, c, 4]);
            }
            2 => {
                cmd(b'A', &[APP_ID, x + 6, y + 6, w - 12, h - 12, WHITE as i32, 0]);
                cmd(b'Q', &[APP_ID, x + 6, y + 6, w - 12, h - 12, c]);
            }
            3 => {
                cmd(b'L', &[APP_ID, x + 6, y + h - 6, x + w - 6, y + 6, c, 1]);
            }
            4 => {
                cmd(b'Q', &[APP_ID, x + 6, y + 6, w - 12, h - 12, c]);
            }
            5 => {
                cmd(b'A', &[APP_ID, x + 6, y + 6, w - 12, h - 12, c, 0]);
            }
            6 => {
                cmd(b'E', &[APP_ID, x + 4, y + 6, w - 8, h - 12, c]);
            }
            _ => {
                cmd(b'L', &[APP_ID, x + 8, y + 8, x + w - 8, y + 8, c, 1]);
                cmd(b'L', &[APP_ID, x + 8, y + 8, x + w / 2, y + h - 6, c, 1]);
                cmd(b'L', &[APP_ID, x + w - 8, y + 8, x + w / 2, y + h - 6, c, 1]);
                cmd(b'D', &[APP_ID, x + w / 2 + 8, y + h - 4, c]);
            }
        }
    }

    for (k, &c) in PALETTE.iter().enumerate() {
        let x = PAL_X + (k as i32) * (PAL_S + PAL_GAP);
        cmd(b'A', &[APP_ID, x, PAL_Y, PAL_S, PAL_S, c as i32, 0]);
        if unsafe { ST.color } == c {
            cmd(b'Q', &[APP_ID, x - 2, PAL_Y - 2, PAL_S + 4, PAL_S + 4, 0]);
        }
    }

    for k in 0..3i32 {
        let x = SIZE_X + k * 18;
        let sel = unsafe { ST.thick } == [1, 3, 6][k as usize];
        cmd(b'A', &[APP_ID, x, SIZE_Y, 16, 26, if sel { 9 } else { 11 }, 0]);
        cmd(b'D', &[APP_ID, x + 8, SIZE_Y + 13, 0]);
        if k > 0 {
            cmd(
                b'A',
                &[APP_ID, x + 7 - k, SIZE_Y + 12 - k, 2 + k * 2, 2 + k * 2, 0, 0],
            );
        }
    }

    // 保存按钮（软盘图标）
    cmd(b'A', &[APP_ID, 520, 8, 24, 26, 11, 0]);
    cmd(b'A', &[APP_ID, 524, 12, 16, 12, 0, 0]);
    cmd(b'A', &[APP_ID, 526, 14, 12, 5, 11, 0]);
    cmd(b'A', &[APP_ID, 526, 20, 12, 3, 9, 0]);
    cmd(b'A', &[APP_ID, 524, 26, 16, 4, 11, 0]);
    // 清屏按钮
    cmd(b'A', &[APP_ID, 548, 8, 12, 26, 11, 0]);
    cmd(b'Q', &[APP_ID, 550, 12, 8, 8, 0]);
    cmd(b'L', &[APP_ID, 550, 22, 558, 14, 0, 1]);
    cmd(b'L', &[APP_ID, 550, 14, 558, 22, 0, 1]);
}

fn shape_preview(tool: i32, x0: i32, y0: i32, x1: i32, y1: i32, c: u8, t: i32) {
    match tool {
        3 => cmd(b'L', &[APP_ID, x0, y0, x1, y1, c as i32, t]),
        4 | 5 => {
            let x = x0.min(x1);
            let y = y0.min(y1);
            let w = (x1 - x0).abs().max(2);
            let h = (y1 - y0).abs().max(2);
            if tool == 4 {
                cmd(b'Q', &[APP_ID, x, y, w, h, c as i32]);
            } else {
                cmd(b'A', &[APP_ID, x, y, w, h, c as i32, 0]);
            }
        }
        6 => {
            let x = x0.min(x1);
            let y = y0.min(y1);
            let w = (x1 - x0).abs().max(2);
            let h = (y1 - y0).abs().max(2);
            cmd(b'E', &[APP_ID, x, y, w, h, c as i32]);
        }
        _ => {}
    }
}

fn press(mx: i32, my: i32) {
    unsafe {
        let tx = mx - CV_X;
        let ty = my - CV_Y;
        if ty < 44 {
            for i in 0..NT {
                if in_rect(tx, ty, tool_rect(i)) {
                    ST.tool = i;
                    ST.thick = match i {
                        0 => 1,
                        1 => 3,
                        2 => 10,
                        _ => 1,
                    };
                    let _ = mx;
                    draw_bar();
                    return;
                }
            }
            for (k, &c) in PALETTE.iter().enumerate() {
                let x = PAL_X + (k as i32) * (PAL_S + PAL_GAP);
                if tx >= x && tx < x + PAL_S && ty >= PAL_Y && ty < PAL_Y + PAL_S {
                    ST.color = c;
                    draw_bar();
                    return;
                }
            }
            for k in 0..3i32 {
                let x = SIZE_X + k * 18;
                if tx >= x && tx < x + 16 {
                    ST.thick = [1, 3, 6][k as usize];
                    draw_bar();
                    return;
                }
            }
            if tx >= 520 && tx < 544 && ty >= 8 && ty < 34 {
                send(b"S 80 paint.pnt\n");
                draw_bar();
                return;
            }
            if tx >= 548 && tx < 560 && ty >= 8 && ty < 34 {
                cmd(b'Z', &[APP_ID, WHITE as i32]);
                draw_bar();
            }
            return;
        }
        let cx = tx;
        let cy = ty;
        if cx < 0 || cy < 0 || cx >= CV_W || cy >= CV_H {
            return;
        }
        ST.drawing = true;
        ST.x0 = cx;
        ST.y0 = cy;
        ST.lx = cx;
        ST.ly = cy;
        match ST.tool {
            3 | 4 | 5 | 6 => {
                cmd(b'Y', &[APP_ID]);
                shape_preview(ST.tool, cx, cy, cx, cy, ST.color, ST.thick);
            }
            _ => {
                let c = if ST.tool == 2 { WHITE } else { ST.color };
                cmd(b'D', &[APP_ID, cx, cy, c as i32]);
            }
        }
    }
}

fn drag(mx: i32, my: i32, btn: i32) {
    unsafe {
        if !ST.drawing {
            return;
        }
        if btn == 0 {
            // 拖拽结束也由移动事件告知（服务端不一定发松开）
            release(mx, my);
            return;
        }
        let cx = (mx - CV_X).max(0).min(CV_W - 1);
        let cy = (my - CV_Y).max(0).min(CV_H - 1);
        match ST.tool {
            0 | 1 | 2 => {
                let c = if ST.tool == 2 { WHITE } else { ST.color };
                cmd(b'L', &[APP_ID, ST.lx, ST.ly, cx, cy, c as i32, ST.thick]);
                ST.lx = cx;
                ST.ly = cy;
            }
            3 | 4 | 5 | 6 => {
                cmd(b'U', &[APP_ID]);
                shape_preview(ST.tool, ST.x0, ST.y0, cx, cy, ST.color, ST.thick);
            }
            _ => {}
        }
    }
}

fn release(mx: i32, my: i32) {
    unsafe {
        if !ST.drawing {
            return;
        }
        ST.drawing = false;
        let cx = (mx - CV_X).max(0).min(CV_W - 1);
        let cy = (my - CV_Y).max(0).min(CV_H - 1);
        if ST.tool >= 3 && ST.tool <= 6 {
            cmd(b'U', &[APP_ID]);
            shape_preview(ST.tool, ST.x0, ST.y0, cx, cy, ST.color, ST.thick);
        }
    }
}

fn parse(line: &[u8], vals: &mut [i32; 6]) -> usize {
    let mut nv = 0usize;
    let mut p = 1usize;
    while nv < 6 && p < line.len() {
        while p < line.len() && line[p] == b' ' {
            p += 1;
        }
        let mut neg = false;
        if p < line.len() && line[p] == b'-' {
            neg = true;
            p += 1;
        }
        let mut v = 0i32;
        let mut any = false;
        while p < line.len() && line[p].is_ascii_digit() {
            v = v * 10 + (line[p] - b'0') as i32;
            any = true;
            p += 1;
        }
        if !any {
            break;
        }
        vals[nv] = if neg { -v } else { v };
        nv += 1;
    }
    nv
}

pub fn app_main() -> ! {
    let mut tries = 0;
    loop {
        let r = send(b"C 80 600 452 Paint\n");
        if r > 0 {
            dbg(b"paint: window ok\n");
            break;
        }
        tries += 1;
        if tries == 3 {
            dbg(b"paint: waiting wm\n");
        }
        unsafe { sys4(SYS_SLEEP, 100, 0, 0, 0) };
    }

    cmd(b'K', &[APP_ID, CV_W, CV_H, WHITE as i32]);
    cmd(b'Q', &[APP_ID, 0, 0, CV_W, CV_H, 0]);
    unsafe { ST.color = 0 };
    draw_bar();

    let mut r = [0u8; 512];
    loop {
        let got = unsafe {
            sys4(
                SYS_FS_READ,
                b"dev/wme".as_ptr() as u64,
                7,
                r.as_mut_ptr() as u64,
                r.len() as u64,
            )
        };
        if (got as i64) <= 0 {
            unsafe { sys4(SYS_SLEEP, 30, 0, 0, 0) };
            continue;
        }
        let mut off = 0usize;
        while off < got as usize {
            let mut end = off;
            while end < got as usize && r[end] != b'\n' {
                end += 1;
            }
            let line = &r[off..end];
            off = end + 1;
            if line.is_empty() {
                continue;
            }
            let mut v = [0i32; 6];
            let nv = parse(line, &mut v);
            if line[0] == b'Y' {
                if nv >= 2 && v[0] == APP_ID as i32 && v[1] == 27 {
                    send(b"S 80 paint.pnt\n");
                }
                continue;
            }
            if nv < 4 || v[0] != APP_ID {
                continue;
            }
            let (lx, ly, btn) = (v[1], v[2], v[3]);
            if line[0] == b'M' {
                if btn != 0 {
                    // 新的一次按下：先把上一次没收尾的笔画结束掉
                    if unsafe { ST.drawing } {
                        release(unsafe { ST.lx } + CV_X, unsafe { ST.ly } + CV_Y);
                    }
                    press(lx, ly);
                } else {
                    release(lx, ly);
                }
            } else if line[0] == b'P' {
                drag(lx, ly, btn);
            }
        }
    }
}
