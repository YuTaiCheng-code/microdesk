//! 图形桌面：线性帧缓冲上的软件窗口管理器 + 任务栏 + 开始菜单 + 时钟
//! + 终端 shell + 文件系统/磁盘 + NE2000 网卡。
//!
//! 全部跑在 ring3：屏幕是 MAP_DEVICE 映射进来的设备内存，键盘/鼠标/RTC/网卡
//! 都是 I/O 端口能力，键盘中断是 IRQ_WAIT/IRQ_ACK。内核不碰任何像素。

use crate::font::{FONT, FONT_H, FONT_W};
use crate::{sys3, sys4};
use core::sync::atomic::{AtomicBool, Ordering};

// ---------------------------------------------------------------- 系统调用号
const SYS_EXIT: u64 = 4;
const SYS_DEBUG_WRITE: u64 = 5;
const SYS_PORT_IN: u64 = 8;
const SYS_PORT_OUT: u64 = 9;
const SYS_MAP_DEVICE: u64 = 10;
const SYS_IRQ_WAIT: u64 = 11;
const SYS_IRQ_ACK: u64 = 12;
const SYS_FS_LIST: u64 = 13;
const SYS_FS_READ: u64 = 14;
const SYS_FS_WRITE: u64 = 15;
const SYS_FS_STAT: u64 = 16;
const SYS_FS_DELETE: u64 = 17;
const SYS_FB_INFO: u64 = 18;
const SYS_SLEEP: u64 = 19;
const SYS_UPTIME: u64 = 20;
const SYS_FS_VLIST: u64 = 27;
const SYS_NET_SUBMIT: u64 = 33;
const SYS_NET_TAKE: u64 = 34;
const SYS_NET_DONE: u64 = 35;
const SYS_NET_RESULT: u64 = 36;
const APP_PORT: u16 = 40000;
const SYS_FS_VREAD: u64 = 28;
const SYS_FS_VSTAT: u64 = 30;
const SYS_FS_VINFO: u64 = 31;
const SYS_FS_VDELETE: u64 = 32;
const SYS_READ: u64 = 24;
const SYS_OPEN: u64 = 22;

// 能力槽（见 kernel/src/main.rs）
const CAP_KBD: u64 = 0;
const CAP_KBD_IRQ: u64 = 1;
const CAP_PS2: u64 = 2;
const CAP_RTC: u64 = 3;
const CAP_NIC: u64 = 4;
const CAP_FB: u64 = 5;

// ---------------------------------------------------------------- 屏幕布局
const SCR_W: i32 = 800;
const SCR_H: i32 = 600;
const TASKBAR_H: i32 = 40;
const TASKBAR_Y: i32 = SCR_H - TASKBAR_H;

// 现代深色主题
const C_OK: u32 = 0x4ADE80;
const C_WARN: u32 = 0xFBBF24;
const C_ERR: u32 = 0xF87171;

// ---------------------------------------------------------------- 主题（可换肤）
#[derive(Clone, Copy)]
struct Palette {
    bg_top: u32, bg_bot: u32, win: u32, title: u32, title_f: u32,
    border: u32, text: u32, dim: u32, accent: u32, bar: u32, bar_hl: u32, menu: u32,
}
const PALS: [Palette; 4] = [
    Palette { bg_top: 0x0A1020, bg_bot: 0x1A2B48, win: 0x161B24, title: 0x1F2634,
              title_f: 0x2A3346, border: 0x2C3446, text: 0xE6ECF5, dim: 0x8A94A6,
              accent: 0x4C8DFF, bar: 0x0B0E15, bar_hl: 0x1B2231, menu: 0x121722 },
    Palette { bg_top: 0x06202B, bg_bot: 0x0E3B4A, win: 0x0F2027, title: 0x143039,
              title_f: 0x1B414D, border: 0x24515E, text: 0xE0F2F7, dim: 0x7FA6B1,
              accent: 0x22D3EE, bar: 0x081418, bar_hl: 0x123039, menu: 0x0B1B21 },
    Palette { bg_top: 0xE8EEF7, bg_bot: 0xD6E1F0, win: 0xFFFFFF, title: 0xEFF3FA,
              title_f: 0xE2E9F5, border: 0xC2CEDF, text: 0x18222F, dim: 0x5B6B80,
              accent: 0x2563EB, bar: 0xF2F5FB, bar_hl: 0xE4EBF7, menu: 0xFFFFFF },
    Palette { bg_top: 0x0C1B12, bg_bot: 0x1D3A26, win: 0x12201A, title: 0x1A2E23,
              title_f: 0x24402F, border: 0x2E5138, text: 0xE6F5EA, dim: 0x8FB39C,
              accent: 0x34D399, bar: 0x0A1610, bar_hl: 0x183124, menu: 0x0F1D16 },
];
pub static mut THEME: usize = 0;
pub fn pal() -> Palette { unsafe { PALS[THEME % PALS.len()] } }
fn t_bg_top() -> u32 { pal().bg_top }
fn t_bg_bot() -> u32 { pal().bg_bot }
fn t_win() -> u32 { pal().win }
fn t_title() -> u32 { pal().title }
fn t_title_f() -> u32 { pal().title_f }
fn t_border() -> u32 { pal().border }
fn t_text() -> u32 { pal().text }
fn t_dim() -> u32 { pal().dim }
fn t_accent() -> u32 { pal().accent }
fn t_bar() -> u32 { pal().bar }
fn t_bar_hl() -> u32 { pal().bar_hl }
fn t_menu() -> u32 { pal().menu }

// ---------------------------------------------------------------- 全局状态
static mut FB: *mut u32 = core::ptr::null_mut();
static mut PITCH: usize = 800;
static mut SW: i32 = 800;
static mut SH: i32 = 600;
static DRAWN: AtomicBool = AtomicBool::new(false);

static mut CLIP: (i32, i32, i32, i32) = (0, 0, SCR_W, SCR_H);

static mut START_OPEN: bool = false;
static mut DIRTY: bool = true;
static mut MOUSE_X: i32 = SCR_W / 2;
static mut MOUSE_Y: i32 = SCR_H / 2;
static mut MOUSE_BTN: u8 = 0;
static mut MOUSE_PREV: u8 = 0;
static mut MOUSE_OK: bool = false;
static mut DRAG_WIN: i32 = -1;
static mut DRAG_DX: i32 = 0;
static mut DRAG_DY: i32 = 0;
static mut MOUSE_BUF: [u8; 3] = [0; 3];
static mut MOUSE_IDX: usize = 0;

static mut SHIFT: bool = false;
static mut CTRL: bool = false;
static mut CAPS: bool = false;
static mut EXT: bool = false;

// 时钟

// ---------------------------------------------------------------- 文件管理器状态
static mut sys_label: [u8; 10] = [0; 10];
static mut sys_label_n: usize = 0;
static mut FM_VOL: usize = 0;      // 0 = disk0(SFS1)，1.. = 卷
static mut FM_SEL: usize = 0;
static mut FM_OFF: usize = 0;
static mut FM_N: usize = 0;
static mut FM_NAME: [u8; 32] = [0; 32];
static mut FM_NAMELEN: usize = 0;
static mut FM_PRE: [u8; 160] = [0; 160];
static mut FM_PRELEN: usize = 0;
static mut FM_SIZE: i64 = 0;
static mut FM_MSG: [u8; 40] = [0; 40];
static mut FM_MSGLEN: usize = 0;
// ---------------------------------------------------------------- 任务管理器状态
static mut TM_SEL: i32 = -1;
static mut TM_ROWS: usize = 0;
static mut CLOCK: [u8; 8] = *b"00:00:00";
static mut DATE: [u8; 10] = *b"0000-00-00";
static mut LAST_SEC: u8 = 0xFF;

// 窗口
#[derive(Clone, Copy)]
struct Win {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    open: bool,
    title: &'static str,
}

const WIN_COUNT: usize = 4;
const W_TERM: usize = 0;
const W_FILES: usize = 1;
const W_NET: usize = 2;
const W_TASKS: usize = 3;

static mut WINS: [Win; WIN_COUNT] = [
    Win { x: 32, y: 64, w: 496, h: 470, open: true, title: "Terminal" },
    Win { x: 548, y: 64, w: 236, h: 240, open: true, title: "Files" },
    Win { x: 548, y: 312, w: 236, h: 80, open: true, title: "Network" },
    Win { x: 548, y: 400, w: 236, h: 152, open: true, title: "Tasks" },
];
static mut ZORDER: [usize; WIN_COUNT] = [0, 1, 2, 3]; // 末尾 = 最上层
static mut FOCUS: usize = 0;
// 活动窗口：只有活动窗口收到鼠标与键盘。ACTIVE_APP >= 0 时焦点在应用窗口，
// 否则焦点在内建窗口 FOCUS。点击非活动窗口的第一下只用于激活（不投递给内容）。
static mut ACTIVE_APP: i32 = -1;
static mut DRAG_APP: i32 = -1;
static mut MAPX: i32 = -1;
static mut MAPY: i32 = -1;
static mut MOVE_N: u32 = 0;
static mut PTR_N: u32 = 0;
// 光标叠加层：保存光标下方的像素，移动时只擦一小块 + 重画箭头。
// 之前每次鼠标移动都整屏重绘（800x600 MMIO），重绘期间 PS/2 字节会丢，导致指针漂移。
static mut MOUSE_MOVED: bool = false;
static mut CUR_OX: i32 = -1000;
static mut CUR_OY: i32 = -1000;
static mut CUR_BG: [u32; 12 * 18] = [0; 12 * 18];
// 当前悬停的关闭按钮（-1 没有）：变化时要整屏重绘，否则 hover 高亮画不出来
static mut CLOSE_HOV: i32 = -1;

// shell / 虚拟终端（VT100 子集：光标定位、擦除、SGR 颜色）
const SHELL_COLS: usize = 58;
const VT_ROWS: usize = 48;
const VT_COLS: usize = 58;
static mut VT_CH: [[u8; VT_COLS]; VT_ROWS] = [[0; VT_COLS]; VT_ROWS];
static mut VT_AT: [[u8; VT_COLS]; VT_ROWS] = [[0; VT_COLS]; VT_ROWS];
static mut VX: usize = 0;
static mut VY: usize = 0;
static mut VCOL: u8 = 7;
static mut VSTATE: u8 = 0; // 0 普通 / 1 ESC / 2 CSI / 3 OSC
static mut VPARAM: [u16; 4] = [0; 4];
static mut VPLEN: usize = 0;
static mut VSEEN: bool = false;
static mut VSAVE: (usize, usize) = (0, 0);
static mut INPUT: [u8; 96] = [0; 96];
static mut ILEN: usize = 0;

// 网络
static mut NET_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
static mut NET_GW_MAC: [u8; 6] = [0; 6];
static mut NET_NIC: bool = false;
static mut NET_ARP_OK: bool = false;
static mut NET_PING_OK: bool = false;
static mut NET_RX_FRAMES: u32 = 0;
static mut NET_TX_FRAMES: u32 = 0;
static mut NET_STATUS: [u8; 16] = { let mut a = [0u8; 16]; let mut i = 0; while i < 15 { a[i] = b"nic: probing..."[i]; i += 1; } a };
static mut NET_BUF: [u8; 1600] = [0; 1600];

// ---------------------------------------------------------------- 小工具
fn fb() -> *mut u32 {
    unsafe { FB }
}
fn pitch() -> usize {
    unsafe { PITCH }
}

fn serial(s: &[u8]) {
    unsafe {
        sys3(SYS_DEBUG_WRITE, s.as_ptr() as u64, s.len() as u64, 0);
    }
}

fn port_in(slot: u64, port: u64, size: u64) -> u64 {
    unsafe { sys3(SYS_PORT_IN, slot, port, size) }
}
fn port_out(slot: u64, port: u64, size: u64, v: u64) {
    unsafe {
        sys4(SYS_PORT_OUT, slot, port, size, v);
    }
}

fn sleep_ms(ms: u64) {
    unsafe {
        sys3(SYS_SLEEP, ms, 0, 0);
    }
}

fn exit(code: u64) -> ! {
    unsafe {
        sys3(SYS_EXIT, code, 0, 0);
    }
    loop {
        core::hint::spin_loop();
    }
}

// ---------------------------------------------------------------- 绘图原语
fn set_clip(x: i32, y: i32, w: i32, h: i32) {
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(unsafe { SW });
    let y1 = (y + h).min(unsafe { SH });
    unsafe {
        CLIP = (x0, y0, x1, y1);
    }
}

fn reset_clip() {
    unsafe {
        CLIP = (0, 0, SW, SH);
    }
}

fn px(x: i32, y: i32, c: u32) {
    let (x0, y0, x1, y1) = unsafe { CLIP };
    if x < x0 || y < y0 || x >= x1 || y >= y1 {
        return;
    }
    unsafe {
        let p = FB;
        if p.is_null() {
            return;
        }
        core::ptr::write_volatile(p.add((y as usize) * PITCH + x as usize), c);
    }
}

fn fill(x: i32, y: i32, w: i32, h: i32, c: u32) {
    if w <= 0 || h <= 0 {
        return;
    }
    let (cx0, cy0, cx1, cy1) = unsafe { CLIP };
    let x0 = x.max(cx0);
    let x1 = (x + w).min(cx1);
    let y0 = y.max(cy0);
    let y1 = (y + h).min(cy1);
    if x1 <= x0 {
        return;
    }
    for yy in y0..y1 {
        unsafe {
            let p = FB;
            if p.is_null() {
                return;
            }
            let row = p.add((yy as usize) * PITCH);
            for xx in x0..x1 {
                core::ptr::write_volatile(row.add(xx as usize), c);
            }
        }
    }
}

fn vline(x: i32, y: i32, h: i32, c: u32) {
    fill(x, y, 1, h, c);
}
fn hline(x: i32, y: i32, w: i32, c: u32) {
    fill(x, y, w, 1, c);
}

fn corner_inset(dy: i32, r: i32, h: i32) -> i32 {
    let d = if dy < r {
        r - dy
    } else if dy >= h - r {
        r - (h - 1 - dy)
    } else {
        return 0;
    };
    if d <= 0 {
        return 0;
    }
    let rr = r * r - d * d;
    let mut s = 0;
    while (s + 1) * (s + 1) <= rr {
        s += 1;
    }
    r - s
}

fn fill_round(x: i32, y: i32, w: i32, h: i32, r: i32, c: u32) {
    if w <= 0 || h <= 0 {
        return;
    }
    let r = r.min(h / 2).min(w / 2);
    for dy in 0..h {
        let inset = corner_inset(dy, r, h);
        fill(x + inset, y + dy, w - 2 * inset, 1, c);
    }
}

fn circle(cx: i32, cy: i32, r: i32, c: u32) {
    for dy in -r..=r {
        for dx in -r..=r {
            if dx * dx + dy * dy <= r * r {
                px(cx + dx, cy + dy, c);
            }
        }
    }
}

/// Bresenham 直线（也给空心矩形 / 空心三角用）
fn line2(x0: i32, y0: i32, x1: i32, y1: i32, c: u32) {
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    let mut x = x0;
    let mut y = y0;
    loop {
        px(x, y, c);
        if x == x1 && y == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
}

fn tri_fill(x0: i32, y0: i32, x1: i32, y1: i32, x2: i32, y2: i32, c: u32) {
    let miny = y0.min(y1).min(y2);
    let maxy = y0.max(y1).max(y2);
    let minx = x0.min(x1).min(x2);
    let maxx = x0.max(x1).max(x2);
    for y in miny..=maxy {
        for x in minx..=maxx {
            let d0 = (x1 - x0) * (y - y0) - (y1 - y0) * (x - x0);
            let d1 = (x2 - x1) * (y - y1) - (y2 - y1) * (x - x1);
            let d2 = (x0 - x2) * (y - y2) - (y0 - y2) * (x - x2);
            let neg = d0 < 0 || d1 < 0 || d2 < 0;
            let pos = d0 > 0 || d1 > 0 || d2 > 0;
            if !(neg && pos) {
                px(x, y, c);
            }
        }
    }
}

fn draw_shape_viewport(s: &AShape, cx: i32, cy: i32, col: u32) {
    let ax = cx + s.x0;
    let ay = cy + s.y0;
    // 矩形：x1/y1 存的是宽/高；三角：x1/y1、x2/y2 是两个顶点
    let rw = s.x1.max(1);
    let rh = s.y1.max(1);
    match s.kind {
        1 => {
            let x2 = ax + rw;
            let y2 = ay + rh;
            line2(ax, ay, x2, ay, col);
            line2(x2, ay, x2, y2, col);
            line2(x2, y2, ax, y2, col);
            line2(ax, y2, ax, ay, col);
        }
        2 => {
            fill(ax, ay, rw, rh, col);
        }
        3 => {
            let bx = cx + s.x1;
            let by = cy + s.y1;
            let dx_ = cx + s.x2;
            let dy_ = cy + s.y2;
            line2(ax, ay, bx, by, col);
            line2(bx, by, dx_, dy_, col);
            line2(dx_, dy_, ax, ay, col);
        }
        _ => {
            let bx = cx + s.x1;
            let by = cy + s.y1;
            let dx_ = cx + s.x2;
            let dy_ = cy + s.y2;
            tri_fill(ax, ay, bx, by, dx_, dy_, col);
        }
    }
}

/// 8x16 点阵字符，返回下一个 x 坐标
fn text(x: i32, y: i32, s: &[u8], color: u32) -> i32 {
    let mut cx = x;
    for &ch in s {
        draw_char(cx, y, ch, color);
        cx += FONT_W as i32;
    }
    cx
}

fn draw_char(x: i32, y: i32, ch: u8, color: u32) {
    if ch < 32 || ch > 126 {
        return;
    }
    let idx = (ch as usize - 32) * FONT_H;
    for row in 0..FONT_H {
        let bits = FONT[idx + row];
        if bits == 0 {
            continue;
        }
        for col in 0..FONT_W {
            if bits & (0x80 >> col) != 0 {
                px(x + col as i32, y + row as i32, color);
            }
        }
    }
}

fn text_scaled(x: i32, y: i32, ch: u8, color: u32, scale: i32) {
    if ch < 32 || ch > 126 {
        return;
    }
    let idx = (ch as usize - 32) * FONT_H;
    for row in 0..FONT_H {
        let bits = FONT[idx + row];
        for col in 0..FONT_W {
            if bits & (0x80 >> col) != 0 {
                fill(
                    x + col as i32 * scale,
                    y + row as i32 * scale,
                    scale,
                    scale,
                    color,
                );
            }
        }
    }
}

// ---------------------------------------------------------------- 时钟
fn cmos(reg: u8) -> u8 {
    port_out(CAP_RTC, 0x70, 1, reg as u64);
    port_in(CAP_RTC, 0x71, 1) as u8
}

fn bcd(v: u8) -> u8 {
    (v & 0x0F) + ((v >> 4) * 10)
}

fn read_rtc() -> (u8, u8, u8, u8, u8, u8) {
    // 等更新周期结束
    for _ in 0..1000 {
        if cmos(0x0A) & 0x80 == 0 {
            break;
        }
    }
    let sec = bcd(cmos(0x00));
    let min = bcd(cmos(0x02));
    let hour = bcd(cmos(0x04));
    let day = bcd(cmos(0x07));
    let mon = bcd(cmos(0x08));
    let year = bcd(cmos(0x09));
    (year, mon, day, hour, min, sec)
}

/// 时区偏移（小时）：QEMU/PC 的 RTC 走 UTC，界面显示本地时间
const TZ_OFFSET_H: i64 = 8;

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn update_clock() -> bool {
    // RTC 是 UTC（BCD），换算成 UTC+8 本地时间再显示
    let (y2, mo, d, h, mi, s) = read_rtc();
    let utc_secs = days_from_civil(2000 + y2 as i64, mo as i64, d as i64) * 86400
        + (h as i64) * 3600
        + (mi as i64) * 60
        + s as i64;
    let local = utc_secs + TZ_OFFSET_H * 3600;
    let days = local / 86400;
    let rem = local % 86400;
    let (ly, lm, ld) = civil_from_days(days);
    let lh = rem / 3600;
    let lmi = (rem / 60) % 60;
    let ls = rem % 60;

    let mut changed = false;
    unsafe {
        if LAST_SEC != ls as u8 {
            LAST_SEC = ls as u8;
            changed = true;
        }
        CLOCK = [
            b'0' + (lh / 10) as u8, b'0' + (lh % 10) as u8, b':',
            b'0' + (lmi / 10) as u8, b'0' + (lmi % 10) as u8, b':',
            b'0' + (ls / 10) as u8, b'0' + (ls % 10) as u8,
        ];
        DATE = [
            b'2', b'0', b'0' + ((ly / 10) % 10) as u8, b'0' + (ly % 10) as u8, b'-',
            b'0' + (lm / 10) as u8, b'0' + (lm % 10) as u8, b'-',
            b'0' + (ld / 10) as u8, b'0' + (ld % 10) as u8,
        ];
    }
    changed
}

// ---------------------------------------------------------------- 绘制：桌面
fn lerp(a: u32, b: u32, t: u32, n: u32) -> u32 {
    let ch = |x: u32, y: u32| -> u32 {
        let v = x as i32 + ((y as i32 - x as i32) * t as i32) / n as i32;
        (v.clamp(0, 255)) as u32
    };
    (ch((a >> 16) & 0xFF, (b >> 16) & 0xFF) << 16)
        | (ch((a >> 8) & 0xFF, (b >> 8) & 0xFF) << 8)
        | ch(a & 0xFF, b & 0xFF)
}

fn c_y(y: i32) -> u32 {
    let h = unsafe { SH };
    lerp(t_bg_top(), t_bg_bot(), y as u32, (h - 1) as u32)
}

fn draw_wallpaper() {
    reset_clip();
    let h = unsafe { SH };
    for y in 0..h {
        let c = c_y(y);
        fill(0, y, unsafe { SW }, 1, c);
    }
}

fn draw_taskbar() {
    reset_clip();

    fill(0, TASKBAR_Y, unsafe { SW }, TASKBAR_H, t_bar());
    hline(0, TASKBAR_Y, unsafe { SW }, 0x232B3B);

    // 开始按钮
    let sb_open = unsafe { START_OPEN };
    fill_round(
        10,
        TASKBAR_Y + 6,
        54,
        28,
        8,
        if sb_open { 0x2A3550 } else { 0x182031 },
    );
    // 四个小方块组成的 logo
    let lc = t_accent();
    let lx = 22;
    let ly = TASKBAR_Y + 14;
    fill(lx, ly, 7, 7, lc);
    fill(lx + 9, ly, 7, 7, 0x7DD3FC);
    fill(lx, ly + 9, 7, 7, 0x93C5FD);
    fill(lx + 9, ly + 9, 7, 7, lc);

    // 窗口按钮
    let mut bx = 76;
    for i in 0..WIN_COUNT {
        let (open, title) = unsafe { (WINS[i].open, WINS[i].title) };
        if !open {
            continue;
        }
        let focused = unsafe { FOCUS } == i && unsafe { ACTIVE_APP } < 0;
        let bw = 108;
        fill_round(
            bx,
            TASKBAR_Y + 6,
            bw,
            28,
            8,
            if focused { 0x223050 } else { 0x141A26 },
        );
        let tw = title.len() as i32 * FONT_W as i32;
        text(bx + (bw - tw) / 2, TASKBAR_Y + 12, title.as_bytes(), if focused { t_text() } else { t_dim() });
        bx += bw + 8;
    }

    // 时钟
    let (clock, date) = unsafe { (CLOCK, DATE) };
    let cw = 10 * FONT_W as i32;
    let x0 = unsafe { SW } - cw - 16;
    text(x0, TASKBAR_Y + 4, &clock, t_text());
    text(x0, TASKBAR_Y + 22, &date, t_dim());
}

/// 窗口右上角的关闭按钮（16x16 圆角方块 + 斜十字），鼠标悬停时变红。
fn draw_close_btn(wx: i32, wy: i32, ww: i32) {
    let cx = wx + ww - 16;
    let cy = wy + 16;
    unsafe {
        let hov = (MOUSE_X - cx).abs() <= 9 && (MOUSE_Y - cy).abs() <= 9;
        fill_round(cx - 8, cy - 8, 16, 16, 4, if hov { 0xE5484D } else { 0x2A3346 });
        let col = if hov { 0xFFFFFF } else { 0xC3CCDB };
        for i in -3..=3 {
            px(cx + i, cy + i, col);
            px(cx + i, cy - i, col);
        }
    }
}

/// 关闭按钮命中区域（比图标略大一点，方便点）
fn hit_close(x: i32, y: i32, wx: i32, wy: i32, ww: i32) -> bool {
    let cx = wx + ww - 16;
    let cy = wy + 16;
    (x - cx).abs() <= 9 && (y - cy).abs() <= 9
}

fn draw_window(idx: usize, focused: bool) {
    let w = unsafe { WINS[idx] };
    if !w.open {
        return;
    }
    // 阴影
    set_clip(0, 0, unsafe { SW }, TASKBAR_Y);
    fill(w.x + 5, w.y + 6, w.w, w.h, 0x06080D);
    fill_round(w.x, w.y, w.w, w.h, 10, t_win());
    // 标题栏
    set_clip(w.x, w.y, w.w, w.h);
    fill_round(w.x, w.y, w.w, 32, 10, if focused { t_title_f() } else { t_title() });
    fill(w.x, w.y + 22, w.w, 10, if focused { t_title_f() } else { t_title() });
    // 活动窗口：标题栏顶一条强调色，一眼能看出谁在收键盘
    if focused {
        fill_round(w.x + 14, w.y + 3, w.w - 28, 3, 2, 0x3B82F6);
    }
    // 边框
    hline(w.x + 10, w.y + 31, w.w - 20, t_border());
    // 三个小圆点（现代窗口装饰）
    circle(w.x + 14, w.y + 16, 4, 0xFF5F57);
    circle(w.x + 28, w.y + 16, 4, 0xFEBC2E);
    circle(w.x + 42, w.y + 16, 4, 0x28C840);
    // 标题
    text(
        w.x + w.w / 2 - (w.title.len() as i32 * 4),
        w.y + 8,
        w.title.as_bytes(),
        if focused { t_text() } else { t_dim() },
    );

    draw_close_btn(w.x, w.y, w.w);

    // 内容区
    let cx = w.x + 12;
    let cy = w.y + 40;
    let cw = w.w - 24;
    let ch = w.h - 52;
    set_clip(cx, cy, cw, ch);
    match idx {
        W_TERM => draw_terminal(cx, cy, cw, ch),
        W_FILES => draw_filemgr(cx, cy, cw, ch),
        W_TASKS => draw_tasks(cx, cy, cw, ch),
        _ => draw_net(cx, cy, cw, ch),
    }
    reset_clip();
}

fn line_color(kind: u8) -> u32 {
    match kind {
        1 => t_accent(),
        2 => t_dim(),
        3 => C_OK,
        4 => C_ERR,
        5 => C_WARN,
        _ => t_text(),
    }
}

fn draw_terminal(x: i32, y: i32, w: i32, h: i32) {
    let rows = (h / FONT_H as i32) as usize;
    let visible = rows.saturating_sub(1);
    let cy = unsafe { VY };
    let top = if cy >= visible { cy + 1 - visible } else { 0 };
    let mut yy = y;
    for r in 0..visible {
        let row = top + r;
        if row >= VT_ROWS {
            break;
        }
        let lch = unsafe { VT_CH[row] };
        let lat = unsafe { VT_AT[row] };
        let mut c = 0usize;
        while c < VT_COLS {
            if lch[c] == 0 {
                let mut j = c;
                while j < VT_COLS && lch[j] == 0 {
                    j += 1;
                }
                if j == VT_COLS {
                    break;
                }
                c = j;
            }
            let start = c;
            while c < VT_COLS && lch[c] != 0 && lat[c] == lat[start] {
                c += 1;
            }
            let at = if lat[start] == 0 { 7 } else { lat[start] };
            let col = vt_color(at);
            let px = x + (start as i32) * FONT_W as i32;
            if at & 0x20 != 0 {
                fill(px, yy - 1, ((c - start) as i32) * FONT_W as i32, FONT_H as i32, col);
                text(px, yy, &lch[start..c], 0x0010_1418);
            } else {
                text(px, yy, &lch[start..c], col);
            }
        }
        yy += FONT_H as i32;
    }
    // 输入行
    let input = unsafe { INPUT };
    let ilen = unsafe { ILEN };
    let mut cx = text(x, yy, b"sh> ", C_OK);
    for i in 0..ilen {
        draw_char(cx, yy, input[i], t_text());
        cx += FONT_W as i32;
    }
    // 光标
    if unsafe { DRAWN.load(Ordering::Relaxed) } {
        fill(cx, yy + 2, 7, 13, t_accent());
    }
    let _ = w;
}

fn draw_files(x: i32, y: i32, w: i32, h: i32) {
    text(x, y, b"/ (disk0)", t_dim());
    let mut yy = y + 22;
    let mut idx = 0usize;
    loop {
        let mut name = [0u8; 32];
        let r = unsafe { sys3(SYS_FS_LIST, idx as u64, name.as_mut_ptr() as u64, 32) };
        if (r as i64) < 0 {
            break;
        }
        let mut n = 0usize;
        while n < 32 && name[n] != 0 {
            n += 1;
        }
        if r == 0 {
            text(x, yy, b"[dir]", t_dim());
        } else {
            let kb = (r + 1023) / 1024;
            text(x, yy, b"     ", t_dim());
            text(x + 5 * FONT_W as i32, yy, &[b'0' + (kb.min(9)) as u8], t_dim());
            text(x + 6 * FONT_W as i32, yy, b"K", t_dim());
        }
        text(x, yy, &name[..n], t_text());
        yy += FONT_H as i32;
        if yy > y + h - FONT_H as i32 {
            text(x, yy, b"...", t_dim());
            break;
        }
        idx += 1;
    }
    if idx == 0 {
        text(x, y + 22, b"(empty)", t_dim());
    }
    let _ = w;
}


// ---------------------------------------------------------------- 通用小控件
fn draw_scrollbar(x: i32, y: i32, h: i32, total: usize, visible: usize, off: usize) {
    fill_round(x, y, 5, h, 2, t_bar_hl());
    if total <= visible || total == 0 {
        fill_round(x, y, 5, h, 2, t_bar_hl());
        return;
    }
    let th = ((h as usize) * visible / total).max(10) as i32;
    let maxoff = total - visible;
    let ty = y + ((h - th) as usize * off.min(maxoff) / maxoff) as i32;
    fill_round(x, ty, 5, th, 2, t_accent());
}

fn draw_progress(x: i32, y: i32, w: i32, h: i32, pct: u32) {
    fill_round(x, y, w, h, h / 2, t_bar_hl());
    let fw = (w as u32 * pct.min(100) / 100) as i32;
    if fw > 2 {
        fill_round(x, y, fw, h, h / 2, t_accent());
    }
}

fn draw_radio(x: i32, y: i32, on: bool, label: &[u8]) {
    fill_round(x, y + 2, 10, 10, 5, t_border());
    if on {
        fill_round(x + 3, y + 5, 4, 4, 2, t_accent());
    }
    text(x + 16, y, label, if on { t_text() } else { t_dim() });
}

fn str_len(s: &[u8]) -> usize {
    let mut n = 0;
    while n < s.len() && s[n] != 0 { n += 1; }
    n
}

// ---------------------------------------------------------------- 文件管理器
fn load_sys_label() {
    let mut b = [0u8; 64];
    let r = unsafe { sys4(SYS_FS_READ, b"proc/mounts".as_ptr() as u64, 11, b.as_mut_ptr() as u64, 64) };
    if r <= 0 { return; }
    let n = r as usize;
    let mut k = 0usize;
    while k < n && k < 10 && b[k] != b' ' { unsafe { sys_label[k] = b[k]; }; k += 1; }
    unsafe { sys_label_n = k };
}

fn vol_total() -> usize {
    let mut n = 0usize;
    for v in 1..8u64 {
        let mut buf = [0u8; 8];
        let r = unsafe { sys3(SYS_FS_VINFO, v, buf.as_mut_ptr() as u64, 8) };
        if (r as i64) < 0 { break; }
        n = v as usize;
    }
    n
}

fn fm_list(vol: usize, idx: usize, out: &mut [u8; 32]) -> i64 {
    if vol == 0 {
        unsafe { sys3(SYS_FS_LIST, idx as u64, out.as_mut_ptr() as u64, 32) as i64 }
    } else {
        unsafe { sys4(SYS_FS_VLIST, vol as u64, idx as u64, out.as_mut_ptr() as u64, 32) as i64 }
    }
}

fn fm_open(vol: usize, name: &[u8]) -> i64 {
    let mut buf = [0u8; 160];
    let r = if vol == 0 {
        let mut n = [0u8; 8];
        for i in 0..name.len().min(7) { n[i] = name[i]; }
        unsafe { sys4(SYS_FS_READ, n.as_mut_ptr() as u64, name.len() as u64,
                     buf.as_mut_ptr() as u64, 160u64) as i64 }
    } else {
        let packed = ((vol as u64) << 8) | name.len() as u64;
        unsafe { sys4(SYS_FS_VREAD, packed, name.as_ptr() as u64,
                     buf.as_mut_ptr() as u64, 160u64) as i64 }
    };
    unsafe {
        FM_PRELEN = if r > 0 { (r as usize).min(160) } else { 0 };
        for i in 0..160 { FM_PRE[i] = if i < FM_PRELEN { buf[i] } else { 0 }; }
        // 只留第一行
        for i in 0..FM_PRELEN {
            if FM_PRE[i] == b'\n' || FM_PRE[i] == b'\r' { FM_PRELEN = i; break; }
        }
    }
    r
}

fn draw_filemgr(x: i32, y: i32, w: i32, h: i32) {
    let vols = vol_total();
    let lw = 94;
    // 左栏：卷
    text(x, y, b"Volumes", t_dim());
    // 删除按钮（仅对选中的文件）
    let dbx = x + w - 44;
    let dby = y - 2;
    let hov = unsafe { MOUSE_X } >= dbx && unsafe { MOUSE_X } < dbx + 40
        && unsafe { MOUSE_Y } >= dby && unsafe { MOUSE_Y } < dby + 16;
    fill_round(dbx, dby, 40, 16, 5, if hov { 0x7F2A2A } else { t_bar_hl() });
    text(dbx + 8, dby + 2, b"Del", if hov { 0xFFFFFF } else { C_ERR });
    for v in 0..=vols {
        let iy = y + 18 + (v as i32) * 17;
        if iy > y + h - 30 { break; }
        let sel = unsafe { FM_VOL } == v;
        if sel {
            fill_round(x - 2, iy - 2, lw, 17, 4, t_bar_hl());
        }
        let mut label = [0u8; 20];
        if v == 0 {
            let n = unsafe { sys_label_n };
            for (k, b) in b"disk0  ".iter().enumerate() { label[k] = *b; }
            for i in 0..n { label[7 + i] = unsafe { sys_label[i] }; }
            let total = n + 7;
            text(x, iy, &label[..total], if sel { t_text() } else { t_dim() });
        } else {
            let mut info = [0u8; 48];
            let r = unsafe { sys3(SYS_FS_VINFO, v as u64, info.as_mut_ptr() as u64, 48) };
            let n = if r > 0 { (r as usize).min(20) } else { 0 };
            let mut cut = n;
            let mut sp = 0usize;
            for i in 0..n {
                if info[i] == b' ' { sp += 1; if sp == 2 { cut = i; break; } }
            }
            for i in 0..cut { label[i] = info[i]; }
            text(x, iy, &label[..cut], if sel { t_text() } else { t_dim() });
        }
    }
    fill(x + lw + 2, y, 1, h - 24, t_border());

    // 右栏：文件
    let fx = x + lw + 10;
    let fw = w - lw - 18;
    let visible = ((h - 30) / 16).max(1) as usize;
    let mut n = 0usize;
    loop {
        let mut nm = [0u8; 32];
        let r = fm_list(unsafe { FM_VOL }, n, &mut nm);
        if r < 0 { break; }
        n += 1;
        if n > 512 { break; }
    }
    unsafe { FM_N = n };
    let off = unsafe { FM_OFF }.min(n.saturating_sub(visible));
    unsafe { FM_OFF = off };
    let mut i = off;
    let mut yy = y + 18;
    while i < n && i < off + visible {
        let mut nm = [0u8; 32];
        let r = fm_list(unsafe { FM_VOL }, i, &mut nm);
        let sel = unsafe { FM_SEL } == i;
        if sel { fill_round(fx - 2, yy - 2, fw, 15, 3, t_bar_hl()); }
        let nl = str_len(&nm);
        let maxc = ((fw - 26) / 8).max(4) as usize;
        let shown = nl.min(maxc);
        text(fx, yy, &nm[..shown], if sel { t_text() } else { t_accent() });
        if nl > shown { text(fx + (shown as i32) * 8, yy, b"~", t_dim()); }
        let kb = ((r + 1023) / 1024).min(9) as u8;
        text(fx + fw - 22, yy, &[b'0' + kb, b'K'], t_dim());
        yy += 16;
        i += 1;
    }
    if n == 0 { text(fx, y + 18, b"(empty)", t_dim()); }
    if unsafe { FM_NAMELEN } == 0 && n > 0 {
        let mut nm = [0u8; 32];
        let vol = unsafe { FM_VOL };
        let _ = fm_list(vol, 0, &mut nm);
        let nl = str_len(&nm);
        let sz = if vol == 0 {
            unsafe { sys3(SYS_FS_STAT, nm.as_ptr() as u64, nl as u64, 0) as i64 }
        } else {
            let packed = ((vol as u64) << 8) | nl as u64;
            unsafe { sys3(SYS_FS_VSTAT, packed, nm.as_ptr() as u64, 0) as i64 }
        };
        fm_open(vol, &nm[..nl]);
        unsafe {
            FM_SEL = 0; FM_SIZE = sz.max(0); FM_NAMELEN = nl;
            for k in 0..nl { FM_NAME[k] = nm[k]; }
        }
    }
    draw_scrollbar(x + w - 6, y + 16, h - 52, n, visible, off);

    // 状态条：大小 + 首行预览
    let sy = y + h - 22;
    hline(x, sy - 4, w, t_border());
    if unsafe { FM_MSGLEN } > 0 {
        let m = unsafe { FM_MSG };
        let ml = unsafe { FM_MSGLEN };
        text(x, sy, &m[..ml], t_text());
    } else if unsafe { FM_NAMELEN } > 0 {
        let nm = unsafe { FM_NAME };
        let nl = unsafe { FM_NAMELEN };
        text(x, sy, &nm[..nl], t_text());
        let sz = unsafe { FM_SIZE };
        let mut digits = [0u8; 12];
        let mut dn = 0usize;
        let mut v = if sz > 0 { sz as u32 } else { 0 };
        if v == 0 { digits[0] = b'0'; dn = 1; }
        while v > 0 { digits[dn] = b'0' + (v % 10) as u8; v /= 10; dn += 1; }
        while dn > 0 { dn -= 1; draw_char(x + (nl as i32 + 1) * FONT_W as i32, sy, digits[dn], t_dim()); }
    } else {
        text(x, sy, b"click a volume, then a file", t_dim());
    }
}

fn draw_tasks(x: i32, y: i32, w: i32, h: i32) {
    // 进程表（真读 /proc/ps）
    let mut buf = [0u8; 320];
    let r = unsafe { sys4(SYS_FS_READ, b"proc/ps".as_ptr() as u64, 7, buf.as_mut_ptr() as u64, 320) };
    let n = if r > 0 { (r as usize).min(320) } else { 0 };
    let mut rows: usize = 0;
    let mut yy = y;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < n {
        if buf[i] == b'\n' || i + 1 == n {
            let end = if buf[i] == b'\n' { i } else { i + 1 };
            if rows > 0 && yy < y + h - 46 {
                let sel = unsafe { TM_SEL } == rows as i32 - 1;
                if sel { fill_round(x - 2, yy - 2, w - 8, 15, 3, t_bar_hl()); }
                let seg = &buf[start..end];
                text(x, yy, &seg[..seg.len().min(((w - 12) / 8) as usize)], if rows == 1 { t_dim() } else { t_text() });
                yy += 16;
            }
            rows += 1;
            start = end + 1;
        }
        i += 1;
    }
    unsafe { TM_ROWS = rows.saturating_sub(1); }

    // 内存条（真读 /proc/meminfo）
    let mut mb = [0u8; 128];
    let mr = unsafe { sys4(SYS_FS_READ, b"proc/meminfo".as_ptr() as u64, 12, mb.as_mut_ptr() as u64, 128) };
    let mut free_kib = 0u32;
    let mrn = if mr > 0 { (mr as usize).min(128) } else { 0 };
    // 找 "KiB free" 前面的数字，格式变了也能认
    let mut k = 0usize;
    while k + 8 < mrn {
        if mb[k] == b'K' && &mb[k..k + 3] == b"KiB" {
            let mut e = k;
            while e > 0 && mb[e - 1] == b' ' { e -= 1; }
            let mut v = 0u32;
            let mut any = false;
            while e > 0 && mb[e - 1].is_ascii_digit() {
                v = v + (mb[e - 1] - b'0') as u32 * 10u32.pow(0);
                // 需要按位重组：先收集再反转
                e -= 1;
                any = true;
            }
            if any {
                // 重新读一遍数字（上面循环破坏了顺序）
                let mut ds = [0u8; 10];
                let mut dn = 0usize;
                let mut p2 = e;
                while p2 < k && dn < 10 && mb[p2].is_ascii_digit() {
                    ds[dn] = mb[p2] - b'0';
                    dn += 1;
                    p2 += 1;
                }
                let mut val = 0u32;
                for d in 0..dn { val = val * 10 + ds[d] as u32; }
                free_kib = val;
            }
            break;
        }
        k += 1;
    }
    let total = 262144u32;
    let used = total.saturating_sub(free_kib);
    let pct = (used * 100 / total).min(100);
    let by = y + h - 24;
    text(x, by - 16, b"mem", t_dim());
    draw_progress(x + 34, by - 14, w - 34, 8, pct);
    let mut lbl = [0u8; 24];
    let mut pos = 0usize;
    let mut v = free_kib;
    let mut d = [0u8; 8]; let mut dn = 0usize;
    if v == 0 { d[0] = b'0'; dn = 1; }
    while v > 0 { d[dn] = b'0' + (v % 10) as u8; v /= 10; dn += 1; }
    while dn > 0 { dn -= 1; if pos < 20 { lbl[pos] = d[dn]; pos += 1; } }
    for b in b" KiB free" { if pos < 22 { lbl[pos] = *b; pos += 1; } }
    text(x, by, &lbl[..pos], t_dim());
}

fn draw_net(x: i32, y: i32, w: i32, h: i32) {
    let mut yy = y;
    let st = unsafe { NET_STATUS };
    let mut n = 0usize;
    while n < st.len() && st[n] != 0 {
        n += 1;
    }
    for chunk in st[..n].chunks(24) {
        text(x, yy, chunk, t_text());
        yy += FONT_H as i32;
    }
    yy += 4;
    text(x, yy, b"MAC", t_dim());
    yy += FONT_H as i32;
    let mac = unsafe { NET_MAC };
    let mut buf = [0u8; 18];
    for i in 0..6 {
        buf[i * 3] = b"0123456789abcdef"[(mac[i] >> 4) as usize];
        buf[i * 3 + 1] = b"0123456789abcdef"[(mac[i] & 0xF) as usize];
        if i < 5 {
            buf[i * 3 + 2] = b':';
        }
    }
    text(x, yy, &buf[..17], t_text());
    yy += FONT_H as i32 + 4;
    text(x, yy, if unsafe { NET_ARP_OK } { b"ARP  reachable" } else { b"ARP  pending" },
        if unsafe { NET_ARP_OK } { C_OK } else { C_WARN });
    yy += FONT_H as i32;
    text(x, yy, if unsafe { NET_PING_OK } { b"ICMP echo ok" } else { b"ICMP no reply" },
        if unsafe { NET_PING_OK } { C_OK } else { C_WARN });
    yy += FONT_H as i32;
    let rx = unsafe { NET_RX_FRAMES };
    let tx = unsafe { NET_TX_FRAMES };
    let mut b2 = [0u8; 20];
    b2[0] = b'R'; b2[1] = b'X'; b2[2] = b' '; b2[3] = b'0' + (rx % 10) as u8;
    b2[4] = b' '; b2[5] = b'T'; b2[6] = b'X'; b2[7] = b' '; b2[8] = b'0' + (tx % 10) as u8;
    text(x, yy, &b2[..9], t_dim());
    let _ = (w, h);
}

fn draw_start_menu() {
    if !unsafe { START_OPEN } {
        return;
    }
    let items: [&[u8]; 6] = [
        b"Terminal",
        b"Files",
        b"Network",
        b"Tasks",
        b"About this system",
        b"Power off",
    ];
    let x = 10;
    let w = 252;
    let h = 24 + items.len() as i32 * 34 + 56;
    let y = TASKBAR_Y - h - 8;
    reset_clip();
    fill(x + 4, y + 5, w, h, 0x05070B);
    fill_round(x, y, w, h, 12, t_menu());
    hline(x + 12, y + 22, w - 24, t_border());
    text(x + 14, y + 4, b"MICRODESK", t_dim());
    for (i, it) in items.iter().enumerate() {
        let iy = y + 26 + i as i32 * 34;
        // 悬停高亮
        let hov = unsafe { MOUSE_X } >= x && unsafe { MOUSE_X } < x + w
            && unsafe { MOUSE_Y } >= iy && unsafe { MOUSE_Y } < iy + 30;
        if hov {
            fill_round(x + 6, iy, w - 12, 30, 6, 0x222B3D);
        }
        let col = if i == 5 { C_ERR } else { t_text() };
        text(x + 18, iy + 7, it, col);
    }
    // 样式调色板：四个色块，点一下换肤
    let sy = y + 26 + items.len() as i32 * 34 + 4;
    hline(x + 12, sy - 6, w - 24, t_border());
    text(x + 14, sy, b"Style", t_dim());
    for k in 0..4 {
        let sx = x + 70 + k as i32 * 40;
        let p = PALS[k];
        fill_round(sx, sy - 2, 32, 18, 6, p.accent);
        fill_round(sx + 3, sy, 26, 3, 1, p.win);
        fill_round(sx + 3, sy + 5, 12, 3, 1, p.bg_top);
        fill_round(sx + 3, sy + 10, 20, 3, 1, p.text);
        if unsafe { THEME } == k {
            fill_round(sx - 2, sy - 4, 36, 22, 8, t_accent());
            fill_round(sx, sy - 2, 32, 18, 6, p.accent);
            fill_round(sx + 3, sy, 26, 3, 1, p.win);
            fill_round(sx + 3, sy + 5, 12, 3, 1, p.bg_top);
            fill_round(sx + 3, sy + 10, 20, 3, 1, p.text);
        }
    }
}

/// 鼠标指针（12x18 箭头）
static CURSOR: [u8; 18] = [
    0b1000_0000, 0b1100_0000, 0b1110_0000, 0b1111_0000, 0b1111_1000,
    0b1111_1100, 0b1111_1110, 0b1111_1111, 0b1111_1111, 0b1111_1000,
    0b1110_1100, 0b1100_1100, 0b0000_0110, 0b0000_0110, 0, 0, 0, 0,
];

fn raw_get(x: i32, y: i32) -> u32 {
    unsafe {
        if x < 0 || y < 0 || x >= SW || y >= SH {
            return 0;
        }
        core::ptr::read_volatile(fb().add(y as usize * pitch() + x as usize))
    }
}

fn raw_put(x: i32, y: i32, c: u32) {
    unsafe {
        if x >= 0 && y >= 0 && x < SW && y < SH {
            core::ptr::write_volatile(fb().add(y as usize * pitch() + x as usize), c);
        }
    }
}

fn cursor_paint() {
    unsafe {
        // 1) 擦掉旧光标：把之前存下的背景像素写回
        if CUR_OX != -1000 {
            for j in 0..18 {
                for i in 0..12 {
                    raw_put(CUR_OX + i, CUR_OY + j, CUR_BG[(j * 12 + i) as usize]);
                }
            }
        }
        let mx = MOUSE_X;
        let my = MOUSE_Y;
        // 2) 存新位置下面的背景
        for j in 0..18 {
            for i in 0..12 {
                CUR_BG[(j * 12 + i) as usize] = raw_get(mx + i, my + j);
            }
        }
        CUR_OX = mx;
        CUR_OY = my;
        // 3) 画箭头
        for (row, bits) in CURSOR.iter().enumerate() {
            for col in 0..8 {
                if bits & (0x80 >> col) != 0 {
                    raw_put(mx + col as i32, my + row as i32, 0x000000);
                    raw_put(mx + col as i32 + 1, my + row as i32, 0xFFFFFF);
                }
            }
        }
    }
}

fn draw_cursor() {
    reset_clip();
    let mx = unsafe { MOUSE_X };
    let my = unsafe { MOUSE_Y };
    for (row, bits) in CURSOR.iter().enumerate() {
        for col in 0..8 {
            if bits & (0x80 >> col) != 0 {
                px(mx + col as i32, my + row as i32, 0x000000);
                px(mx + col as i32 + 1, my + row as i32, 0xFFFFFF);
            }
        }
    }
}

fn repaint() {
    unsafe { CUR_OX = -1000 }; // 整屏重绘，光标的旧背景作废
    draw_wallpaper();
    // 重绘期间也要抽键盘：PS/2 只有一个字节缓冲，几十毫秒不读就会丢扫描码
    poll_input();
    let app_active = unsafe { ACTIVE_APP };
    for z in 0..WIN_COUNT {
        let idx = unsafe { ZORDER[z] };
        let focused = app_active < 0 && unsafe { FOCUS } == idx && z == WIN_COUNT - 1;
        draw_window(idx, focused);
        poll_input();
    }
    for i in 0..APP_MAX {
        let a = unsafe { APPS[i] };
        if a.used {
            draw_app_window(&a, app_active == i as i32);
        }
    }
    poll_input();
    draw_taskbar();
    draw_start_menu();
    cursor_paint();
    unsafe {
        DRAWN.store(true, Ordering::Relaxed);
        DIRTY = false;
    }
}


// ---------------------------------------------------------------- WM：解析客户端请求
fn parse_int(b: &[u8], i: &mut usize) -> Option<i32> {
    while *i < b.len() && (b[*i] == b' ' || b[*i] == b'\t') {
        *i += 1;
    }
    let mut neg = false;
    if *i < b.len() && b[*i] == b'-' {
        neg = true;
        *i += 1;
    }
    let mut v: i32 = 0;
    let mut got = false;
    while *i < b.len() && b[*i] >= b'0' && b[*i] <= b'9' {
        v = v * 10 + (b[*i] - b'0') as i32;
        *i += 1;
        got = true;
    }
    if !got {
        return None;
    }
    Some(if neg { -v } else { v })
}

fn read_ints(b: &[u8], i: &mut usize, out: &mut [i32]) -> usize {
    let mut k = 0usize;
    while k < out.len() {
        match parse_int(b, i) {
            Some(v) => {
                out[k] = v;
                k += 1;
            }
            None => break,
        }
    }
    k
}

fn wm_slot(id: u32) -> Option<usize> {
    unsafe {
        for i in 0..APP_MAX {
            if APPS[i].used && APPS[i].id == id {
                return Some(i);
            }
        }
    }
    None
}

fn wm_create(id: u32, w: i32, h: i32, title: &[u8]) {
    if wm_slot(id).is_some() {
        return;
    }
    unsafe {
        for i in 0..APP_MAX {
            if !APPS[i].used {
                let n = title.len().min(23);
                let mut a = AppWin::EMPTY;
                a.used = true;
                a.id = id;
                // 上限必须跟屏幕/任务栏对齐，否则请求 600x452 的 Paint
                // 会被强行压到 460 宽，画布右半部分直接跑到窗口外
                a.w = w.clamp(140, unsafe { SW } - 40);
                a.h = h.clamp(90, TASKBAR_Y - 40);
                // 层叠摆放，不压住已有窗口标题栏
                // 默认落在终端窗口的下半部（那里是空白），层叠偏移避免完全遮住上一个
                a.x = (40 + i as i32 * 60).min(SW - a.w - 20);
                a.y = (70 + i as i32 * 40).min(TASKBAR_Y - a.h - 10);
                a.title[..n].copy_from_slice(&title[..n]);
                a.tn = n;
                APPS[i] = a;
                ACTIVE_APP = i as i32;
                serial(b"gui: focus app id=");
                log_num(b"", a.id as i32);
                serial(b"\n");
                serial(b"gui: wm: create h=");
                log_num(b"", a.h);
                serial(b"\n");
                serial(b"gui: wm: create id=");
                let mut d = [0u8; 4];
                let mut v = id;
                let mut k = 0;
                if v == 0 {
                    d[0] = b'0';
                    k = 1;
                }
                while v > 0 && k < 4 {
                    d[k] = b'0' + (v % 10) as u8;
                    v /= 10;
                    k += 1;
                }
                let mut rev = [0u8; 4];
                for j in 0..k {
                    rev[j] = d[k - 1 - j];
                }
                serial(&rev[..k]);
                serial(b" w=");
                let mut wd = [0u8; 4];
                let mut wk = 0usize;
                let mut wv = a.w as u32;
                if wv == 0 {
                    wd[0] = b'0';
                    wk = 1;
                }
                while wv > 0 && wk < 4 {
                    wd[wk] = b'0' + (wv % 10) as u8;
                    wv /= 10;
                    wk += 1;
                }
                while wk > 0 {
                    wk -= 1;
                    serial(&[wd[wk]]);
                }
                serial(b" x=");
                log_num(b"", a.x);
                serial(b" y=");
                log_num(b"", a.y);
                serial(b"\n");
                return;
            }
        }
    }
}

fn wm_line(id: u32, row: usize, color: u8, body: &[u8]) {
    if let Some(i) = wm_slot(id) {
        if row < APP_ROWS {
            unsafe {
                let mut l = [0u8; APP_COLS];
                let mut n = 0usize;
                for &b in body {
                    if n >= APP_COLS {
                        break;
                    }
                    // 只收可打印字符，避免把客户端发来的控制字符画进格子
                    if b >= 0x20 && b < 0x7F {
                        l[n] = b;
                        n += 1;
                    }
                }
                APPS[i].lines[row] = l;
                APPS[i].ln[row] = n as u8;
                APPS[i].cl[row] = if color == 0 { 0 } else { color };
            }
        }
    }
}

fn wm_clear(id: u32) {
    if let Some(i) = wm_slot(id) {
        unsafe {
            APPS[i].lines = [[0; APP_COLS]; APP_ROWS];
            APPS[i].ln = [0; APP_ROWS];
            APPS[i].cl = [0; APP_ROWS];
            APPS[i].rects = [AppWin::EMPTY_RECT; APP_RECTS];
            APPS[i].texts = [AppWin::EMPTY_TEXT; APP_TEXTS];
            APPS[i].btns = [AppWin::EMPTY_BTN; APP_BTNS];
            APPS[i].px = [AppWin::EMPTY_PIX; APP_PIX];
            APPS[i].shp = [AppWin::EMPTY_SHP; APP_SHAPES];
            APPS[i].sld = [AppWin::EMPTY_SLD; APP_SLIDERS];
            APPS[i].inp = [AppWin::EMPTY_INP; APP_INPUTS];
        }
    }
}

static mut WM_LB: [u8; 160] = [0; 160];
static mut WM_LN: usize = 0;

fn wm_poll() {
    // 启动时客户端会一口气发 20 多条（C/R/B/G），单次读取可能断在行中间，
    // 所以留一个跨次数的行缓冲，避免把半条命令当成完整命令丢掉。
    let mut buf = [0u8; 512];
    let name = b"dev/wm";
    let r = unsafe { sys4(SYS_FS_READ, name.as_ptr() as u64, name.len() as u64, buf.as_mut_ptr() as u64, 512) };
    if (r as i64) <= 0 {
        return;
    }
    let n = r as usize;
    let mut merged = [0u8; 672];
    let mut mn = 0usize;
    unsafe {
        for j in 0..WM_LN {
            merged[mn] = WM_LB[j];
            mn += 1;
        }
        WM_LN = 0;
    }
    for j in 0..n {
        if mn < merged.len() {
            merged[mn] = buf[j];
            mn += 1;
        }
    }
    let mut start = 0usize;
    let mut i = 0usize;
    while i < mn {
        if merged[i] == b'\n' {
            wm_dispatch(&merged[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    let tail = mn - start;
    if tail > 0 && tail <= 160 {
        unsafe {
            WM_LB[..tail].copy_from_slice(&merged[start..mn]);
            WM_LN = tail;
        }
    }
    unsafe { DIRTY = true };
}

fn wm_dispatch(cmd: &[u8]) {
    if cmd.is_empty() {
        return;
    }
    match cmd[0] {
        b'C' => {
            let mut p = 1usize;
            let mut v = [0i32; 3];
            if read_ints(cmd, &mut p, &mut v) >= 3 {
                let mut t = p;
                while t < cmd.len() && cmd[t] == b' ' {
                    t += 1;
                }
                wm_create(v[0] as u32, v[1], v[2], &cmd[t..]);
            }
        }
        b'T' => {
            let mut p = 1usize;
            let mut v = [0i32; 3];
            if read_ints(cmd, &mut p, &mut v) >= 3 {
                let mut t = p;
                while t < cmd.len() && cmd[t] == b' ' {
                    t += 1;
                }
                wm_line(v[0] as u32, v[1].max(0) as usize, (v[2] as u8) & 0x0F, &cmd[t..]);
            }
        }
        b'X' => {
            let mut p = 1usize;
            let mut v = [0i32; 1];
            if read_ints(cmd, &mut p, &mut v) >= 1 {
                wm_clear(v[0] as u32);
            }
        }
        b'R' => {
            let mut p = 1usize;
            let mut v = [0i32; 7];
            if read_ints(cmd, &mut p, &mut v) >= 7 {
                if let Some(i) = wm_slot(v[0] as u32) {
                    let sl = v[1].max(0) as usize;
                    if sl < APP_RECTS {
                        unsafe {
                            APPS[i].rects[sl] = ARect {
                                used: true,
                                x: v[2],
                                y: v[3],
                                w: v[4],
                                h: v[5],
                                c: (v[6] as u8) & 0x0F,
                            };
                        }
                    }
                }
            }
        }
        b'G' => {
            let mut p = 1usize;
            let mut v = [0i32; 6];
            if read_ints(cmd, &mut p, &mut v) >= 6 {
                if let Some(i) = wm_slot(v[0] as u32) {
                    let sl = v[1].max(0) as usize;
                    if sl < APP_TEXTS {
                        let mut t = p;
                        while t < cmd.len() && cmd[t] == b' ' {
                            t += 1;
                        }
                        let mut tx = AText {
                            used: true,
                            x: v[2],
                            y: v[3],
                            scale: if v[4] < 1 { 1 } else { v[4].min(4) as u8 },
                            c: (v[5] as u8) & 0x0F,
                            s: [0; 28],
                            n: 0,
                        };
                        let mut nn = 0usize;
                        for &b in &cmd[t..] {
                            if nn >= 27 {
                                break;
                            }
                            if b >= 0x20 && b < 0x7F {
                                tx.s[nn] = b;
                                nn += 1;
                            }
                        }
                        tx.n = nn as u8;
                        unsafe { APPS[i].texts[sl] = tx };
                    }
                }
            }
        }
        b'K' => {
            // K <id> <w> <h> <bg>：把该窗口变成位图画布
            let mut p = 1usize;
            let mut v = [0i32; 4];
            if read_ints(cmd, &mut p, &mut v) >= 4 {
                unsafe {
                    CV_OWNER = v[0] as u32;
                    CV_ON = true;
                }
                cv_clear((v[3] as u8) & 0x0F);
                unsafe { DIRTY = true };
            }
        }
        b'D' => { // D <id> <x> <y> <c>
            let mut p = 1usize;
            let mut v = [0i32; 4];
            if read_ints(cmd, &mut p, &mut v) >= 4 && cv_ok(v[0] as u32) {
                cv_px(v[1], v[2], (v[3] as u8) & 0x0F);
                unsafe { DIRTY = true };
            }
        }
        b'L' => { // L <id> x0 y0 x1 y1 c thick
            let mut p = 1usize;
            let mut v = [0i32; 7];
            if read_ints(cmd, &mut p, &mut v) >= 7 && cv_ok(v[0] as u32) {
                cv_line(v[1], v[2], v[3], v[4], (v[5] as u8) & 0x0F, v[6].max(1));
                unsafe { DIRTY = true };
            }
        }
        b'A' => { // A <id> x y w h c  实心
            let mut p = 1usize;
            let mut v = [0i32; 7];
            if read_ints(cmd, &mut p, &mut v) >= 7 && cv_ok(v[0] as u32) {
                cv_fill_rect(v[1], v[2], v[3], v[4], (v[5] as u8) & 0x0F);
                let _ = v[6];
                unsafe { DIRTY = true };
            }
        }
        b'Q' => { // Q <id> x y w h c  空心
            let mut p = 1usize;
            let mut v = [0i32; 6];
            if read_ints(cmd, &mut p, &mut v) >= 6 && cv_ok(v[0] as u32) {
                cv_rect_edges(v[1], v[2], v[3], v[4], (v[5] as u8) & 0x0F);
                unsafe { DIRTY = true };
            }
        }
        b'E' => { // E <id> x y w h c  椭圆
            let mut p = 1usize;
            let mut v = [0i32; 6];
            if read_ints(cmd, &mut p, &mut v) >= 6 && cv_ok(v[0] as u32) {
                cv_ellipse(v[1], v[2], v[3], v[4], (v[5] as u8) & 0x0F);
                unsafe { DIRTY = true };
            }
        }
        b'Z' => { // Z <id> <c> 清屏
            let mut p = 1usize;
            let mut v = [0i32; 2];
            if read_ints(cmd, &mut p, &mut v) >= 2 && cv_ok(v[0] as u32) {
                cv_clear((v[1] as u8) & 0x0F);
                unsafe { DIRTY = true };
            }
        }
        b'Y' => { // Y <id> 存快照（给形状预览用）
            let mut p = 1usize;
            let mut v = [0i32; 1];
            if read_ints(cmd, &mut p, &mut v) >= 1 && cv_ok(v[0] as u32) {
                unsafe { CV_SNAP.copy_from_slice(&CANVAS); }
            }
        }
        b'U' => { // U <id> 回滚到快照
            let mut p = 1usize;
            let mut v = [0i32; 1];
            if read_ints(cmd, &mut p, &mut v) >= 1 && cv_ok(v[0] as u32) {
                unsafe { CANVAS.copy_from_slice(&CV_SNAP); DIRTY = true; }
            }
        }
        b'S' => { // S <id> <path> 保存画布到系统盘
            let mut p = 1usize;
            let mut v = [0i32; 1];
            if read_ints(cmd, &mut p, &mut v) >= 1 && cv_ok(v[0] as u32) {
                let mut t = p;
                while t < cmd.len() && cmd[t] == b' ' { t += 1; }
                if t < cmd.len() { cv_save(&cmd[t..]); }
            }
        }
        b'B' => {
            let mut p = 1usize;
            let mut v = [0i32; 7];
            if read_ints(cmd, &mut p, &mut v) >= 7 {
                if let Some(i) = wm_slot(v[0] as u32) {
                    let sl = v[1].max(0) as usize;
                    if sl < APP_BTNS {
                        let mut t = p;
                        while t < cmd.len() && cmd[t] == b' ' {
                            t += 1;
                        }
                        let mut bb = ABtn {
                            used: true,
                            x: v[2],
                            y: v[3],
                            w: v[4],
                            h: v[5],
                            c: (v[6] as u8) & 0x0F,
                            l: [0; 4],
                            n: 0,
                        };
                        let mut nn = 0usize;
                        for &ch in &cmd[t..] {
                            if nn >= 3 {
                                break;
                            }
                            bb.l[nn] = ch;
                            nn += 1;
                        }
                        bb.n = nn as u8;
                        unsafe { APPS[i].btns[sl] = bb };
                    }
                }
            }
        }
        // P <id> <x> <y> <color>：在窗口内容区画一个像素
        b'P' => {
            let mut p = 1usize;
            let mut v = [0i32; 4];
            if read_ints(cmd, &mut p, &mut v) >= 4 {
                if let Some(i) = wm_slot(v[0] as u32) {
                    unsafe {
                        let mut slot = APP_PIX;
                        for k in 0..APP_PIX {
                            if !APPS[i].px[k].used {
                                slot = k;
                                break;
                            }
                        }
                        if slot < APP_PIX {
                            APPS[i].px[slot] = APix {
                                used: true,
                                x: v[1],
                                y: v[2],
                                c: (v[3] as u8) & 0x0F,
                            };
                        }
                    }
                }
            }
        }
        // O <id> <x> <y> <w> <h> <color>：空心矩形
        b'O' => {
            let mut p = 1usize;
            let mut v = [0i32; 6];
            if read_ints(cmd, &mut p, &mut v) >= 6 {
                wm_shape(v[0] as u32, 1, v[1], v[2], v[3], v[4], 0, 0, (v[5] as u8) & 0x0F);
            }
        }
        // F <id> <x> <y> <w> <h> <color>：实心矩形（直角）
        b'F' => {
            let mut p = 1usize;
            let mut v = [0i32; 6];
            if read_ints(cmd, &mut p, &mut v) >= 6 {
                wm_shape(v[0] as u32, 2, v[1], v[2], v[3], v[4], 0, 0, (v[5] as u8) & 0x0F);
            }
        }
        // V <id> <x> <y> <w> <min> <max> <val> <color>：横向滑块
        b'V' => {
            let mut p = 1usize;
            let mut v = [0i32; 8];
            if read_ints(cmd, &mut p, &mut v) >= 8 {
                if let Some(i) = wm_slot(v[0] as u32) {
                    unsafe {
                        let mut slot = APP_SLIDERS;
                        for k in 0..APP_SLIDERS {
                            if !APPS[i].sld[k].used { slot = k; break; }
                        }
                        if slot < APP_SLIDERS {
                            let mut sl = ASlider {
                                used: true, x: v[1], y: v[2], w: v[3].max(20),
                                min: v[4], max: v[5].max(v[4]), val: v[6], c: (v[7] as u8) & 0x0F,
                            };
                            if sl.val < sl.min { sl.val = sl.min; }
                            if sl.val > sl.max { sl.val = sl.max; }
                            APPS[i].sld[slot] = sl;
                        }
                    }
                }
            }
        }
        // I <id> <x> <y> <w> <h> <color> [初始文本]：输入框
        b'I' => {
            let mut p = 1usize;
            let mut v = [0i32; 6];
            if read_ints(cmd, &mut p, &mut v) >= 6 {
                if let Some(i) = wm_slot(v[0] as u32) {
                    let mut t = p;
                    while t < cmd.len() && cmd[t] == b' ' { t += 1; }
                    unsafe {
                        let mut slot = APP_INPUTS;
                        for k in 0..APP_INPUTS {
                            if !APPS[i].inp[k].used { slot = k; break; }
                        }
                        if slot < APP_INPUTS {
                            let mut ip = AInput {
                                used: true, x: v[1], y: v[2], w: v[3].max(40), h: v[4].max(16),
                                c: (v[5] as u8) & 0x0F, n: 0, cur: 0, text: [0; 48],
                            };
                            for &ch in &cmd[t..] {
                                if ip.n as usize >= 47 { break; }
                                ip.text[ip.n as usize] = ch;
                                ip.n += 1;
                            }
                            ip.cur = ip.n;
                            APPS[i].inp[slot] = ip;
                        }
                    }
                }
            }
        }
        // N <id> <x1> <y1> <x2> <y2> <x3> <y3> <color> <mode>：三角形，mode 0 实心 / 1 空心
        b'N' => {
            let mut p = 1usize;
            let mut v = [0i32; 9];
            if read_ints(cmd, &mut p, &mut v) >= 9 {
                let kind = if v[8] == 0 { 4 } else { 3 };
                wm_shape(v[0] as u32, kind, v[1], v[2], v[3], v[4], v[5], v[6], (v[7] as u8) & 0x0F);
            }
        }
        _ => {}
    }
}

fn wm_shape(id: u32, kind: u8, x0: i32, y0: i32, x1: i32, y1: i32, x2: i32, y2: i32, c: u8) {
    if let Some(i) = wm_slot(id) {
        unsafe {
            let mut slot = APP_SHAPES;
            for k in 0..APP_SHAPES {
                if !APPS[i].shp[k].used {
                    slot = k;
                    break;
                }
            }
            if slot < APP_SHAPES {
                APPS[i].shp[slot] = AShape {
                    used: true,
                    kind,
                    x0,
                    y0,
                    x1,
                    y1,
                    x2,
                    y2,
                    c,
                };
            }
        }
    }
}

/// 按钮被按下：把槽号回给客户端（客户端只需按槽号做自己的事）
fn wm_key(id: u32, slot: usize, lx: i32, ly: i32) {
    let mut line = [0u8; 40];
    let mut n = 0usize;
    line[n] = b'K';
    n += 1;
    for v in [id as i32, slot as i32, lx, ly] {
        line[n] = b' ';
        n += 1;
        let mut u = if v < 0 { (-v) as u32 } else { v as u32 };
        let mut tmp = [0u8; 6];
        let mut k = 0usize;
        loop {
            tmp[k] = b'0' + (u % 10) as u8;
            k += 1;
            u /= 10;
            if u == 0 {
                break;
            }
        }
        if v < 0 {
            line[n] = b'-';
            n += 1;
        }
        while k > 0 {
            k -= 1;
            line[n] = tmp[k];
            n += 1;
        }
    }
    line[n] = b'\n';
    n += 1;
    serial(b"gui: wm: key");
    serial(&line[1..n - 1]);
    serial(b"\n");
    let name = b"dev/wme";
    unsafe {
        let _ = sys4(SYS_FS_WRITE, name.as_ptr() as u64, name.len() as u64, line.as_ptr() as u64, n as u64);
    }
}

/// 服务端把鼠标事件回给客户端
fn wm_event(id: u32, lx: i32, ly: i32, btn: u8) {
    let mut line = [0u8; 40];
    let mut n = 0usize;
    line[n] = b'M';
    n += 1;
    for v in [id as i32, lx, ly, btn as i32] {
        line[n] = b' ';
        n += 1;
        let mut u = if v < 0 { (-v) as u32 } else { v as u32 };
        let mut tmp = [0u8; 6];
        let mut k = 0usize;
        loop {
            tmp[k] = b'0' + (u % 10) as u8;
            k += 1;
            u /= 10;
            if u == 0 {
                break;
            }
        }
        if v < 0 {
            line[n] = b'-';
            n += 1;
        }
        while k > 0 {
            k -= 1;
            line[n] = tmp[k];
            n += 1;
        }
    }
    line[n] = b'\n';
    n += 1;
    serial(b"gui: wm: event ");
    serial(&line[..n.saturating_sub(1)]);
    serial(b"\n");
    let name = b"dev/wme";
    unsafe {
        let _ = sys4(SYS_FS_WRITE, name.as_ptr() as u64, name.len() as u64, line.as_ptr() as u64, n as u64);
    }
}

/// 通用窗口渲染：标题栏 + 文本网格
// ---------------------------------------------------------------- 活动窗口 / 焦点
// 语义：只有活动窗口收到鼠标与键盘事件。
//   点击非活动窗口的第一下 = 激活（事件不投递给内容）；激活后的事件才进窗口。
//   任务栏、开始菜单、F10 是全局的，任何窗口活动时都能用。

fn num_into(b: &mut [u8], n: &mut usize, v: i32) {
    let mut tmp = [0u8; 6];
    let mut k = 0usize;
    let mut u = if v < 0 { (-v) as u32 } else { v as u32 };
    loop {
        tmp[k] = b'0' + (u % 10) as u8;
        k += 1;
        u /= 10;
        if u == 0 {
            break;
        }
    }
    if v < 0 {
        b[*n] = b'-';
        *n += 1;
    }
    while k > 0 {
        k -= 1;
        b[*n] = tmp[k];
        *n += 1;
    }
}

fn log_num(tag: &[u8], v: i32) {
    serial(tag);
    let mut out = [0u8; 8];
    let mut n = 0usize;
    num_into(&mut out, &mut n, v);
    serial(&out[..n]);
}

fn active_app() -> Option<usize> {
    unsafe {
        let i = ACTIVE_APP;
        if i >= 0 && (i as usize) < APP_MAX && APPS[i as usize].used {
            Some(i as usize)
        } else {
            None
        }
    }
}

fn focus_app(i: usize) {
    unsafe {
        ACTIVE_APP = i as i32;
        DRAG_APP = -1;
        DIRTY = true;
        serial(b"gui: focus app id=");
        log_num(b"", APPS[i].id as i32);
        serial(b"\n");
    }
}

/// F11：按 Z 序轮转焦点（终端 → 文件 → 网络 → 各应用窗口）。纯键盘切换，
/// 自动化测试用它验证「键盘只给活动窗口」而不依赖像素级鼠标定位。
fn cycle_focus() {
    let total = WIN_COUNT + APP_MAX;
    let mut cur = unsafe {
        if ACTIVE_APP >= 0 {
            WIN_COUNT + ACTIVE_APP as usize
        } else {
            FOCUS
        }
    };
    for _ in 0..total {
        cur = (cur + 1) % total;
        if cur < WIN_COUNT {
            if unsafe { WINS[cur].open } {
                focus_builtin(cur);
                return;
            }
        } else {
            let i = cur - WIN_COUNT;
            if unsafe { APPS[i].used } {
                focus_app(i);
                return;
            }
        }
    }
}

/// 关闭内建窗口
fn close_window(idx: usize) {
    unsafe {
        if !WINS[idx].open {
            return;
        }
        WINS[idx].open = false;
        DIRTY = true;
        serial(b"gui: close window name=");
        serial(WINS[idx].title.as_bytes());
        serial(b"\n");
        if ACTIVE_APP < 0 && FOCUS == idx {
            for i in 1..=WIN_COUNT {
                let j = (idx + i) % WIN_COUNT;
                if WINS[j].open {
                    focus_builtin(j);
                    break;
                }
            }
        }
    }
}

/// 关闭应用窗口：服务端回收窗口 + 给客户端发 Q 事件（客户端可自行退出）
fn close_app(i: usize) {
    unsafe {
        if !APPS[i].used {
            return;
        }
        let id = APPS[i].id;
        APPS[i].used = false;
        APPS[i].lines = [[0; APP_COLS]; APP_ROWS];
        APPS[i].rects = [AppWin::EMPTY_RECT; APP_RECTS];
        APPS[i].texts = [AppWin::EMPTY_TEXT; APP_TEXTS];
        APPS[i].btns = [AppWin::EMPTY_BTN; APP_BTNS];
        ACTIVE_APP = -1;
        DIRTY = true;
        serial(b"gui: close app id=");
        log_num(b"", id as i32);
        serial(b"\n");
        let mut line = [0u8; 16];
        let mut n = 0usize;
        line[n] = b'Q';
        n += 1;
        line[n] = b' ';
        n += 1;
        num_into(&mut line, &mut n, id as i32);
        line[n] = b'\n';
        n += 1;
        let name = b"dev/wme";
        let _ = sys4(SYS_FS_WRITE, name.as_ptr() as u64, name.len() as u64, line.as_ptr() as u64, n as u64);
        // 焦点交回最近的内建窗口
        for j in 0..WIN_COUNT {
            if WINS[j].open {
                focus_builtin(j);
                break;
            }
        }
    }
}

fn close_active() {
    unsafe {
        if ACTIVE_APP >= 0 && (ACTIVE_APP as usize) < APP_MAX && APPS[ACTIVE_APP as usize].used {
            close_app(ACTIVE_APP as usize);
        } else {
            close_window(FOCUS);
        }
    }
}

fn focus_builtin(idx: usize) {
    unsafe {
        ACTIVE_APP = -1;
        DRAG_APP = -1;
        let mut pos = 0usize;
        for i in 0..WIN_COUNT {
            if ZORDER[i] == idx {
                pos = i;
            }
        }
        for i in pos + 1..WIN_COUNT {
            ZORDER[i - 1] = ZORDER[i];
        }
        ZORDER[WIN_COUNT - 1] = idx;
        FOCUS = idx;
        DIRTY = true;
        serial(b"gui: focus window name=");
        serial(WINS[idx].title.as_bytes());
        serial(b"\n");
    }
}

/// 键盘事件投给客户端： Y <id> <code>
/// code：可打印字符用 ASCII；Enter=10 / Backspace=8 / Tab=9 / Esc=27；
///       方向键 0x80 左 / 0x81 右 / 0x82 上 / 0x83 下。
fn wm_appkey(id: u32, code: u8) {
    let mut line = [0u8; 24];
    let mut n = 0usize;
    line[n] = b'Y';
    n += 1;
    line[n] = b' ';
    n += 1;
    num_into(&mut line, &mut n, id as i32);
    line[n] = b' ';
    n += 1;
    num_into(&mut line, &mut n, code as i32);
    line[n] = b'\n';
    n += 1;
    serial(b"gui: kbd->app");
    serial(&line[1..n - 1]);
    serial(b"\n");
    let name = b"dev/wme";
    unsafe {
        let _ = sys4(SYS_FS_WRITE, name.as_ptr() as u64, name.len() as u64, line.as_ptr() as u64, n as u64);
    }
}

fn wm_evt(parts: &[i32], head: u8, tail_text: Option<&[u8]>) {
    let mut line = [0u8; 80];
    let mut n = 0usize;
    line[n] = head;
    n += 1;
    for &v in parts {
        line[n] = b' ';
        n += 1;
        num_into(&mut line, &mut n, v);
    }
    if let Some(t) = tail_text {
        line[n] = b' ';
        n += 1;
        for &b in t {
            if n + 1 >= line.len() { break; }
            line[n] = b;
            n += 1;
        }
    }
    line[n] = b'\n';
    n += 1;
    let name = b"dev/wme";
    let _ = unsafe { sys4(SYS_FS_WRITE, name.as_ptr() as u64, name.len() as u64, line.as_ptr() as u64, n as u64) };
}

/// 鼠标移动（hover）给活动客户端： P <id> <lx> <ly> <btn>
fn wm_move(id: u32, lx: i32, ly: i32, btn: u8) {
    let mut line = [0u8; 32];
    let mut n = 0usize;
    line[n] = b'P';
    n += 1;
    for v in [id as i32, lx, ly, btn as i32] {
        line[n] = b' ';
        n += 1;
        num_into(&mut line, &mut n, v);
    }
    line[n] = b'\n';
    n += 1;
    let name = b"dev/wme";
    unsafe {
        let _ = sys4(SYS_FS_WRITE, name.as_ptr() as u64, name.len() as u64, line.as_ptr() as u64, n as u64);
    }
}


// ---------------------------------------------------------------- 画布（Paint）
// 应用级位图：一块 560x360 的 4-bit 调色板画布，由服务端直接合成到窗口。
// 这样客户端一帧只发几条"线/矩形/椭圆/填充"命令，而不是几万个像素。
const CV_W: usize = 560;
const CV_H: usize = 360;
static mut CANVAS: [u8; CV_W * CV_H] = [7; CV_W * CV_H];
static mut CV_SNAP: [u8; CV_W * CV_H] = [7; CV_W * CV_H];
static mut CV_OWNER: u32 = 0;
static mut CV_ON: bool = false;
static mut CV_OX: i32 = 12;
static mut CV_OY: i32 = 40;

fn cv_ok(id: u32) -> bool {
    unsafe { CV_ON && CV_OWNER == id }
}

fn cv_px(x: i32, y: i32, c: u8) {
    if x < 0 || y < 0 || x >= CV_W as i32 || y >= CV_H as i32 {
        return;
    }
    unsafe { CANVAS[(y as usize) * CV_W + x as usize] = c & 0x0F; }
}

fn cv_fill_rect(x: i32, y: i32, w: i32, h: i32, c: u8) {
    for j in y..y + h {
        for i in x..x + w {
            cv_px(i, j, c);
        }
    }
}

fn cv_line(mut x0: i32, mut y0: i32, x1: i32, y1: i32, c: u8, t: i32) {
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut e = dx + dy;
    let r = (t / 2).max(0);
    loop {
        cv_fill_rect(x0 - r, y0 - r, t.max(1), t.max(1), c);
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = 2 * e;
        if e2 >= dy {
            e += dy;
            x0 += sx;
        }
        if e2 <= dx {
            e += dx;
            y0 += sy;
        }
    }
}

fn cv_rect_edges(x: i32, y: i32, w: i32, h: i32, c: u8) {
    for i in 0..w {
        cv_px(x + i, y, c);
        cv_px(x + i, y + h - 1, c);
    }
    for j in 0..h {
        cv_px(x, y + j, c);
        cv_px(x + w - 1, y + j, c);
    }
}

fn cv_ellipse(x: i32, y: i32, w: i32, h: i32, c: u8) {
    // 中点椭圆（整数版，不依赖 libm）
    let a = (w / 2).max(1) as i64;
    let b = (h / 2).max(1) as i64;
    let cx = x as i64 + a;
    let cy = y as i64 + b;
    let (mut px_, mut py_) = (0i64, b);
    let (a2, b2) = (a * a, b * b);
    let mut d = b2 - a2 * b + a2 / 4;
    let (mut dx, mut dy) = (2 * b2 * px_, 2 * a2 * py_);
    while dx < dy {
        for (sx, sy) in [(1i64, 1i64), (-1, 1), (1, -1), (-1, -1)] {
            cv_px((cx + sx * px_) as i32, (cy + sy * py_) as i32, c);
        }
        px_ += 1;
        dx += 2 * b2;
        if d < 0 {
            d += dx + b2;
        } else {
            py_ -= 1;
            dy -= 2 * a2;
            d += dx - dy + b2;
        }
    }
    let mut d2 = b2 * (px_ * 2 + 1) * (px_ * 2 + 1) / 4 + a2 * (py_ - 1) * (py_ - 1) - a2 * b2;
    while py_ >= 0 {
        for (sx, sy) in [(1i64, 1i64), (-1, 1), (1, -1), (-1, -1)] {
            cv_px((cx + sx * px_) as i32, (cy + sy * py_) as i32, c);
        }
        py_ -= 1;
        dy -= 2 * a2;
        if d2 > 0 {
            d2 += a2 - dy;
        } else {
            px_ += 1;
            dx += 2 * b2;
            d2 += dx - dy + a2;
        }
    }
}

fn cv_flood(x: i32, y: i32, c: u8) {
    if x < 0 || y < 0 || x >= CV_W as i32 || y >= CV_H as i32 {
        return;
    }
    let old = unsafe { CANVAS[(y as usize) * CV_W + x as usize] };
    if old == c {
        return;
    }
    let mut st: [(i32, i32); 4096] = [(0, 0); 4096];
    let mut sp = 0usize;
    st[sp] = (x, y);
    sp += 1;
    while sp > 0 {
        sp -= 1;
        let (px_, py_) = st[sp];
        if px_ < 0 || py_ < 0 || px_ >= CV_W as i32 || py_ >= CV_H as i32 {
            continue;
        }
        if unsafe { CANVAS[(py_ as usize) * CV_W + px_ as usize] } != old {
            continue;
        }
        cv_px(px_, py_, c);
        if sp + 4 < 4096 {
            st[sp] = (px_ + 1, py_);
            sp += 1;
            st[sp] = (px_ - 1, py_);
            sp += 1;
            st[sp] = (px_, py_ + 1);
            sp += 1;
            st[sp] = (px_, py_ - 1);
            sp += 1;
        }
    }
}

fn cv_clear(c: u8) {
    unsafe {
        for v in CANVAS.iter_mut() {
            *v = c & 0x0F;
        }
    }
}


/// 把画布存成 PT1（RLE，8bpp 调色板索引）写到系统盘。
/// 格式：`PT1 <w> <h>\n` + 若干 (count:u16, color:u8)。
fn cv_save(path: &[u8]) -> i64 {
    static mut OUT: [u8; 61440] = [0; 61440];
    unsafe {
        let out = &mut *core::ptr::addr_of_mut!(OUT);
        let mut n = 0usize;
        let hdr = b"PT1 560 360\n";
        out[..hdr.len()].copy_from_slice(hdr);
        n = hdr.len();
        let mut runs: [(u16, u8); 64] = [(0, 0); 64];
        let mut rn = 0usize;
        let mut cnt: u32 = 0;
        let mut last = 0u8;
        let mut i = 0usize;
        while i < CV_W * CV_H {
            let c = CANVAS[i];
            if cnt == 0 { last = c; }
            if c == last && cnt < 65535 {
                cnt += 1;
            } else {
                runs[rn] = (cnt as u16, last);
                rn += 1;
                last = c;
                cnt = 1;
                if rn == 32 {
                    for &(k, v) in runs[..rn].iter() {
                        if n + 3 > out.len() { return -1; }
                        out[n..n + 2].copy_from_slice(&k.to_le_bytes());
                        out[n + 2] = v;
                        n += 3;
                    }
                    rn = 0;
                }
            }
            i += 1;
        }
        runs[rn] = (cnt as u16, last);
        rn += 1;
        for &(k, v) in runs[..rn].iter() {
            if n + 3 > out.len() { return -1; }
            out[n..n + 2].copy_from_slice(&k.to_le_bytes());
            out[n + 2] = v;
            n += 3;
        }
        let _ = sys4(SYS_FS_WRITE, path.as_ptr() as u64, path.len() as u64, out.as_ptr() as u64, n as u64);
        serial(b"gui: canvas saved\n");
        n as i64
    }
}

fn cv_blit(a: &AppWin, cx: i32, cy: i32) {
    unsafe {
        for y in 0..CV_H as i32 {
            // 画布整块重绘要几十毫秒，期间不抽键盘就会在 i8042 丢扫描码
            if y % 24 == 0 { poll_input(); }
            let mut x = 0i32;
            while x < CV_W as i32 {
                let col = CANVAS[(y as usize) * CV_W + x as usize];
                let mut x2 = x + 1;
                while x2 < CV_W as i32 && CANVAS[(y as usize) * CV_W + x2 as usize] == col {
                    x2 += 1;
                }
                fill(cx + CV_OX + x, cy + CV_OY + y, x2 - x, 1, vt_color(col));
                x = x2;
            }
        }
        let _ = a;
    }
}

fn draw_app_window(a: &AppWin, focused: bool) {
    set_clip(0, 0, unsafe { SW }, TASKBAR_Y);
    fill(a.x + 5, a.y + 6, a.w, a.h, 0x06080D);
    fill_round(a.x, a.y, a.w, a.h, 10, t_win());
    fill_round(a.x, a.y, a.w, 32, 10, if focused { t_title_f() } else { t_title() });
    fill(a.x, a.y + 22, a.w, 10, if focused { t_title_f() } else { t_title() });
    if focused {
        fill_round(a.x + 14, a.y + 3, a.w - 28, 3, 2, 0x3B82F6);
    }
    hline(a.x + 10, a.y + 31, a.w - 20, t_border());
    circle(a.x + 14, a.y + 16, 4, 0xFF5F57);
    circle(a.x + 28, a.y + 16, 4, 0xFEBC2E);
    circle(a.x + 42, a.y + 16, 4, 0x28C840);
    let tcol = if focused { 0xFFFFFF } else { t_dim() };
    text(a.x + a.w / 2 - (a.tn as i32 * 4), a.y + 8, &a.title[..a.tn], tcol);
    draw_close_btn(a.x, a.y, a.w);

    // 内容区右/下边界放到窗口边缘：客户端是按“窗口宽度 w”来排板的，
    // 旧的 cw=w-24 会把最右一列（÷、滚动条、尺寸标签）裁掉一半。
    let cx = a.x + 12;
    let cy = a.y + 40;
    let cw = a.w - 12;
    let ch = a.h - 44;
    set_clip(cx, cy, cw, ch);

    // 0) 位图画布（先铺底）
    if unsafe { CV_ON && CV_OWNER == a.id } {
        cv_blit(a, cx, cy);
    }
    // 1) 静态矩形（面板）
    for r in 0..APP_RECTS {
        let rc = a.rects[r];
        if rc.used {
            fill_round(cx + rc.x, cy + rc.y, rc.w, rc.h, 8, vt_color(rc.c));
        }
    }
    // 1.5) 快捷图案（空心/实心矩形、三角形）
    for k in 0..APP_SHAPES {
        let sh = a.shp[k];
        if sh.used {
            draw_shape_viewport(&sh, cx, cy, vt_color(sh.c));
        }
    }
    // 1.6) 单像素点（应用自己决定画在哪）
    for k in 0..APP_PIX {
        let p_ = a.px[k];
        if p_.used {
            px(cx + p_.x, cy + p_.y, vt_color(p_.c));
        }
    }

    // 2) 文本槽（可缩放）
    for r in 0..APP_TEXTS {
        let t = a.texts[r];
        if t.used && t.n > 0 {
            let col = vt_color(t.c);
            let mut px_ = cx + t.x;
            let sc = t.scale as i32;
            for k in 0..t.n as usize {
                if k % 8 == 0 { poll_input(); }
                text_scaled(px_, cy + t.y, t.s[k], col, sc);
                px_ += FONT_W as i32 * sc;
            }
        }
    }
    // 3) 按钮
    for r in 0..APP_BTNS {
        let b = a.btns[r];
        if b.used {
            fill_round(cx + b.x, cy + b.y, b.w, b.h, 8, vt_color(b.c));
            let dark_on_light = !matches!(b.c, 0 | 8);
            let fg = if dark_on_light { 0x0010_1418 } else { 0x00F0_F4FA };
            let label_w = (b.n as i32) * FONT_W as i32 * 2;
            let lx = cx + b.x + (b.w - label_w) / 2;
            let ly = cy + b.y + (b.h - FONT_H as i32 * 2) / 2;
            let mut p2 = lx;
            for k in 0..b.n as usize {
                text_scaled(p2, ly, b.l[k], fg, 2);
                p2 += FONT_W as i32 * 2;
            }
        }
    }

    // 3.5) 滑块
    for k in 0..APP_SLIDERS {
        let sl = a.sld[k];
        if sl.used {
            let track_y = cy + sl.y + 8;
            let rng = (sl.max - sl.min).max(1);
            let frac = ((sl.val - sl.min) as i64 * 1000 / rng as i64).max(0).min(1000) as i32;
            fill_round(cx + sl.x, track_y - 2, sl.w, 4, 2, 0x2A3442);
            let fw = (sl.w * frac / 1000).max(0);
            fill_round(cx + sl.x, track_y - 2, fw, 4, 2, vt_color(sl.c));
            let kx = cx + sl.x + fw;
            circle(kx, track_y, 6, vt_color(sl.c));
            circle(kx, track_y, 5, 0xF2F5FA);
        }
    }
    // 3.6) 输入框
    for k in 0..APP_INPUTS {
        let ip = a.inp[k];
        if ip.used {
            fill_round(cx + ip.x, cy + ip.y, ip.w, ip.h, 6, vt_color(ip.c));
            let dark = !matches!(ip.c, 0 | 8);
            let fg = if dark { 0x0010_1418 } else { 0x00F0_F4FA };
            let mut tx = cx + ip.x + 6;
            let ty = cy + ip.y + (ip.h - FONT_H as i32) / 2;
            for j in 0..ip.n as usize {
                text(tx, ty, &[ip.text[j]], fg);
                tx += FONT_W as i32 + 1;
            }
            if unsafe { ACT_INPUT } == input_code(a.id, k) {
                fill(tx, ty - 1, 2, FONT_H as i32 + 2, fg);
            }
        }
    }

    // 4) 旧的按行文本（兼容 T 命令）
    let mut yy = cy + 4;
    for r in 0..APP_ROWS {
        let n = a.ln[r] as usize;
        if n > 0 {
            let col = line_color(a.cl[r]);
            text(cx + 6, yy, &a.lines[r][..n], col);
        }
        yy += FONT_H as i32;
        if yy > cy + ch {
            break;
        }
    }
    reset_clip();
}

fn app_hit(x: i32, y: i32) -> Option<usize> {
    unsafe {
        for i in (0..APP_MAX).rev() {
            let a = APPS[i];
            if a.used && x >= a.x && x < a.x + a.w && y >= a.y && y < a.y + a.h {
                return Some(i);
            }
        }
    }
    None
}

// ---------------------------------------------------------------- shell


// ---------------------------------------------------------------- 窗口服务（WM API）
// 客户端 <-> 图形服务器，全部经内核 VFS 的两个字节环：
//   dev/wm   客户端写： C <id> <w> <h> <title> / T <id> <line> <color> <text> / X <id>
//   dev/wme  服务端写： M <id> <lx> <ly> <btn>   客户端读
const APP_MAX: usize = 8;
const APP_COLS: usize = 46;
const APP_ROWS: usize = 12;
const APP_RECTS: usize = 8;
const APP_TEXTS: usize = 16;
const APP_BTNS: usize = 24;
const APP_PIX: usize = 256;
const APP_SHAPES: usize = 16;
const APP_SLIDERS: usize = 8;
const APP_INPUTS: usize = 4;

/// 静态矩形（窗口局部坐标）——画面板、分隔条
/// 单像素点（窗口内容区局部坐标），给应用"在某点画一个像素"
#[derive(Clone, Copy)]
struct APix {
    used: bool,
    x: i32,
    y: i32,
    c: u8,
}

/// 快捷图案：空心矩形 / 实心矩形 / 三角形（空心或实心）
#[derive(Clone, Copy)]
struct AShape {
    used: bool,
    kind: u8, // 1 空心矩形 2 实心矩形 3 空心三角 4 实心三角
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    c: u8,
}

#[derive(Clone, Copy)]
struct ARect {
    used: bool,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    c: u8,
}

/// 文本槽：重发同一个槽号即替换内容（计算器只刷数字，不重发整个界面）
#[derive(Clone, Copy)]
struct AText {
    used: bool,
    x: i32,
    y: i32,
    scale: u8,
    c: u8,
    s: [u8; 28],
    n: u8,
}

/// 按钮：服务端负责命中测试，点中就把槽号回给客户端
#[derive(Clone, Copy)]
struct ABtn {
    used: bool,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    c: u8,
    l: [u8; 4],
    n: u8,
}

/// 横向滑块：min..max，拖动/点击都改值，服务端把新值回给客户端
#[derive(Clone, Copy)]
struct ASlider {
    used: bool,
    x: i32,
    y: i32,
    w: i32,
    min: i32,
    max: i32,
    val: i32,
    c: u8,
}

/// 输入框：服务端负责光标、退格、回车提交
#[derive(Clone, Copy)]
struct AInput {
    used: bool,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    c: u8,
    n: u8,
    cur: u8,
    text: [u8; 48],
}

#[derive(Clone, Copy)]
struct AppWin {
    used: bool,
    id: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    title: [u8; 24],
    tn: usize,
    lines: [[u8; APP_COLS]; APP_ROWS],
    ln: [u8; APP_ROWS],
    cl: [u8; APP_ROWS],
    rects: [ARect; APP_RECTS],
    texts: [AText; APP_TEXTS],
    btns: [ABtn; APP_BTNS],
    px: [APix; APP_PIX],
    shp: [AShape; APP_SHAPES],
    sld: [ASlider; APP_SLIDERS],
    inp: [AInput; APP_INPUTS],
}

impl AppWin {
    const EMPTY_RECT: ARect = ARect { used: false, x: 0, y: 0, w: 0, h: 0, c: 0 };
    const EMPTY_TEXT: AText = AText { used: false, x: 0, y: 0, scale: 1, c: 0, s: [0; 28], n: 0 };
    const EMPTY_BTN: ABtn = ABtn { used: false, x: 0, y: 0, w: 0, h: 0, c: 0, l: [0; 4], n: 0 };
    const EMPTY_PIX: APix = APix { used: false, x: 0, y: 0, c: 0 };
    const EMPTY_SHP: AShape = AShape { used: false, kind: 0, x0: 0, y0: 0, x1: 0, y1: 0, x2: 0, y2: 0, c: 0 };
    const EMPTY_SLD: ASlider = ASlider { used: false, x: 0, y: 0, w: 0, min: 0, max: 100, val: 0, c: 6 };
    const EMPTY_INP: AInput = AInput { used: false, x: 0, y: 0, w: 0, h: 0, c: 7, n: 0, cur: 0, text: [0; 48] };
    const EMPTY: AppWin = AppWin {
        used: false,
        id: 0,
        x: 0,
        y: 0,
        w: 0,
        h: 0,
        title: [0; 24],
        tn: 0,
        lines: [[0; APP_COLS]; APP_ROWS],
        ln: [0; APP_ROWS],
        cl: [0; APP_ROWS],
        rects: [AppWin::EMPTY_RECT; APP_RECTS],
        texts: [AppWin::EMPTY_TEXT; APP_TEXTS],
        btns: [AppWin::EMPTY_BTN; APP_BTNS],
        px: [AppWin::EMPTY_PIX; APP_PIX],
        shp: [AppWin::EMPTY_SHP; APP_SHAPES],
        sld: [AppWin::EMPTY_SLD; APP_SLIDERS],
        inp: [AppWin::EMPTY_INP; APP_INPUTS],
    };
}

static mut APPS: [AppWin; APP_MAX] = [AppWin::EMPTY; APP_MAX];
/// 正在拖的滑块：app*16+slot，-1 表示没有
static mut ACT_SLIDER: i32 = -1;
/// 正在输入的输入框：app*16+slot
static mut ACT_INPUT: i32 = -1;
static mut SLD_LAST: i32 = -999;

fn input_code(id: u32, k: usize) -> i32 {
    unsafe {
        for i in 0..APP_MAX {
            if APPS[i].used && APPS[i].id == id {
                return (i * 16 + k) as i32;
            }
        }
    }
    -1
}

// ---------------------------------------------------------------- VT / ANSI
const VT_PAL: [u32; 16] = [
    0x0010_1418, // 0 black
    0x00F0_4A3C, // 1 red
    0x003C_D46A, // 2 green
    0x00F2_C230, // 3 yellow
    0x0048_88F8, // 4 blue
    0x00D4_5CE8, // 5 magenta
    0x0024_C8DE, // 6 cyan
    0x00D8_DCE4, // 7 white
    0x0058_5E68, // 8 bright black
    0x00FF_7A6C, // 9 bright red
    0x006C_F08E, // 10 bright green
    0x00FF_E070, // 11 bright yellow
    0x0084_B4FF, // 12 bright blue
    0x00F0_90FF, // 13 bright magenta
    0x0078_E8F8, // 14 bright cyan
    0x00F6_F8FC, // 15 bright white
];

fn vt_color(i: u8) -> u32 {
    VT_PAL[(i & 0x0F) as usize]
}

fn vt_scroll() {
    unsafe {
        for r in 1..VT_ROWS {
            VT_CH[r - 1] = VT_CH[r];
            VT_AT[r - 1] = VT_AT[r];
        }
        let mut c = 0;
        while c < VT_COLS {
            VT_CH[VT_ROWS - 1][c] = 0;
            VT_AT[VT_ROWS - 1][c] = 0;
            c += 1;
        }
    }
}

fn vt_newline() {
    unsafe {
        VX = 0;
        VY += 1;
        if VY >= VT_ROWS {
            vt_scroll();
            VY = VT_ROWS - 1;
        }
    }
}

fn vt_put(ch: u8, col: u8) {
    unsafe {
        if VX >= VT_COLS {
            vt_newline();
        }
        VT_CH[VY][VX] = ch;
        VT_AT[VY][VX] = col;
        VX += 1;
    }
}

fn vt_erase_row(r: usize, from: usize, to: usize) {
    unsafe {
        let mut c = from;
        while c < to && c < VT_COLS {
            VT_CH[r][c] = 0;
            VT_AT[r][c] = 0;
            c += 1;
        }
    }
}

fn vt_clear() {
    unsafe {
        for r in 0..VT_ROWS {
            vt_erase_row(r, 0, VT_COLS);
        }
        VX = 0;
        VY = 0;
        VCOL = 7;
        VSTATE = 0;
        VPLEN = 0;
    }
}

fn vt_sgr() {
    unsafe {
        if VPLEN == 0 {
            VCOL = 7;
            return;
        }
        let mut i = 0;
        while i < VPLEN {
            let p = VPARAM[i];
            match p {
                0 => VCOL = 7,
                1 => VCOL |= 0x08, // 加亮
                7 => VCOL |= 0x20, // 反色
                22 => VCOL &= 0x37,
                27 => VCOL &= 0x1F,
                30..=37 => VCOL = ((p - 30) as u8) | (VCOL & 0x28),
                39 => VCOL = 7,
                90..=97 => VCOL = ((p - 90) as u8) | 0x08,
                _ => {}
            }
            i += 1;
        }
    }
}

fn vt_csi(final_byte: u8) {
    let (p0, p1, p2) = unsafe { (VPARAM[0], VPARAM[1], VPARAM[2]) };
    let a = if p0 == 0 { 1 } else { p0 as usize };
    let b = if p1 == 0 { 1 } else { p1 as usize };
    unsafe {
        match final_byte {
            b'A' => VY = VY.saturating_sub(a),
            b'B' => VY = (VY + a).min(VT_ROWS - 1),
            b'C' => VX = (VX + a).min(VT_COLS - 1),
            b'D' => VX = VX.saturating_sub(a),
            b'E' => {
                VY = (VY + a).min(VT_ROWS - 1);
                VX = 0;
            }
            b'F' => {
                VY = VY.saturating_sub(a);
                VX = 0;
            }
            b'G' => VX = (a - 1).min(VT_COLS - 1),
            b'H' | b'f' => {
                VY = (a - 1).min(VT_ROWS - 1);
                VX = (b - 1).min(VT_COLS - 1);
            }
            b'J' => match p0 {
                0 => {
                    vt_erase_row(VY, VX, VT_COLS);
                    for r in (VY + 1)..VT_ROWS {
                        vt_erase_row(r, 0, VT_COLS);
                    }
                }
                1 => {
                    for r in 0..VY {
                        vt_erase_row(r, 0, VT_COLS);
                    }
                    vt_erase_row(VY, 0, VX);
                }
                _ => {
                    for r in 0..VT_ROWS {
                        vt_erase_row(r, 0, VT_COLS);
                    }
                }
            },
            b'K' => match p0 {
                0 => vt_erase_row(VY, VX, VT_COLS),
                1 => vt_erase_row(VY, 0, VX),
                _ => vt_erase_row(VY, 0, VT_COLS),
            },
            b'm' => vt_sgr(),
            b's' => VSAVE = (VX, VY),
            b'u' => {
                VX = VSAVE.0;
                VY = VSAVE.1;
            }
            b'd' => VY = (a - 1).min(VT_ROWS - 1),
            b'L' | b'M' | b'h' | b'l' | b'r' => {}
            _ => {}
        }
    }
    let _ = p2;
}

/// 把一段字节喂给终端：这是图形服务器提供的「虚拟终端」入口
fn vt_feed(bytes: &[u8]) {
    for &b in bytes {
        unsafe {
            match VSTATE {
                0 => {
                    if b == 0x1b {
                        VSTATE = 1;
                    } else if b == b'\n' {
                        vt_newline();
                    } else if b == b'\r' {
                        VX = 0;
                    } else if b == 0x08 {
                        VX = VX.saturating_sub(1);
                    } else if b == b'\t' {
                        let next = ((VX / 8) + 1) * 8;
                        VX = next.min(VT_COLS - 1);
                    } else if b >= 0x20 && b < 0x7F {
                        vt_put(b, VCOL);
                    }
                }
                1 => {
                    // ESC 之后的引导字节
                    if b == b'[' {
                        VSTATE = 2;
                        VPLEN = 0;
                        VSEEN = false;
                        VPARAM = [0; 4];
                    } else if b == b']' {
                        VSTATE = 3;
                    } else {
                        VSTATE = 0;
                    }
                }
                2 => {
                    if b >= b'0' && b <= b'9' {
                        VSEEN = true;
                        let p = &mut VPARAM[VPLEN.min(3)];
                        *p = p.saturating_mul(10).saturating_add((b - b'0') as u16);
                    } else if b == b';' {
                        if VPLEN < 3 {
                            VPLEN += 1;
                        }
                    } else if (0x40..=0x7E).contains(&b) {
                        if VSEEN {
                            VPLEN += 1;
                        }
                        VSTATE = 0;
                        vt_csi(b);
                    }
                    // '?' 等私有前缀：忽略
                }
                _ => {
                    if b == 0x07 {
                        VSTATE = 0;
                    }
                }
            }
        }
    }
}


fn push_line(s: &[u8], color: u8) {
    // 串口同步一份，便于自动化断言（去掉 ANSI 控制序列）
    serial(b"gui: ");
    let mut plain = [0u8; SHELL_COLS];
    let mut pn = 0usize;
    let mut i = 0usize;
    while i < s.len() && pn < SHELL_COLS - 1 {
        if s[i] == 0x1b {
            while i < s.len() && !(0x40..=0x7E).contains(&s[i]) {
                i += 1;
            }
            i += 1;
            continue;
        }
        plain[pn] = s[i];
        pn += 1;
        i += 1;
    }
    serial(&plain[..pn]);
    serial(b"\n");

    unsafe {
        if color != 7 {
            VCOL = color;
        }
        let save = VCOL;
        vt_feed(s);
        vt_feed(b"\n");
        VCOL = save;
    }
}

fn push_str(s: &str, color: u8) {
    push_line(s.as_bytes(), color);
}

fn hex_str(buf: &mut [u8], mut v: u64, width: usize) {
    for i in (0..width).rev() {
        buf[i] = b"0123456789abcdef"[(v & 0xF) as usize];
        v >>= 4;
    }
}

// ---- 文件系统命令
fn fs_list_into_shell() {
    let mut idx = 0usize;
    let mut found = false;
    loop {
        let mut name = [0u8; 32];
        let r = unsafe { sys3(SYS_FS_LIST, idx as u64, name.as_mut_ptr() as u64, 32) };
        if (r as i64) < 0 {
            break;
        }
        found = true;
        let mut n = 0usize;
        while n < 32 && name[n] != 0 {
            n += 1;
        }
        let mut out = [b' '; 40];
        out[..n].copy_from_slice(&name[..n]);
        let sz = r as usize;
        let mut d = [0u8; 8];
        let mut k = 0usize;
        let mut v = sz;
        if v == 0 {
            d[0] = b'0';
            k = 1;
        }
        while v > 0 && k < 8 {
            d[k] = b'0' + (v % 10) as u8;
            v /= 10;
            k += 1;
        }
        for i in 0..k / 2 {
            d.swap(i, k - 1 - i);
        }
        let mut p = n + 1;
        for i in 0..k {
            out[p + i] = d[i];
        }
        p += k;
        out[p] = b'B';
        push_line(&out[..p + 1], 0);
        idx += 1;
    }
    if !found {
        push_str("(no files)", 2);
    }
}

fn cat_buf() -> &'static mut [u8; 4096] {
    static mut B: [u8; 4096] = [0; 4096];
    unsafe { &mut *core::ptr::addr_of_mut!(B) }
}

fn parse<'a>(s: &'a [u8]) -> (&'a [u8], &'a [u8], &'a [u8]) {
    let mut i = 0usize;
    while i < s.len() && s[i] != b' ' {
        i += 1;
    }
    let cmd = &s[..i];
    while i < s.len() && s[i] == b' ' {
        i += 1;
    }
    let mut j = i;
    while j < s.len() && s[j] != b' ' {
        j += 1;
    }
    let arg = &s[i..j];
    while j < s.len() && s[j] == b' ' {
        j += 1;
    }
    (cmd, arg, &s[j..])
}

fn run_command(cmdline: &[u8]) {
    let (cmd, arg, rest) = parse(cmdline);
    if cmd.is_empty() {
        return;
    }
    let name16 = |a: &[u8]| -> Option<([u8; 16], usize)> {
        if a.is_empty() || a.len() > 15 {
            None
        } else {
            let mut b = [0u8; 16];
            b[..a.len()].copy_from_slice(a);
            Some((b, a.len()))
        }
    };

    match cmd {
        b"help" => {
            push_str("commands: help ls cat write rm stat df net ping time ver echo clear poweroff", 2);
        }
        b"ls" => fs_list_into_shell(),
        b"cat" => {
            let (n, l) = match name16(arg) {
                Some(v) => v,
                None => {
                    push_str("usage: cat <file>", 4);
                    return;
                }
            };
            let buf = cat_buf();
            let r = unsafe { sys4(SYS_FS_READ, n.as_ptr() as u64, l as u64, buf.as_mut_ptr() as u64, buf.len() as u64) };
            if (r as i64) < 0 {
                push_str("cat: no such file", 4);
                return;
            }
            let mut off = 0usize;
            let len = r as usize;
            while off < len && off < buf.len() {
                let mut end = off;
                while end < len && buf[end] != b'\n' {
                    end += 1;
                }
                push_line(&buf[off..end], 0);
                off = end + 1;
            }
        }
        b"write" => {
            let (n, l) = match name16(arg) {
                Some(v) => v,
                None => {
                    push_str("usage: write <file> <text>", 4);
                    return;
                }
            };
            let mut data = [0u8; 1024];
            let mut dl = 0usize;
            for &b in rest {
                if dl < data.len() - 1 {
                    data[dl] = b;
                    dl += 1;
                }
            }
            data[dl] = b'\n';
            dl += 1;
            let r = unsafe { sys4(SYS_FS_WRITE, n.as_ptr() as u64, l as u64, data.as_ptr() as u64, dl as u64) };
            if (r as i64) < 0 {
                push_str("write: failed", 4);
            } else {
                push_str("ok: written", 3);
            }
        }
        b"rm" => {
            let (n, l) = match name16(arg) {
                Some(v) => v,
                None => {
                    push_str("usage: rm <file>", 4);
                    return;
                }
            };
            let r = unsafe { sys3(SYS_FS_DELETE, n.as_ptr() as u64, l as u64, 0) };
            if (r as i64) < 0 {
                push_str("rm: no such file", 4);
            } else {
                push_str("ok: removed", 3);
            }
        }
        b"stat" => {
            let (n, l) = match name16(arg) {
                Some(v) => v,
                None => {
                    push_str("usage: stat <file>", 4);
                    return;
                }
            };
            let r = unsafe { sys3(SYS_FS_STAT, n.as_ptr() as u64, l as u64, 0) };
            if (r as i64) < 0 {
                push_str("stat: no such file", 4);
            } else {
                let mut b = [0u8; 32];
                for x in b.iter_mut() {
                    *x = b' ';
                }
                let mut v = r as usize;
                let mut k = 0usize;
                let mut d = [0u8; 8];
                if v == 0 { d[0] = b'0'; k = 1; }
                while v > 0 && k < 8 {
                    d[k] = b'0' + (v % 10) as u8;
                    v /= 10;
                    k += 1;
                }
                for i in 0..k / 2 { d.swap(i, k - 1 - i); }
                for i in 0..k { b[i] = d[i]; }
                b[k] = b' ';
                b[k + 1] = b'B';
                push_line(&b[..k + 2], 0);
            }
        }
        b"df" => {
            let mut total = 0u64;
            let mut nf = 0u64;
            let mut i = 0usize;
            loop {
                let mut name = [0u8; 32];
                let r = unsafe { sys3(SYS_FS_LIST, i as u64, name.as_mut_ptr() as u64, 32) };
                if (r as i64) < 0 { break; }
                total += r as u64;
                nf += 1;
                i += 1;
            }
            let mut b = [0u8; 48];
            for x in b.iter_mut() { *x = b' '; }
            b[0] = b'f'; b[1] = b'i'; b[2] = b'l'; b[3] = b'e'; b[4] = b's'; b[5] = b' ';
            b[6] = if nf > 9 { b'9' } else { b'0' + nf as u8 };
            b[7] = b' ';
            b[8] = b'u'; b[9] = b's'; b[10] = b'e'; b[11] = b'd'; b[12] = b' ';
            let mut v = total as usize;
            let mut k = 0usize;
            let mut d = [0u8; 8];
            if v == 0 { d[0] = b'0'; k = 1; }
            while v > 0 && k < 8 { d[k] = b'0' + (v % 10) as u8; v /= 10; k += 1; }
            for i in 0..k / 2 { d.swap(i, k - 1 - i); }
            for i in 0..k { b[13 + i] = d[i]; }
            b[13 + k] = b'B';
            push_line(&b[..14 + k], 0);
        }
        b"net" | b"ping" => {
            net_probe();
            show_net_status();
        }
        b"time" => {
            update_clock();
            let (c, d) = unsafe { (CLOCK, DATE) };
            let mut b = [0u8; 32];
            b[..8].copy_from_slice(&c);
            b[8] = b' ';
            b[9..19].copy_from_slice(&d);
            push_line(&b[..19], 0);
        }
        b"ver" => {
            push_str("MICRODESK 0.2  rust microkernel  ring3 gui  /  800x600x32", 1);
        }
        b"echo" => push_line(rest, 0),
        b"clear" => vt_clear(),
        b"poweroff" => {
            push_str("bye.", 2);
            repaint();
            exit(0);
        }
        _ => {
            let mut b = [0u8; 40];
            b[..9].copy_from_slice(b"unknown: ");
            let n = cmd.len().min(31);
            b[9..9 + n].copy_from_slice(&cmd[..n]);
            push_line(&b[..9 + n], 4);
        }
    }
    unsafe { DIRTY = true; }
}

const SYS_SEND: u64 = 1;
const CAP_SH_IN: u64 = 6;
const CAP_SH_OUT: u64 = 7;
const SYS_TRY_RECV: u64 = 21;

static mut PEND: [u8; 128] = [0u8; 128];
static mut PLEN: usize = 0;

/// 把一行命令发给 bsh（C shell 进程）
fn shell_send(cmd: &[u8]) {
    let mut msg = [0u8; 64];
    let n = cmd.len().min(63);
    msg[..n].copy_from_slice(&cmd[..n]);
    unsafe {
        let r = sys3(SYS_SEND, CAP_SH_IN, msg.as_ptr() as u64, 0);
        if r != 0 { serial(b"gui: sh-send failed\n"); }
    }
}

/// 收 bsh 的输出（非阻塞），按行送进终端
fn shell_poll() {
    loop {
        let mut msg = [0u8; 64];
        let r = unsafe { sys3(SYS_TRY_RECV, CAP_SH_OUT, msg.as_ptr() as u64, 0) };
        if (r as i64) < 0 {
            break;
        }
        let mut data = [0u8; 64];
        let mut dn = 0usize;
        for &b in msg.iter() {
            if b == 0 {
                break;
            }
            data[dn] = b;
            dn += 1;
        }
        if dn == 0 {
            continue;
        }
        unsafe {
            vt_feed(&data[..dn]);
            // 串口镜像：仅用于自动化断言，逐行输出（ANSI 已剥掉）
            for &b in data[..dn].iter() {
                match VSTATE {
                    0 if b == 0x1b => VSTATE = 9,
                    9 => {
                        if (0x40..=0x7E).contains(&b) {
                            VSTATE = 0;
                        }
                    }
                    _ => {}
                }
                if VSTATE == 2 || VSTATE == 9 {
                    continue;
                }
                if b == b'\n' {
                    if PLEN > 0 {
                        serial(b"gui: ");
                        serial(&PEND[..PLEN]);
                        serial(b"\n");
                        PLEN = 0;
                    }
                } else if b < 0x20 {
                    // 控制字符不进串口
                } else if PLEN < 100 {
                    PEND[PLEN] = b;
                    PLEN += 1;
                }
            }
        }
        unsafe { DIRTY = true };
    }
}

fn is_local_cmd(cmd: &[u8]) -> bool {
    for (name, _) in [
        ("net", 0u8),
        ("clear", 0),
        ("poweroff", 0),
        ("time", 0),
        ("ver", 0),
    ] {
        if cmd.len() == name.len() && &cmd[..] == name.as_bytes() {
            return true;
        }
    }
    false
}

fn on_enter() {
    let input = unsafe { INPUT };
    let ilen = unsafe { ILEN };
    let mut line = [0u8; 80];
    let mut n = 0usize;
    for &b in b"sh> " { line[n] = b; n += 1; }
    let take = ilen.min(60);
    line[n..n + take].copy_from_slice(&input[..take]);
    n += take;
    push_line(&line[..n], 1);
    if take > 0 {
        // 本地命令（网络/时钟/关机…）留在桌面进程；其余交给 bsh（C + libcmini）
        let mut first = [0u8; 20];
        let mut fl = 0usize;
        for &b in input[..take].iter() {
            if b == b' ' {
                break;
            }
            if fl < first.len() {
                first[fl] = b;
                fl += 1;
            }
        }
        if is_local_cmd(&first[..fl]) {
            run_command(&input[..take]);
        } else {
            shell_send(&input[..take]);
            unsafe { DIRTY = true };
        }
    }
    unsafe {
        ILEN = 0;
        DIRTY = true;
    }
}

fn input_push(ch: u8) {
    unsafe {
        if ILEN < 60 {
            INPUT[ILEN] = ch;
            ILEN += 1;
            DIRTY = true;
        }
    }
}
fn input_backspace() {
    unsafe {
        if ILEN > 0 {
            ILEN -= 1;
            DIRTY = true;
        }
    }
}

// ---------------------------------------------------------------- 键盘
static MAP_LO: [u8; 128] = {
    let mut m = [0u8; 128];
    m[0x02] = b'1'; m[0x03] = b'2'; m[0x04] = b'3'; m[0x05] = b'4'; m[0x06] = b'5';
    m[0x07] = b'6'; m[0x08] = b'7'; m[0x09] = b'8'; m[0x0A] = b'9'; m[0x0B] = b'0';
    m[0x0C] = b'-'; m[0x0D] = b'=';
    m[0x10] = b'q'; m[0x11] = b'w'; m[0x12] = b'e'; m[0x13] = b'r'; m[0x14] = b't';
    m[0x15] = b'y'; m[0x16] = b'u'; m[0x17] = b'i'; m[0x18] = b'o'; m[0x19] = b'p';
    m[0x1A] = b'['; m[0x1B] = b']';
    m[0x1E] = b'a'; m[0x1F] = b's'; m[0x20] = b'd'; m[0x21] = b'f'; m[0x22] = b'g';
    m[0x23] = b'h'; m[0x24] = b'j'; m[0x25] = b'k'; m[0x26] = b'l';
    m[0x27] = b';'; m[0x28] = b'\''; m[0x29] = b'`'; m[0x2B] = b'\\';
    m[0x2C] = b'z'; m[0x2D] = b'x'; m[0x2E] = b'c'; m[0x2F] = b'v'; m[0x30] = b'b';
    m[0x31] = b'n'; m[0x32] = b'm';
    m[0x33] = b','; m[0x34] = b'.'; m[0x35] = b'/'; m[0x39] = b' ';
    m
};

static MAP_SH: [u8; 128] = {
    let mut m = [0u8; 128];
    m[0x02] = b'!'; m[0x03] = b'@'; m[0x04] = b'#'; m[0x05] = b'$'; m[0x06] = b'%';
    m[0x07] = b'^'; m[0x08] = b'&'; m[0x09] = b'*'; m[0x0A] = b'('; m[0x0B] = b')';
    m[0x0C] = b'_'; m[0x0D] = b'+';
    m[0x1A] = b'{'; m[0x1B] = b'}';
    m[0x27] = b':'; m[0x28] = b'"'; m[0x29] = b'~'; m[0x2B] = b'|';
    m[0x33] = b'<'; m[0x34] = b'>'; m[0x35] = b'?';
    m
};

fn kbd_byte(sc: u8) {
    if sc == 0xE0 {
        unsafe { EXT = true };
        return;
    }
    let released = sc & 0x80 != 0;
    let code = sc & 0x7F;
    let ext = unsafe { EXT };
    unsafe { EXT = false };

    if code == 0x2A || code == 0x36 {
        unsafe { SHIFT = !released };
        return;
    }
    if code == 0x1D {
        unsafe { CTRL = !released };
        return;
    }
    if released {
        return;
    }
    // Ctrl+W：关闭活动窗口（键盘等价于点右上角的叉号）
    if unsafe { CTRL } && code == 0x11 {
        close_active();
        return;
    }

    // 全局快捷键：F10 开/关开始菜单（与焦点无关）
    if code == 0x57 && !ext {
        // F11：轮转焦点（键盘切窗口）
        cycle_focus();
        return;
    }
    if code == 0x44 && !ext {
        unsafe {
            START_OPEN = !START_OPEN;
            DIRTY = true;
        }
        return;
    }
    if code == 0x3A && !ext {
        unsafe { CAPS = !CAPS };
        return;
    }

    // 扫描码 → 逻辑键码（与窗口协议 Y 事件的 code 一致）
    let mut ch: u8 = 0;
    if ext {
        ch = match code {
            0x48 => 0x82, // 上
            0x50 => 0x83, // 下
            0x4B => 0x80, // 左
            0x4D => 0x81, // 右
            0x1C => 10,   // 小键盘 Enter
            0x53 => 8,    // Delete 当退格用
            _ => 0,
        };
    } else {
        ch = match code {
            0x1C => 10, // Enter
            0x0E => 8,  // Backspace
            0x0F => 9,  // Tab
            0x01 => 27, // Esc
            _ => 0,
        };
        if ch == 0 {
            ch = MAP_LO[code as usize];
            if unsafe { SHIFT } {
                let sh = MAP_SH[code as usize];
                if sh != 0 {
                    ch = sh;
                }
            }
            if ch >= b'a' && ch <= b'z' && unsafe { CAPS } {
                ch = ch - 32;
            }
        }
    }
    if ch == 0 {
        return;
    }

    // Tab：在活动应用的输入框之间轮换焦点（没有活动应用时取第一个带输入框的应用）
    if ch == 9 {
        unsafe {
            let mut cand = -1i32;
            for i in 0..APP_MAX {
                if APPS[i].used {
                    for k in 0..APP_INPUTS {
                        if APPS[i].inp[k].used {
                            cand = (i * 16 + k) as i32;
                            break;
                        }
                    }
                }
                if cand >= 0 { break; }
            }
            if cand >= 0 {
                let cur = ACT_INPUT;
                let ci = (cur / 16) as usize;
                let ck = (cur % 16) as usize;
                if ci < APP_MAX && ck < APP_INPUTS {
                    for step in 1..=APP_INPUTS {
                        let k = (ck + step) % APP_INPUTS;
                        if APPS[ci].inp[k].used {
                            cand = (ci * 16 + k) as i32;
                            break;
                        }
                    }
                }
                ACT_INPUT = cand;
                DIRTY = true;
            }
        }
        return;
    }

    // 0) 输入框聚焦时，键盘先喂给输入框（光标、退格、回车提交都在服务端处理）
    if unsafe { ACT_INPUT } >= 0 {
        let code = unsafe { ACT_INPUT };
        let i = (code / 16) as usize;
        let k = (code % 16) as usize;
        if i < APP_MAX && unsafe { APPS[i].used } && k < APP_INPUTS && unsafe { APPS[i].inp[k].used } {
            if ch == 10 {
                let ip = unsafe { APPS[i].inp[k] };
                let mut t = [0u8; 48];
                let n = ip.n as usize;
                t[..n].copy_from_slice(&ip.text[..n]);
                unsafe {
                    let id = APPS[i].id;
                    wm_evt(&[id as i32, k as i32], b'E', Some(&t[..n]));
                }
            } else if ch == 8 {
                unsafe {
                    let ip = &mut APPS[i].inp[k];
                    let cur = (ip.cur as usize).min(ip.n as usize);
                    if cur > 0 {
                        let n = ip.n as usize;
                        for j in cur - 1..n - 1 {
                            ip.text[j] = ip.text[j + 1];
                        }
                        ip.n -= 1;
                        ip.cur -= 1;
                    }
                }
            } else if ch >= 32 {
                unsafe {
                    let ip = &mut APPS[i].inp[k];
                    let n = ip.n as usize;
                    if n < 47 {
                        let cur = (ip.cur as usize).min(n);
                        for j in (cur..n).rev() {
                            ip.text[j + 1] = ip.text[j];
                        }
                        ip.text[cur] = ch;
                        ip.n += 1;
                        ip.cur += 1;
                    }
                }
            }
            unsafe { DIRTY = true };
            return;
        }
    }

    // 1) 有活动应用窗口 → 键盘只给它
    if let Some(i) = active_app() {
        let id = unsafe { APPS[i].id };
        wm_appkey(id, ch);
        return;
    }
    // 2) 没有活动应用 → 只有终端活动时才进 shell 输入行
    let term_active = unsafe { ACTIVE_APP } < 0 && unsafe { FOCUS } == W_TERM;
    if !term_active {
        serial(b"gui: kbd: dropped (window not active)\n");
        return;
    }
    if ch == 10 {
        on_enter();
    } else if ch == 8 {
        input_backspace();
    } else if ch >= 32 {
        input_push(ch);
    }
}

fn poll_input() {
    let mut guard = 0u32;
    loop {
        let st = port_in(CAP_PS2, 0x64, 1);
        if st & 1 == 0 || guard > 64 {
            break;
        }
        guard += 1;
        let data = port_in(CAP_KBD, 0x60, 1) as u8;
        if st & 0x20 != 0 {
            mouse_byte(data);
        } else {
            kbd_byte(data);
        }
    }
}

// ---------------------------------------------------------------- 鼠标

// ---------------------------------------------------------------- /dev/input
/// 图形服务器把鼠标事件写进 /dev/input（文本记录，一行一条）：
///   "M <x> <y> <btn> <dx> <dy>"  位置 + 按键 + 本次位移
/// 任何用户态进程都能 open("/dev/input") 读到，从而判断点击与滑动。
static mut IN_PUB_N: u32 = 0;

fn publish_mouse(dx: i32, dy: i32) {
    unsafe {
        IN_PUB_N += 1;
        // 只发布按键变化或每 4 个位移包，避免刷爆 1 KiB 环形缓冲
        if IN_PUB_N % 4 != 0 && MOUSE_BTN == MOUSE_PREV {
            return;
        }
        let mut line = [0u8; 48];
        let mut n = 0usize;
        line[n] = b'M';
        n += 1;
        for v in [MOUSE_X, MOUSE_Y, MOUSE_BTN as i32, dx, dy] {
            line[n] = b' ';
            n += 1;
            let mut neg = v < 0;
            let mut u = if neg { (-v) as u32 } else { v as u32 };
            let mut tmp = [0u8; 6];
            let mut k = 0usize;
            loop {
                tmp[k] = b'0' + (u % 10) as u8;
                k += 1;
                u /= 10;
                if u == 0 {
                    break;
                }
            }
            if neg {
                line[n] = b'-';
                n += 1;
                neg = false;
            }
            let _ = neg;
            while k > 0 {
                k -= 1;
                line[n] = tmp[k];
                n += 1;
            }
        }
        line[n] = b'\n';
        n += 1;
        let name = b"dev/input";
        let _ = sys4(SYS_FS_WRITE, name.as_ptr() as u64, name.len() as u64, line.as_ptr() as u64, n as u64);
    }
}

fn mouse_byte(d: u8) {
    unsafe {
        let i = MOUSE_IDX;
        MOUSE_BUF[i] = d;
        MOUSE_IDX += 1;
        if MOUSE_IDX == 3 {
            MOUSE_IDX = 0;
            let b0 = MOUSE_BUF[0];
            let b1 = MOUSE_BUF[1];
            let b2 = MOUSE_BUF[2];
            if b0 & 0x08 == 0 {
                // 包头同步位丢失：整包作废并重新对齐，避免把错位字节当位移
                MOUSE_IDX = 0;
                return;
            }
            if b0 & 0x08 != 0 {
                let mut dx = b1 as i32;
                let mut dy = b2 as i32;
                if b0 & 0x10 != 0 { dx -= 256; }
                if b0 & 0x20 != 0 { dy -= 256; }
                MOUSE_X = (MOUSE_X + dx).max(0).min(SW - 1);
                MOUSE_Y = (MOUSE_Y - dy).max(0).min(SH - 1);
                MOUSE_BTN = b0 & 0x07;
                MOUSE_MOVED = true;
                publish_mouse(dx, dy);
                // 指针位置镜像到串口：自动化测试用它做闭环定位（也便于人工调试）
                PTR_N += 1;
                if PTR_N % 2 == 0 {
                    serial(b"gui: ptr x=");
                    log_num(b"", MOUSE_X);
                    serial(b" y=");
                    log_num(b"", MOUSE_Y);
                    serial(b"\n");
                }
            }
        }
    }
}

fn mouse_init() -> bool {
    // 1) 关掉两个通道，清空输出缓冲
    port_out(CAP_PS2, 0x64, 1, 0xAD);
    port_out(CAP_PS2, 0x64, 1, 0xA7);
    for _ in 0..32 {
        if port_in(CAP_PS2, 0x64, 1) & 1 == 0 {
            break;
        }
        let _ = port_in(CAP_KBD, 0x60, 1);
    }
    // 2) 改配置字节：开键盘中断(bit0)、开鼠标中断(bit1)，两个时钟都使能
    port_out(CAP_PS2, 0x64, 1, 0x20);
    let mut ok = false;
    for _ in 0..100 {
        if port_in(CAP_PS2, 0x64, 1) & 1 != 0 {
            ok = true;
            break;
        }
        sleep_ms(1);
    }
    if !ok {
        unsafe { MOUSE_OK = false };
        return false;
    }
    let mut cfg = port_in(CAP_KBD, 0x60, 1) as u8;
    cfg |= 0x03;
    cfg &= !0x30;
    port_out(CAP_PS2, 0x64, 1, 0x60);
    port_out(CAP_KBD, 0x60, 1, cfg as u64);
    // 3) 打开 aux 通道，让鼠标开始上报
    port_out(CAP_PS2, 0x64, 1, 0xA8);
    port_out(CAP_PS2, 0x64, 1, 0xD4);
    port_out(CAP_KBD, 0x60, 1, 0xF4);
    let mut ack = false;
    for _ in 0..200 {
        if port_in(CAP_PS2, 0x64, 1) & 1 != 0 {
            if port_in(CAP_KBD, 0x60, 1) as u8 == 0xFA {
                ack = true;
            }
        } else {
            sleep_ms(1);
        }
        if ack {
            break;
        }
    }
    // 4) 重新打开键盘通道，并让键盘开始扫描
    port_out(CAP_PS2, 0x64, 1, 0xAE);
    port_out(CAP_KBD, 0x60, 1, 0xF4);
    let mut kack = false;
    for _ in 0..200 {
        if port_in(CAP_PS2, 0x64, 1) & 1 != 0 {
            if port_in(CAP_KBD, 0x60, 1) as u8 == 0xFA {
                kack = true;
            }
        } else {
            sleep_ms(1);
        }
        if kack {
            break;
        }
    }
    unsafe { MOUSE_OK = ack };
    serial(if kack { b"gui: kbd enabled\n" } else { b"gui: kbd no ack\n" });
    ack
}

// ---------------------------------------------------------------- NE2000
const NIC_BASE: u64 = 0x300;

fn ni(reg: u64) -> u8 {
    port_in(CAP_NIC, NIC_BASE + reg, 1) as u8
}
fn no(reg: u64, v: u8) {
    port_out(CAP_NIC, NIC_BASE + reg, 1, v as u64);
}
fn ni16(reg: u64) -> u16 {
    port_in(CAP_NIC, NIC_BASE + reg, 2) as u16
}
fn no16(reg: u64, v: u16) {
    port_out(CAP_NIC, NIC_BASE + reg, 2, v as u64);
}

const CR: u64 = 0x00;
const PSTART: u64 = 0x01;
const PSTOP: u64 = 0x02;
const BNRY: u64 = 0x03;
const TPSR: u64 = 0x04;
const TBCR0: u64 = 0x05;
const TBCR1: u64 = 0x06;
const ISR: u64 = 0x07;
const RSAR0: u64 = 0x08;
const RSAR1: u64 = 0x09;
const RBCR0: u64 = 0x0A;
const RBCR1: u64 = 0x0B;
const RCR: u64 = 0x0C;
const TCR: u64 = 0x0D;
const DCR: u64 = 0x0E;
const IMR: u64 = 0x0F;

const CR_STA: u8 = 0x02;
const CR_STOP: u8 = 0x01;
const CR_TX: u8 = 0x04;
const CR_RD0: u8 = 0x08;
const CR_RD1: u8 = 0x10;
const CR_PS0: u8 = 0x20;
const CR_PS1: u8 = 0x40;

fn nic_reset() {
    no(CR, CR_STOP | CR_PS0);
    let _ = ni(CR);
    sleep_ms(2);
    no(CR, CR_STOP | CR_PS0);
    no(ISR, 0xFF);
    no(CR, CR_STOP | CR_PS0);
}

fn nic_init() -> bool {
    // 先看总线上有没有设备：写 CR 再读回低 3 位
    no(CR, CR_STOP | CR_PS0);
    let cr = ni(CR);
    if cr == 0xFF || (cr & 0x07) == 0 {
        return false;
    }
    nic_reset();

    // page 1：MAC + 接收环
    no(CR, CR_STOP | CR_PS0 | CR_PS1);
    let mac = unsafe { NET_MAC };
    for i in 0..6 {
        no(0x01 + i as u64, mac[i]);
    }
    no(0x07, 0x47); // CURR = PSTART + 1
    for i in 0..8 {
        no(0x08 + i, 0);
    }

    // page 0
    no(CR, CR_STOP);
    no(RBCR0, 0);
    no(RBCR1, 0);
    no(RCR, 0x04); // 接收广播
    no(TCR, 0x02);
    no(DCR, 0x48); // 8 位传输 + FIFO
    no(PSTART, 0x46);
    no(PSTOP, 0x80);
    no(BNRY, 0x46);
    no(IMR, 0x00);
    no(ISR, 0xFF);
    no(CR, CR_STA);

    // 回读 PAR（page 1）确认寄存器可写
    no(CR, CR_STOP | CR_PS0 | CR_PS1);
    let mut back = [0u8; 6];
    for i in 0..6 { back[i] = ni(0x01 + i as u64); }
    no(CR, CR_STA);
    serial(b"gui: net: par=");
    let mut hb = [0u8; 18];
    for i in 0..6 {
        hb[i * 3] = b"0123456789abcdef"[(back[i] >> 4) as usize];
        hb[i * 3 + 1] = b"0123456789abcdef"[(back[i] & 0xF) as usize];
        if i < 5 { hb[i * 3 + 2] = b':'; }
    }
    serial(&hb[..17]);
    serial(b"\n");
    let bn = ni(BNRY);
    // bnry 调试已移除

    let mut bb = [0u8; 2];
    bb[0] = b"0123456789abcdef"[(bn >> 4) as usize];
    bb[1] = b"0123456789abcdef"[(bn & 0xF) as usize];
    serial(&bb);
    serial(b"\n");

    unsafe { NET_NIC = true };
    true
}

fn wait_tx(timeout: u32) -> bool {
    for _ in 0..timeout {
        let isr = ni(ISR);
        if isr & 0x02 != 0 {
            no(ISR, 0x02);
            return true;
        }
        if isr & 0x04 != 0 {
            no(ISR, 0x04);
            return false;
        }
    }
    false
}

fn nic_tx(frame: &[u8]) -> bool {
    if !unsafe { NET_NIC } {
        return false;
    }
    let len = frame.len();
    if len == 0 || len > 1500 {
        return false;
    }
    no(CR, CR_STA | CR_RD1);
    no(RSAR0, 0x00);
    no(RSAR1, 0x40);
    no(RBCR0, (len & 0xFF) as u8);
    no(RBCR1, (len >> 8) as u8);
    no(CR, CR_STA | CR_RD1);
    for &b in frame {
        no(0x10, b);
    }
    // 等远程 DMA 完成
    for _ in 0..10000 {
        if ni(ISR) & 0x40 != 0 {
            break;
        }
    }
    no(ISR, 0x40);
    no(CR, CR_STA);
    no(TPSR, 0x40);
    no(TBCR0, (len & 0xFF) as u8);
    no(TBCR1, (len >> 8) as u8);
    no(CR, CR_STA | CR_TX);
    let ok = wait_tx(200000);
    if ok {
        unsafe { NET_TX_FRAMES += 1 };
    }
    ok
}

/// 读一个接收帧，返回 (ethertype, 帧长度)；数据在 NET_BUF 里。
fn nic_rx() -> Option<(u16, usize)> {
    if !unsafe { NET_NIC } {
        return None;
    }
    let isr = ni(ISR);
    if isr & 0x01 == 0 {
        return None;
    }
    // BNRY 指向"已经读掉的最后一页"，下一帧从 BNRY+1 开始
    let mut bndry = ni(BNRY).wrapping_add(1);
    if bndry >= 0x80 {
        bndry = 0x46;
    }
    // 读 4 字节头
    no(RSAR0, 0x00);
    no(RSAR1, bndry);
    no(RBCR0, 4);
    no(RBCR1, 0);
    no(CR, CR_STA | CR_RD0);
    let status = ni(0x10);
    let next = ni(0x10);
    let cntlo = ni(0x10);
    let cnthi = ni(0x10);
    no(CR, CR_STA);
    let count = (cntlo as usize) | ((cnthi as usize) << 8);
    if count < 4 || count > 1600 || next < 0x46 || next > 0x80 {
        serial(b"gui: rx bad hdr st=");
        let mut hb = [0u8; 6];
        hb[0] = b'0' + ((status as u32 / 100) % 10) as u8;
        hb[1] = b'0' + ((status as u32 / 10) % 10) as u8;
        hb[2] = b'0' + (status as u32 % 10) as u8;
        hb[3] = b' ';
        hb[4] = b'0' + (next / 10) as u8;
        hb[5] = b'0' + (next % 10) as u8;
        serial(&hb);
        serial(b" cnt=");
        let mut cb = [0u8; 5];
        cb[0] = b'0' + ((count / 1000) % 10) as u8;
        cb[1] = b'0' + ((count / 100) % 10) as u8;
        cb[2] = b'0' + ((count / 10) % 10) as u8;
        cb[3] = b'0' + (count % 10) as u8;
        serial(&cb);
        serial(b"\n");
        no(ISR, 0x01);
        return None;
    }
    let len = count - 4;
    // 读数据
    no(RSAR0, 0x04);
    no(RSAR1, bndry);
    no(RBCR0, (len & 0xFF) as u8);
    no(RBCR1, ((len >> 8) & 0xFF) as u8);
    no(CR, CR_STA | CR_RD0);
    unsafe {
        let buf = core::ptr::addr_of_mut!(NET_BUF) as *mut u8;
        for i in 0..len {
            let b = ni(0x10);
            core::ptr::write_volatile(buf.add(i), b);
        }
    }
    no(CR, CR_STA);
    no(BNRY, next.wrapping_sub(1));
    no(ISR, 0x01);
    unsafe { NET_RX_FRAMES += 1 };
    let ether = unsafe {
        let buf = core::ptr::addr_of!(NET_BUF) as *const u8;
        u16::from_be_bytes([
            core::ptr::read_volatile(buf.add(12)),
            core::ptr::read_volatile(buf.add(13)),
        ])
    };
    if status & 0x01 == 0 {
        return None;
    }
    Some((ether, len))
}

fn net_buf_copy(dst: &mut [u8], src: *const u8, n: usize) {
    unsafe {
        for i in 0..n.min(dst.len()) {
            dst[i] = core::ptr::read_volatile(src.add(i));
        }
    }
}

fn send_arp_request() {
    let mut f = [0u8; 60];
    let mac = unsafe { NET_MAC };
    for i in 0..6 {
        f[i] = 0xFF; // 广播
    }
    for i in 0..6 {
        f[6 + i] = mac[i];
    }
    f[12] = 0x08;
    f[13] = 0x06;
    f[14] = 0x00; f[15] = 0x01; // ethernet
    f[16] = 0x08; f[17] = 0x00; // ip
    f[18] = 6; f[19] = 4;
    f[20] = 0x00; f[21] = 0x01; // request
    for i in 0..6 { f[22 + i] = mac[i]; }
    f[28] = 10; f[29] = 0; f[30] = 2; f[31] = 15; // 10.0.2.15
    for i in 0..6 { f[32 + i] = 0; }
    f[38] = 10; f[39] = 0; f[40] = 2; f[41] = 2; // 10.0.2.2 网关
    nic_tx(&f);
}

fn send_icmp_echo() {
    let mut f = [0u8; 74];
    let mac = unsafe { NET_MAC };
    let gw = unsafe { NET_GW_MAC };
    for i in 0..6 { f[i] = gw[i]; }
    for i in 0..6 { f[6 + i] = mac[i]; }
    f[12] = 0x08;
    f[13] = 0x00;
    // IPv4
    f[14] = 0x45;
    f[15] = 0x00;
    let total: u16 = 60;
    f[16] = (total >> 8) as u8;
    f[17] = total as u8;
    f[18] = 0x12; f[19] = 0x34;
    f[20] = 0x00; f[21] = 0x00; // flags
    f[22] = 64;  // ttl
    f[23] = 1;   // icmp
    f[24] = 0; f[25] = 0; // checksum (filled below)
    f[26] = 10; f[27] = 0; f[28] = 2; f[29] = 15;
    f[30] = 10; f[31] = 0; f[32] = 2; f[33] = 2;
    // IP 头校验
    let mut sum: u32 = 0;
    let mut i = 14;
    while i < 34 {
        sum += ((f[i] as u32) << 8) | f[i + 1] as u32;
        i += 2;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    let ck = !(sum as u16);
    f[24] = (ck >> 8) as u8;
    f[25] = ck as u8;
    // ICMP
    f[34] = 8; f[35] = 0;
    f[36] = 0; f[37] = 0;
    f[38] = 0x12; f[39] = 0x34; // id
    f[40] = 0x00; f[41] = 0x01; // seq
    for k in 0..32 {
        f[42 + k] = b'a' + (k as u8 % 26);
    }
    let mut sum2: u32 = 0;
    let mut i = 34;
    while i < 74 {
        sum2 += ((f[i] as u32) << 8) | f[i + 1] as u32;
        i += 2;
    }
    while sum2 >> 16 != 0 {
        sum2 = (sum2 & 0xFFFF) + (sum2 >> 16);
    }
    let ck2 = !(sum2 as u16);
    f[36] = (ck2 >> 8) as u8;
    f[37] = ck2 as u8;
    nic_tx(&f);
}

// ---------------------------------------------------------------- IPv4 / UDP / TCP
const MY_IP: [u8; 4] = [10, 0, 2, 15];
const TCP_PORT: u16 = 80;
const UDP_PORT: u16 = 7;

static mut TCP_STATE: u8 = 0; // 0 closed / 1 listen / 2 syn_rcvd / 3 established / 4 fin_wait
static mut TCP_PEER_IP: [u8; 4] = [0; 4];
static mut TCP_PEER_PORT: u16 = 0;
static mut TCP_ISS: u32 = 0x0001_0000;
static mut TCP_SND_NXT: u32 = 0;
static mut TCP_RCV_NXT: u32 = 0;
static mut TCP_SERVED: u32 = 0;
static mut UDP_SERVED: u32 = 0;
static mut IP_ID: u16 = 0x2000;

fn ck_sum(data: &[u8], init: u32) -> u16 {
    let mut sum = init;
    let mut i = 0usize;
    while i + 1 < data.len() {
        sum += ((data[i] as u32) << 8) | data[i + 1] as u32;
        i += 2;
    }
    if i < data.len() {
        sum += (data[i] as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

fn pseudo_sum(src: [u8; 4], dst: [u8; 4], proto: u8, l4len: u16) -> u32 {
    let mut sum = 0u32;
    sum += ((src[0] as u32) << 8) | src[1] as u32;
    sum += ((src[2] as u32) << 8) | src[3] as u32;
    sum += ((dst[0] as u32) << 8) | dst[1] as u32;
    sum += ((dst[2] as u32) << 8) | dst[3] as u32;
    sum += proto as u32;
    sum += l4len as u32;
    sum
}

/// 组装 ethernet + IPv4 并发送（不足 60 字节按以太网最小帧补齐）
fn ip4_send(dst_mac: [u8; 6], dst_ip: [u8; 4], proto: u8, l4: &[u8]) {
    let mut f = [0u8; 1600];
    f[0..6].copy_from_slice(&dst_mac);
    let mac = unsafe { NET_MAC };
    f[6..12].copy_from_slice(&mac);
    f[12] = 0x08;
    f[13] = 0x00;
    let total = (20 + l4.len()) as u16;
    f[14] = 0x45;
    f[15] = 0x00;
    f[16..18].copy_from_slice(&total.to_be_bytes());
    let id = unsafe {
        IP_ID = IP_ID.wrapping_add(1);
        IP_ID
    };
    f[18..20].copy_from_slice(&id.to_be_bytes());
    f[20] = 0x40; // DF
    f[21] = 0x00;
    f[22] = 64;
    f[23] = proto;
    f[26..30].copy_from_slice(&MY_IP);
    f[30..34].copy_from_slice(&dst_ip);
    let ck = ck_sum(&f[14..34], 0);
    f[24..26].copy_from_slice(&ck.to_be_bytes());
    f[34..34 + l4.len()].copy_from_slice(l4);
    let flen = (14 + 20 + l4.len()).max(60);
    nic_tx(&f[..flen.min(1500)]);
}

fn tcp_send(flags: u8, seq: u32, ack: u32, payload: &[u8]) {
    let peer_ip = unsafe { TCP_PEER_IP };
    let peer_port = unsafe { TCP_PEER_PORT };
    let mut seg = [0u8; 20 + 160];
    let n = payload.len().min(160);
    seg[0..2].copy_from_slice(&TCP_PORT.to_be_bytes());
    seg[2..4].copy_from_slice(&peer_port.to_be_bytes());
    seg[4..8].copy_from_slice(&seq.to_be_bytes());
    seg[8..12].copy_from_slice(&ack.to_be_bytes());
    seg[12] = 5 << 4;
    seg[13] = flags;
    seg[14..16].copy_from_slice(&1024u16.to_be_bytes());
    seg[18..20].copy_from_slice(&0u16.to_be_bytes());
    seg[20..20 + n].copy_from_slice(&payload[..n]);
    let len = (20 + n) as u16;
    let ck = ck_sum(&seg[..20 + n], pseudo_sum(MY_IP, peer_ip, 6, len));
    seg[16..18].copy_from_slice(&ck.to_be_bytes());
    ip4_send(unsafe { NET_GW_MAC }, peer_ip, 6, &seg[..20 + n]);
}

fn udp_send(dst_ip: [u8; 4], dst_port: u16, src_port: u16, payload: &[u8]) {
    let mut seg = [0u8; 8 + 128];
    let n = payload.len().min(128);
    seg[0..2].copy_from_slice(&src_port.to_be_bytes());
    seg[2..4].copy_from_slice(&dst_port.to_be_bytes());
    let ulen = (8 + n) as u16;
    seg[4..6].copy_from_slice(&ulen.to_be_bytes());
    seg[8..8 + n].copy_from_slice(&payload[..n]);
    let ck = ck_sum(&seg[..8 + n], pseudo_sum(MY_IP, dst_ip, 17, ulen));
    let ck = if ck == 0 { 0xFFFF } else { ck };
    seg[6..8].copy_from_slice(&ck.to_be_bytes());
    ip4_send(unsafe { NET_GW_MAC }, dst_ip, 17, &seg[..8 + n]);
}

fn nb(off: usize) -> u8 {
    unsafe {
        let b = core::ptr::addr_of!(NET_BUF) as *const u8;
        if off < 1600 {
            core::ptr::read_volatile(b.add(off))
        } else {
            0
        }
    }
}

fn nb16(off: usize) -> u16 {
    ((nb(off) as u16) << 8) | nb(off + 1) as u16
}

fn nb32(off: usize) -> u32 {
    ((nb(off) as u32) << 24) | ((nb(off + 1) as u32) << 16) | ((nb(off + 2) as u32) << 8) | nb(off + 3) as u32
}

/// ARP 请求 → 回 ARP 应答（slirp 主动连我们之前要先解析 MAC）
fn arp_input(len: usize) {
    if len < 42 {
        return;
    }
    let op = nb16(20);
    if op != 1 {
        return;
    }
    let tip = [nb(38), nb(39), nb(40), nb(41)];
    if tip != MY_IP {
        return;
    }
    let mut f = [0u8; 60];
    let mac = unsafe { NET_MAC };
    for i in 0..6 {
        f[i] = nb(6 + i); // 目的：请求者
    }
    for i in 0..6 {
        f[6 + i] = mac[i];
    }
    f[12] = 0x08;
    f[13] = 0x06;
    f[14] = 0x00; f[15] = 0x01;
    f[16] = 0x08; f[17] = 0x00;
    f[18] = 6; f[19] = 4;
    f[20] = 0x00; f[21] = 0x02; // reply
    for i in 0..6 {
        f[22 + i] = mac[i];
    }
    for i in 0..4 {
        f[28 + i] = MY_IP[i];
    }
    for i in 0..6 {
        f[32 + i] = nb(22 + i); // 请求者 MAC
    }
    for i in 0..4 {
        f[38 + i] = nb(28 + i); // 请求者 IP
    }
    nic_tx(&f);
}

fn serial_line(parts: &[&[u8]]) {
    serial(b"gui: ");
    for p in parts {
        serial(p);
    }
    serial(b"\n");
}

fn tcp_input(l4: usize, total_len: usize) {
    let sport = nb16(l4);
    let dport = nb16(l4 + 2);
    if dport != TCP_PORT {
        return;
    }
    let seq = nb32(l4 + 4);
    let flags = nb(l4 + 13);
    let doff = ((nb(l4 + 12) >> 4) as usize) * 4;
    let ihl = ((nb(14) & 0x0F) as usize) * 4;
    let data_len = total_len.saturating_sub(ihl + doff);

    let state = unsafe { TCP_STATE };
    let fin = flags & 0x01 != 0;
    let syn = flags & 0x02 != 0;
    let ack = flags & 0x10 != 0;

    if syn && !ack {
        unsafe {
            TCP_PEER_IP = [nb(26), nb(27), nb(28), nb(29)];
            TCP_PEER_PORT = sport;
            TCP_ISS = TCP_ISS.wrapping_add(0x1000);
            TCP_SND_NXT = TCP_ISS + 1;
            TCP_RCV_NXT = seq + 1;
            TCP_STATE = 2;
        }
        tcp_send(0x12, unsafe { TCP_ISS }, seq + 1, &[]);
        {
            let mut ipbuf = [0u8; 16];
            let n = ip_text(unsafe { TCP_PEER_IP }, &mut ipbuf);
            serial(b"gui: tcp: SYN from ");
            serial(&ipbuf[..n]);
            serial(b" -> SYN+ACK\n");
        }
        return;
    }
    if state == 2 && ack && !syn {
        unsafe { TCP_STATE = 3 };
        serial_line(&[b"tcp: established"]);
        return;
    }
    if state != 3 && state != 2 {
        return;
    }
    if data_len > 0 {
        unsafe {
            TCP_RCV_NXT = seq + data_len as u32;
        }
        tcp_send(0x10, unsafe { TCP_SND_NXT }, seq + data_len as u32, &[]);
        // 取前 32 字节看看是不是 HTTP 请求
        let mut head = [0u8; 16];
        for i in 0..16 {
            head[i] = nb(l4 + doff + i);
        }
        if &head[..4] == b"GET " || &head[..4] == b"HEAD" || &head[..4] == b"POST" {
            let n = unsafe {
                TCP_SERVED += 1;
                TCP_SERVED
            };
            let mut body = [0u8; 192];
            let mut bl = 0usize;
            for &b in b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\nServer: microdesk\r\n\r\nMICRODESK tcp server ok / served=" {
                if bl < body.len() { body[bl] = b; bl += 1; }
            }
            if bl < body.len() { body[bl] = b'0' + (n % 10) as u8; bl += 1; }
            if bl < body.len() { body[bl] = b'\n'; bl += 1; }
            let snd = unsafe { TCP_SND_NXT };
            tcp_send(0x18, snd, seq + data_len as u32, &body[..bl]);
            unsafe {
                TCP_SND_NXT = snd + bl as u32;
                TCP_STATE = 4;
            }
            tcp_send(0x11, unsafe { TCP_SND_NXT }, seq + data_len as u32, &[]);
            unsafe { TCP_SND_NXT += 1 };
            {
                let mut a = [0u8; 3];
                let la = dec3(n, &mut a);
                let mut c = [0u8; 3];
                let lc = dec3(bl as u32, &mut c);
                serial(b"gui: tcp: GET served #");
                serial(&a[..la]);
                serial(b" (");
                serial(&c[..lc]);
                serial(b" bytes)\n");
            }
        }
        return;
    }
    if state == 4 && ack {
        unsafe {
            TCP_STATE = 1;
            TCP_PEER_PORT = 0;
        }
        serial_line(&[b"tcp: closed, back to listen"]);
        return;
    }
    if fin {
        unsafe { TCP_RCV_NXT = seq + 1 };
        tcp_send(0x10, unsafe { TCP_SND_NXT }, seq + 1, &[]);
        unsafe { TCP_STATE = 1 };
    }
}

static mut APP_PEND: u32 = 0;
static mut APP_NET_REQ: u32 = 0;
static mut APP_NET_RSP: u32 = 0;

// ---------------------------------------------------------------- netd: 通用 TCP 引擎（远程）
const MAXC: usize = 4;
#[derive(Clone, Copy)]
struct Conn {
    used: bool,
    token: u8,
    state: u8, // 1=synsent 2=established 3=closed
    ip: [u8; 4],
    port: u16,
    lport: u16,
    seq: u32,
    ack: u32,
    req: u32,
    rx: [u8; 256],
    rxlen: usize,
    tx: [u8; 256],
    txlen: usize,
}
const CEMPTY: Conn = Conn {
    used: false, token: 0, state: 0, ip: [0; 4], port: 0, lport: 0,
    seq: 0, ack: 0, req: 0, rx: [0; 256], rxlen: 0, tx: [0; 256], txlen: 0,
};
static mut CONNS: [Conn; MAXC] = [CEMPTY; MAXC];
static mut LISTEN_PORTS: [u16; 2] = [0; 2];
static mut ACC_Q: [u8; 4] = [0; 4];
static mut ACC_N: usize = 0;
static mut CONN_ISS: u32 = 0x0002_0000;

fn tcp_seg(ip: [u8; 4], port: u16, lport: u16, seq: u32, ack: u32, flags: u8, data: &[u8]) {
    let mut seg = [0u8; 20 + 96];
    let n = data.len().min(96);
    seg[0..2].copy_from_slice(&lport.to_be_bytes());
    seg[2..4].copy_from_slice(&port.to_be_bytes());
    seg[4..8].copy_from_slice(&seq.to_be_bytes());
    seg[8..12].copy_from_slice(&ack.to_be_bytes());
    seg[12] = 5 << 4;
    seg[13] = flags;
    seg[14..16].copy_from_slice(&1024u16.to_be_bytes());
    seg[20..20 + n].copy_from_slice(&data[..n]);
    let len = (20 + n) as u16;
    let ck = ck_sum(&seg[..20 + n], pseudo_sum(MY_IP, ip, 6, len));
    seg[16..18].copy_from_slice(&ck.to_be_bytes());
    ip4_send(unsafe { NET_GW_MAC }, ip, 6, &seg[..20 + n]);
}

fn conn_slot(token: u8) -> Option<usize> {
    unsafe {
        for i in 0..MAXC {
            if CONNS[i].used && CONNS[i].token == token {
                return Some(i);
            }
        }
    }
    None
}

fn netd_tcp_input(l4: usize, total_len: usize) -> bool {
    let sport = nb16(l4);
    let dport = nb16(l4 + 2);
    let seq = nb32(l4 + 4);
    let ack = nb32(l4 + 8);
    let flags = nb(l4 + 13);
    let doff = ((nb(l4 + 12) >> 4) as usize) * 4;
    let ihl = ((nb(14) & 0x0F) as usize) * 4;
    let dlen = total_len.saturating_sub(ihl + doff).min(96);
    let mut payload = [0u8; 96];
    for i in 0..dlen {
        payload[i] = nb(l4 + doff + i);
    }
    let syn = flags & 0x02 != 0;
    let ackf = flags & 0x10 != 0;
    let fin = flags & 0x01 != 0;
    let src = [nb(26), nb(27), nb(28), nb(29)];

    if syn && !ackf {
        let listening = unsafe { LISTEN_PORTS[0] == dport || LISTEN_PORTS[1] == dport };
        if !listening {
            return false;
        }
        unsafe {
            for i in 0..MAXC {
                if !CONNS[i].used {
                    let iss = CONN_ISS;
                    CONN_ISS = CONN_ISS.wrapping_add(0x1000);
                    CONNS[i] = Conn {
                        used: true, token: (i as u8) + 1, state: 2,
                        ip: src, port: sport, lport: dport,
                        seq: iss.wrapping_add(1), ack: seq.wrapping_add(1),
                        req: 0, rx: [0; 256], rxlen: 0, tx: [0; 256], txlen: 0,
                    };
                    let t = CONNS[i];
                    tcp_seg(src, sport, dport, iss, seq.wrapping_add(1), 0x12, &[]);
                    if ACC_N < 4 { ACC_Q[ACC_N] = t.token; ACC_N += 1; }
                    serial(b"netd: tcp: accepted SYN, SYN+ACK sent\n");
                    return true;
                }
            }
        }
        return true;
    }

    let mut idx = MAXC;
    unsafe {
        for i in 0..MAXC {
            if CONNS[i].used && CONNS[i].port == sport && CONNS[i].lport == dport && CONNS[i].ip == src {
                idx = i;
                break;
            }
        }
    }
    if idx == MAXC {
        return false;
    }
    let c = unsafe { CONNS[idx] };

    if c.state == 1 && syn && ackf {
        unsafe {
            CONNS[idx].ack = seq.wrapping_add(1);
            CONNS[idx].state = 2;
        }
        tcp_seg(c.ip, c.port, c.lport, c.seq, seq.wrapping_add(1), 0x10, &[]);
        let (txbuf, txlen, snd) = unsafe { (CONNS[idx].tx, CONNS[idx].txlen, CONNS[idx].seq) };
        if txlen > 0 {
            tcp_seg(c.ip, c.port, c.lport, snd, seq.wrapping_add(1), 0x18, &txbuf[..txlen]);
            unsafe {
                CONNS[idx].seq = CONNS[idx].seq.wrapping_add(txlen as u32);
                CONNS[idx].txlen = 0;
            }
        }
        serial(b"netd: tcp: connect established\n");
        return true;
    }
    if c.state == 2 {
        if dlen > 0 {
            unsafe {
                let mut k = 0;
                while k < dlen && CONNS[idx].rxlen < 256 {
                    let p = CONNS[idx].rxlen;
                    CONNS[idx].rx[p] = payload[k];
                    CONNS[idx].rxlen += 1;
                    k += 1;
                }
                CONNS[idx].ack = seq.wrapping_add(dlen as u32);
            }
            tcp_seg(c.ip, c.port, c.lport, c.seq, seq.wrapping_add(dlen as u32), 0x10, &[]);
        }
        if fin {
            tcp_seg(c.ip, c.port, c.lport, c.seq, seq.wrapping_add(1), 0x11, &[]);
            unsafe { CONNS[idx].used = false };
        }
        return true;
    }
    true
}

fn netq_release(id: u32) {
    if id == 0 { return; }
    let _ = unsafe { sys4(SYS_NET_DONE, id as u64, 0xFFFF_FFFF_8000_0000u64, 0, 0) };
}

fn netq_done_id(id: u32, status: i32, data: &[u8]) {
    if id == 0 {
        return;
    }
    let _ = unsafe { sys4(SYS_NET_DONE, id as u64, status as u64, data.as_ptr() as u64, data.len() as u64) };
    serial(b"netd: tcp: request done\n");
}

fn netd_tcp_op(id: u32, op: u32, a: u32, b: u32, data: &[u8]) -> bool {
    match op {
        2 => {
            // CONNECT: a=ip b=port
            let ip = [(a >> 24) as u8, (a >> 16) as u8, (a >> 8) as u8, a as u8];
            let mut slot = MAXC;
            unsafe {
                for i in 0..MAXC {
                    if !CONNS[i].used {
                        slot = i;
                        break;
                    }
                }
            }
            if slot == MAXC {
                netq_done_id(id, -1, b"");
                return true;
            }
            let iss = unsafe {
                let v = CONN_ISS;
                CONN_ISS = CONN_ISS.wrapping_add(0x1000);
                v
            };
            let token = if data.len() > 0 { data[0] } else { (slot as u8) + 1 };
            unsafe {
                CONNS[slot] = Conn {
                    used: true, token, state: 1,
                    ip, port: b as u16, lport: 41000 + slot as u16,
                    seq: iss.wrapping_add(1), ack: 0,
                    req: 0, rx: [0; 256], rxlen: 0, tx: [0; 256], txlen: 0,
                };
            }
            tcp_seg(ip, b as u16, 41000 + slot as u16, iss, 0, 0x02, &[]);
            serial(b"netd: tcp: SYN sent\n");
            netq_release(id);
            true
        }
        3 => {
            // SEND: a=token
            if let Some(i) = conn_slot(a as u8) {
                let c = unsafe { CONNS[i] };
                if c.state == 1 {
                    unsafe {
                        let l = CONNS[i].txlen;
                        let take = data.len().min(256 - l);
                        CONNS[i].tx[l..l + take].copy_from_slice(&data[..take]);
                        CONNS[i].txlen = l + take;
                    }
                } else if c.state == 2 {
                    tcp_seg(c.ip, c.port, c.lport, c.seq, c.ack, 0x18, data);
                    unsafe { CONNS[i].seq = CONNS[i].seq.wrapping_add(data.len() as u32) };
                }
            }
            netq_release(id);
            true
        }
        4 => {
            // RECV: a=token
            if let Some(i) = conn_slot(a as u8) {
                let n = unsafe { CONNS[i].rxlen };
                if n == 0 {
                    netq_done_id(id, -11, b"");
                } else {
                    let mut d = [0u8; 128];
                    let take = n.min(128);
                    unsafe {
                        d[..take].copy_from_slice(&CONNS[i].rx[..take]);
                        let rest = CONNS[i].rxlen - take;
                        for k in 0..rest { CONNS[i].rx[k] = CONNS[i].rx[take + k]; }
                        CONNS[i].rxlen = rest;
                    }
                    netq_done_id(id, 0, &d[..take]);
                }
            } else {
                netq_done_id(id, -1, b"");
            }
            true
        }
        5 => {
            // LISTEN: b=port
            unsafe {
                if LISTEN_PORTS[0] == 0 { LISTEN_PORTS[0] = b as u16; }
                else { LISTEN_PORTS[1] = b as u16; }
            }
            netq_release(id);
            true
        }
        6 => {
            // ACCEPT
            let tok = unsafe {
                if ACC_N > 0 {
                    ACC_N -= 1;
                    let t = ACC_Q[0];
                    for k in 0..ACC_N { ACC_Q[k] = ACC_Q[k + 1]; }
                    t
                } else { 0 }
            };
            if tok == 0 { netq_done_id(id, -11, b""); } else { netq_done_id(id, tok as i32, b""); }
            true
        }
        7 => {
            if let Some(i) = conn_slot(a as u8) { unsafe { CONNS[i].used = false }; }
            netq_release(id);
            true
        }
        _ => false,
    }
}

fn app_net_poll() {
    let mut req = [0u8; 20 + 96];
    let n = unsafe { sys3(SYS_NET_TAKE, req.as_mut_ptr() as u64, req.len() as u64, 0) } as i64;
    if n < 20 {
        return;
    }
    let id = u32::from_le_bytes([req[0], req[1], req[2], req[3]]);
    let op = u32::from_le_bytes([req[4], req[5], req[6], req[7]]);
    let a = u32::from_le_bytes([req[8], req[9], req[10], req[11]]);
    let b = u32::from_le_bytes([req[12], req[13], req[14], req[15]]);
    let len = (u32::from_le_bytes([req[16], req[17], req[18], req[19]]) as usize).min(96);
    unsafe { APP_NET_REQ += 1 };
    serial_line(&[b"netd: app request id=", &[b'0' + (id % 10) as u8][..], b" op=", &[b'0' + (op % 10) as u8][..], b"\n"]);
    if netd_tcp_op(id, op, a, b, &req[20..20 + len]) {
        return;
    }
    match op {
        0 => {
            // 探测网关
            let ok = unsafe { NET_PING_OK };
            let msg: &[u8] = if ok { b"gateway 10.0.2.2 reachable" } else { b"gateway unreachable" };
            let st = if ok { 1 } else { 0 };
            net_done(id, st, msg);
        }
        1 => {
            // UDP 发送；回复在 udp_input 里匹配完成后回填
            let ip = [(a >> 24) as u8, (a >> 16) as u8, (a >> 8) as u8, a as u8];
            udp_send(ip, b as u16, APP_PORT, &req[20..20 + len]);
            unsafe { APP_PEND = id };
            serial(b"netd: udp sent, waiting reply\n");
        }
        _ => {
            net_done(id, -1, b"bad op");
        }
    }
}

fn net_done(id: u32, status: i32, payload: &[u8]) {
    let _ = unsafe { sys4(SYS_NET_DONE, id as u64, status as u64, payload.as_ptr() as u64, payload.len() as u64) };
    unsafe { APP_NET_RSP += 1 };
    serial_line(&[b"netd: reply id=", &[b'0' + (id % 10) as u8][..], b" status=", &[b'0' + (status & 3) as u8][..], b"\n"]);
}

fn udp_input(l4: usize, total_len: usize) {
    let sport = nb16(l4);
    let dport = nb16(l4 + 2);
    let ulen = nb16(l4 + 4) as usize;
    if ulen < 8 {
        return;
    }
    if dport == APP_PORT {
        let pend = unsafe { APP_PEND };
        if pend == 0 {
            return;
        }
        let n = ulen.saturating_sub(8).min(128);
        let mut payload = [0u8; 128];
        for i in 0..n {
            payload[i] = nb(l4 + 8 + i);
        }
        unsafe { APP_PEND = 0 };
        net_done(pend, 0, &payload[..n]);
        return;
    }
    if dport != UDP_PORT {
        return;
    }
    let ihl = ((nb(14) & 0x0F) as usize) * 4;
    let n = ulen.saturating_sub(8).min(total_len.saturating_sub(ihl + 8)).min(128);
    let mut payload = [0u8; 128];
    for i in 0..n {
        payload[i] = nb(l4 + 8 + i);
    }
    let src = [nb(26), nb(27), nb(28), nb(29)];
    udp_send(src, sport, UDP_PORT, &payload[..n]);
    let c = unsafe {
        UDP_SERVED += 1;
        UDP_SERVED
    };
    serial_line(&[b"udp: echo ", &[b'0' + (n / 10) as u8, b'0' + (n % 10) as u8][..], b" bytes to peer (total ", &[b'0' + (c % 10) as u8][..], b")"]);
}

/// 每轮主循环调用：收帧 → ARP / IPv4(TCP/UDP)

/// 把小整数格式化成十进制（最多 3 位），返回有效长度
fn dec3(v: u32, out: &mut [u8; 3]) -> usize {
    if v >= 100 {
        out[0] = b'0' + ((v / 100) % 10) as u8;
        out[1] = b'0' + ((v / 10) % 10) as u8;
        out[2] = b'0' + (v % 10) as u8;
        3
    } else if v >= 10 {
        out[0] = b'0' + ((v / 10) % 10) as u8;
        out[1] = b'0' + (v % 10) as u8;
        2
    } else {
        out[0] = b'0' + (v % 10) as u8;
        1
    }
}

/// IPv4 点分十进制文本
fn ip_text(ip: [u8; 4], out: &mut [u8; 16]) -> usize {
    let mut n = 0usize;
    for i in 0..4 {
        let mut t = [0u8; 3];
        let l = dec3(ip[i] as u32, &mut t);
        for j in 0..l {
            out[n] = t[j];
            n += 1;
        }
        if i < 3 {
            out[n] = b'.';
            n += 1;
        }
    }
    n
}

fn net_service() {
    for _ in 0..4 {
        let (ether, len) = match nic_rx() {
            Some(v) => v,
            None => break,
        };
        if ether == 0x0806 {
            arp_input(len);
            continue;
        }
        if ether != 0x0800 || len < 34 {
            continue;
        }
        let proto = nb(23);
        let total = nb16(16) as usize;
        let ihl = ((nb(14) & 0x0F) as usize) * 4;
        if ihl < 20 || len < 14 + ihl {
            continue;
        }
        let l4 = 14 + ihl;
        let dst = [nb(30), nb(31), nb(32), nb(33)];
        if dst != MY_IP {
            continue;
        }
        if proto == 6 {
            if !netd_tcp_input(l4, total) {
                tcp_input(l4, total);
            }
        } else if proto == 17 {
            udp_input(l4, total);
        }
    }
}

fn net_probe() {
    if !nic_init() {
        unsafe {
            NET_STATUS = [0; 16];
            NET_STATUS[..14].copy_from_slice(b"nic: not found");
        }
        serial(b"gui: net: no nic\n");
        return;
    }
    serial(b"gui: net: ne2000 ready\n");
    unsafe {
        NET_STATUS = [0; 16];
        NET_STATUS[..16].copy_from_slice(b"ne2000 10.0.2.15");
    }
    send_arp_request();
    // 等 ARP 应答
    let mut got = false;
    for _ in 0..200 {
        for _ in 0..8 {
            if let Some((eth, len)) = nic_rx() {
                serial(b"gui: rx eth=0x");
                let mut hb = [0u8; 4];
                hb[0] = b"0123456789abcdef"[((eth >> 12) & 0xF) as usize];
                hb[1] = b"0123456789abcdef"[((eth >> 8) & 0xF) as usize];
                hb[2] = b"0123456789abcdef"[((eth >> 4) & 0xF) as usize];
                hb[3] = b"0123456789abcdef"[(eth & 0xF) as usize];
                serial(&hb);
                serial(b" len=");
                let mut lb = [0u8; 4];
                lb[0] = b'0' + ((len / 1000) % 10) as u8;
                lb[1] = b'0' + ((len / 100) % 10) as u8;
                lb[2] = b'0' + ((len / 10) % 10) as u8;
                lb[3] = b'0' + (len % 10) as u8;
                serial(&lb);
                serial(b"\n");
                if eth == 0x0806 {
                    let mut op = [0u8; 2];
                    unsafe {
                        let b = core::ptr::addr_of!(NET_BUF) as *const u8;
                        net_buf_copy(&mut op, b.add(20), 2);
                    }
                    if u16::from_be_bytes(op) == 2 {
                        let mut sha = [0u8; 6];
                        unsafe {
                            let b = core::ptr::addr_of!(NET_BUF) as *const u8;
                            net_buf_copy(&mut sha, b.add(22), 6);
                        }
                        unsafe { NET_GW_MAC = sha };
                        got = true;
                        break;
                    }
                }
            }
        }
        if got {
            break;
        }
        sleep_ms(5);
    }
    unsafe { NET_ARP_OK = got };
    if got {
        serial(b"gui: net: arp reply from 10.0.2.2\n");
        let gw = unsafe { NET_GW_MAC };
        let mut b = [0u8; 17];
        for i in 0..6 {
            b[i * 3] = b"0123456789abcdef"[(gw[i] >> 4) as usize];
            b[i * 3 + 1] = b"0123456789abcdef"[(gw[i] & 0xF) as usize];
            if i < 5 { b[i * 3 + 2] = b':'; }
        }
        serial(b"gui: net: gw mac = ");
        serial(&b[..17]);
        serial(b"\n");
    } else {
        serial(b"gui: net: arp timeout\n");
    }

    if got {
        send_icmp_echo();
        let mut ok = false;
        for _ in 0..200 {
            for _ in 0..8 {
                if let Some((eth, _)) = nic_rx() {
                    if eth == 0x0800 {
                        let mut typ = [0u8; 1];
                        let mut icmp = [0u8; 2];
                        unsafe {
                            let b = core::ptr::addr_of!(NET_BUF) as *const u8;
                            net_buf_copy(&mut typ, b.add(23), 1);
                            net_buf_copy(&mut icmp, b.add(34), 2);
                        }
                        if typ[0] == 1 && icmp[0] == 0 {
                            ok = true;
                            break;
                        }
                    }
                }
            }
            if ok { break; }
            sleep_ms(5);
        }
        unsafe {
        NET_PING_OK = ok;
        TCP_STATE = 1; // 开始监听 TCP 80 / UDP 7
    }
    serial(b"gui: net: listening on tcp/80 and udp/7\n");
        if ok {
            serial(b"gui: net: icmp echo reply ok\n");
        } else {
            serial(b"gui: net: icmp timeout\n");
        }
    }
}

fn show_net_status() {
    let mut b = [0u8; 48];
    b[0] = b'n';
    b[1] = b'e';
    b[2] = b't';
    b[3] = b':';
    b[4] = b' ';
    if unsafe { NET_NIC } {
        b[5] = b'u'; b[6] = b'p'; b[7] = b' '; b[8] = b' ';
    } else {
        b[5] = b'd'; b[6] = b'o'; b[7] = b'w'; b[8] = b'n';
    }
    let mut n = 9usize;
    if unsafe { NET_ARP_OK } {
        for &c in b"arp ok" { b[n] = c; n += 1; }
    } else {
        for &c in b"arp none" { b[n] = c; n += 1; }
    }
    b[n] = b' '; n += 1;
    if unsafe { NET_PING_OK } {
        for &c in b"icmp ok" { b[n] = c; n += 1; }
    } else {
        for &c in b"icmp none" { b[n] = c; n += 1; }
    }
    for &c in b" tcp=" { b[n] = c; n += 1; }
    let t = unsafe { TCP_SERVED };
    b[n] = b'0' + (t % 10) as u8; n += 1;
    for &c in b" udp=" { b[n] = c; n += 1; }
    let u = unsafe { UDP_SERVED };
    b[n] = b'0' + (u % 10) as u8; n += 1;
    push_line(&b[..n], 3);
}

// ---------------------------------------------------------------- 点击处理
fn window_at(x: i32, y: i32) -> Option<usize> {
    for z in (0..WIN_COUNT).rev() {
        let idx = unsafe { ZORDER[z] };
        let w = unsafe { WINS[idx] };
        if w.open && x >= w.x && x < w.x + w.w && y >= w.y && y < w.y + w.h {
            return Some(idx);
        }
    }
    None
}

fn bring_to_front(idx: usize) {
    focus_builtin(idx);
}

fn start_menu_hit(x: i32, y: i32) -> Option<usize> {
    if !unsafe { START_OPEN } {
        return None;
    }
    let w = 252;
    let h = 24 + 6 * 34 + 56;
    let yy = TASKBAR_Y - h - 8;
    if x < 10 || x >= 10 + w || y < yy || y >= yy + h {
        return None;
    }
    let item = (y - (yy + 26)) / 34;
    if y >= yy + 26 && item < 6 {
        return Some(item as usize);
    }
    // 样式行
    let sy = yy + 26 + 6 * 34 + 4;
    if y >= sy - 6 && y < sy + 20 {
        for k in 0..4 {
            let sx = 10 + 70 + k as i32 * 40;
            if x >= sx - 2 && x < sx + 34 {
                return Some(100 + k);
            }
        }
    }
    None
}

fn slider_hit(i: usize, lx: i32, ly: i32) -> Option<usize> {
    unsafe {
        for k in 0..APP_SLIDERS {
            let sl = APPS[i].sld[k];
            if sl.used && ly >= sl.y - 8 && ly <= sl.y + 20 && lx >= sl.x - 8 && lx <= sl.x + sl.w + 8 {
                return Some(k);
            }
        }
    }
    None
}

fn input_hit(i: usize, lx: i32, ly: i32) -> Option<usize> {
    unsafe {
        for k in 0..APP_INPUTS {
            let ip = APPS[i].inp[k];
            if ip.used && lx >= ip.x && lx < ip.x + ip.w && ly >= ip.y && ly < ip.y + ip.h {
                return Some(k);
            }
        }
    }
    None
}

/// 按鼠标 x 更新滑块值，返回新值
fn slider_set(i: usize, k: usize, lx: i32) -> i32 {
    unsafe {
        let sl = &mut APPS[i].sld[k];
        let off = (lx - sl.x).max(0).min(sl.w);
        let rng = sl.max - sl.min;
        let val = sl.min + (rng as i64 * off as i64 / sl.w.max(1) as i64) as i32;
        sl.val = val.max(sl.min).min(sl.max);
        sl.val
    }
}

fn on_click(x: i32, y: i32) {
    serial(b"gui: click x=");
    log_num(b"", x);
    serial(b" y=");
    log_num(b"", y);
    serial(b"\n");
    // 应用窗口优先（层叠在最上）
    if let Some(i) = app_hit(x, y) {
        let a = unsafe { APPS[i] };
        // 右上角叉号：直接关窗（不需要先激活）
        if hit_close(x, y, a.x, a.y, a.w) {
            close_app(i);
            return;
        }
        // 非活动窗口：这一下只用于激活，不投递给客户端
        if unsafe { ACTIVE_APP } != i as i32 {
            focus_app(i);
            return;
        }
        // 标题栏：拖动窗口（服务端移动，客户端毫无感知）
        if y >= a.y && y < a.y + 40 {
            unsafe {
                DRAG_APP = i as i32;
                DRAG_DX = x - a.x;
                DRAG_DY = y - a.y;
            }
            return;
        }
        let lx = x - a.x - 12;
        let ly = y - a.y - 40;
        // 按钮命中测试（窗口局部坐标）
        let mut hit: Option<usize> = None;
        for r in 0..APP_BTNS {
            let b = a.btns[r];
            if b.used && lx >= b.x && lx < b.x + b.w && ly >= b.y && ly < b.y + b.h {
                hit = Some(r);
                break;
            }
        }
        match hit {
            Some(slot) => wm_key(a.id, slot, lx, ly),
            None => {
                if let Some(k) = slider_hit(i, lx, ly) {
                    unsafe { ACT_SLIDER = (i * 16 + k) as i32 };
                    let v = slider_set(i, k, lx);
                    wm_evt(&[a.id as i32, k as i32, v], b'S', None);
                    unsafe { DIRTY = true };
                    return;
                }
                if let Some(k) = input_hit(i, lx, ly) {
                    unsafe { ACT_INPUT = (i * 16 + k) as i32 };
                    let ip = unsafe { APPS[i].inp[k] };
                    let mut t = [0u8; 48];
                    let n = ip.n as usize;
                    t[..n].copy_from_slice(&ip.text[..n]);
                    wm_evt(&[a.id as i32, k as i32], b'F', Some(&t[..n]));
                    unsafe { DIRTY = true };
                    return;
                }
                unsafe { ACT_INPUT = -1 };
                wm_event(a.id, lx, ly, 1)
            }
        }
        unsafe { DIRTY = true };
        return;
    }
    // 开始菜单
    if let Some(item) = start_menu_hit(x, y) {
        unsafe { START_OPEN = false };
        match item {
            0 => open_window(W_TERM),
            1 => open_window(W_FILES),
            2 => open_window(W_NET),
            3 => open_window(W_TASKS),
            4 => {
                open_window(W_TERM);
                push_str("MICRODESK 0.3 / rust microkernel / 31 syscalls", 1);
                push_str("gui: 800x600x32 framebuffer via MAP_DEVICE", 2);
                push_str("disk: ATA + AHCI + NVMe (fat16/fat32/exfat)", 2);
                push_str("net: NE2000 + ARP/ICMP/UDP/TCP", 2);
            }
            t if t >= 100 => {
                unsafe { THEME = t - 100; DIRTY = true; }
            }
            _ => {
                push_str("bye.", 2);
                repaint();
                exit(0);
            }
        }
        unsafe { DIRTY = true };
        return;
    }
    // 任务栏
    if y >= TASKBAR_Y {
        if x >= 10 && x < 64 {
            unsafe { START_OPEN = !START_OPEN };
            unsafe { DIRTY = true };
            return;
        }
        let mut bx = 76;
        for i in 0..WIN_COUNT {
            if unsafe { WINS[i].open } {
                if x >= bx && x < bx + 108 {
                    bring_to_front(i);
                    return;
                }
                bx += 116;
            }
        }
        return;
    }
    if unsafe { START_OPEN } {
        unsafe { START_OPEN = false };
        unsafe { DIRTY = true };
    }
    // 窗口
    if let Some(idx) = window_at(x, y) {
        let ww = unsafe { (WINS[idx].x, WINS[idx].y, WINS[idx].w) };
        if hit_close(x, y, ww.0, ww.1, ww.2) {
            close_window(idx);
            return;
        }
        if unsafe { ACTIVE_APP } >= 0 {
            focus_builtin(idx);   // 从应用窗口切回内建：先激活，吞掉这次点击
            return;
        }
        if unsafe { FOCUS } != idx {
            focus_builtin(idx);
            return;
        }
        let w = unsafe { WINS[idx] };
        if y < w.y + 32 {
            unsafe {
                DRAG_WIN = idx as i32;
                DRAG_DX = x - w.x;
                DRAG_DY = y - w.y;
            }
        } else {
            builtin_click(idx);
            unsafe { DIRTY = true };
        }
    } else {
        unsafe { START_OPEN = false };
    }
}


fn builtin_click(idx: usize) {
    let mw = unsafe { WINS[idx] };
    let mx = unsafe { MOUSE_X };
    let my = unsafe { MOUSE_Y };
    let cx = mw.x + 12;
    let cy = mw.y + 40;
    if idx == W_FILES {
        let lw = 94;
        let dbx = cx + (mw.w - 24) - 44;
        let dby = cy - 2;
        if mx >= dbx && mx < dbx + 40 && my >= dby && my < dby + 16 {
            let vol = unsafe { FM_VOL };
            let nl = unsafe { FM_NAMELEN };
            if nl == 0 { return; }
            let nm = unsafe { FM_NAME };
            let r = if vol == 0 {
                unsafe { sys3(SYS_FS_DELETE, nm.as_ptr() as u64, nl as u64, 0) as i64 }
            } else {
                let packed = ((vol as u64) << 8) | nl as u64;
                unsafe { sys3(SYS_FS_VDELETE, packed, nm.as_ptr() as u64, 0) as i64 }
            };
            unsafe {
                FM_MSGLEN = 0;
                let ok = r >= 0;
                let pre: &[u8] = if ok { b"deleted " } else { b"delete failed " };
                for &b in pre { if FM_MSGLEN < 10 { FM_MSG[FM_MSGLEN] = b; FM_MSGLEN += 1; } }
                for k in 0..nl.min(20) { if FM_MSGLEN < 38 { FM_MSG[FM_MSGLEN] = nm[k]; FM_MSGLEN += 1; } }
                FM_SEL = 0; FM_OFF = 0; FM_NAMELEN = 0; FM_SIZE = 0;
            }
            return;
        }
        if mx >= cx && mx < cx + lw && my >= cy + 18 {
            let v = ((my - cy - 18) / 17) as usize;
            if v <= vol_total() {
                unsafe {
                    FM_VOL = v;
                    FM_SEL = 0;
                    FM_OFF = 0;
                    FM_NAMELEN = 0;
                }
            }
            return;
        }
        let fx = cx + lw + 10;
        if mx >= fx && my >= cy + 18 {
            let i = unsafe { FM_OFF } + ((my - cy - 18) / 16) as usize;
            if i < unsafe { FM_N } {
                let mut nm = [0u8; 32];
                let vol = unsafe { FM_VOL };
                let r = fm_list(vol, i, &mut nm);
                let nl = str_len(&nm);
                let sz = if vol == 0 {
                    unsafe { sys3(SYS_FS_STAT, nm.as_ptr() as u64, nl as u64, 0) as i64 }
                } else {
                    let packed = ((vol as u64) << 8) | nl as u64;
                    unsafe { sys3(SYS_FS_VSTAT, packed, nm.as_ptr() as u64, 0) as i64 }
                };
                fm_open(vol, &nm[..nl]);
                unsafe {
                    FM_SEL = i;
                    FM_SIZE = sz.max(0);
                    FM_NAMELEN = nl;
                    for k in 0..nl { FM_NAME[k] = nm[k]; }
                }
                let _ = r;
            }
        }
        return;
    }
    if idx == W_TASKS && my >= cy {
        let row = ((my - cy) / 16) as i32 - 1;
        if row >= 0 && (row as usize) < unsafe { TM_ROWS } {
            unsafe { TM_SEL = row };
        }
    }
}

fn open_window(idx: usize) {
    unsafe {
        WINS[idx].open = true;
        DIRTY = true;
    }
    bring_to_front(idx);
}

fn close_hov_at(x: i32, y: i32) -> i32 {
    unsafe {
        for i in (0..APP_MAX).rev() {
            let a = APPS[i];
            if a.used && hit_close(x, y, a.x, a.y, a.w) {
                return 100 + i as i32;
            }
        }
        for z in (0..WIN_COUNT).rev() {
            let idx = ZORDER[z];
            let w = WINS[idx];
            if w.open && hit_close(x, y, w.x, w.y, w.w) {
                return idx as i32;
            }
        }
    }
    -1
}

fn handle_mouse_buttons() {
    let btn = unsafe { MOUSE_BTN };
    let prev = unsafe { MOUSE_PREV };
    if btn != prev {
        if btn & 1 != 0 && prev & 1 == 0 {
            on_click(unsafe { MOUSE_X }, unsafe { MOUSE_Y });
        }
        if btn & 1 == 0 && prev & 1 != 0 {
            unsafe {
                DRAG_WIN = -1;
                DRAG_APP = -1;
            }
        }
        unsafe { MOUSE_PREV = btn };
    }
    // 拖动内建窗口
    let drag = unsafe { DRAG_WIN };
    if drag >= 0 && btn & 1 != 0 {
        let idx = drag as usize;
        unsafe {
            let nx = MOUSE_X - DRAG_DX;
            let ny = MOUSE_Y - DRAG_DY;
            WINS[idx].x = nx.max(-40).min(SW - 80);
            WINS[idx].y = ny.max(0).min(TASKBAR_Y - 40);
            DIRTY = true;
        }
    }
    // 拖动应用窗口（服务端负责，客户端只管画内容）
    let da = unsafe { DRAG_APP };
    if da >= 0 && btn & 1 != 0 {
        let i = da as usize;
        unsafe {
            let nx = MOUSE_X - DRAG_DX;
            let ny = MOUSE_Y - DRAG_DY;
            APPS[i].x = nx.max(-40).min(SW - 80);
            APPS[i].y = ny.max(0).min(TASKBAR_Y - 40);
            DIRTY = true;
        }
    }
    // 拖动滑块：按住左键时按 x 连续改值
    if unsafe { MOUSE_BTN } != 0 && unsafe { ACT_SLIDER } >= 0 {
        let code = unsafe { ACT_SLIDER };
        let i = (code / 16) as usize;
        let k = (code % 16) as usize;
        if i < APP_MAX && unsafe { APPS[i].used } && k < APP_SLIDERS && unsafe { APPS[i].sld[k].used } {
            let lx = unsafe { MOUSE_X - APPS[i].x - 12 };
            let v = slider_set(i, k, lx);
            unsafe {
                if v != SLD_LAST {
                    SLD_LAST = v;
                    let id = APPS[i].id;
                    wm_evt(&[id as i32, k as i32, v], b'S', None);
                    DIRTY = true;
                }
            }
        }
    }
    // 关闭按钮的 hover 高亮：进出按钮时强制整屏重绘一次
    let hov = close_hov_at(unsafe { MOUSE_X }, unsafe { MOUSE_Y });
    if hov != unsafe { CLOSE_HOV } {
        unsafe {
            CLOSE_HOV = hov;
            DIRTY = true;
        }
    }
    // hover：活动窗口收到鼠标移动（节流，避免刷爆事件环）
    if let Some(i) = active_app() {
        unsafe {
            if MOUSE_X != MAPX || MOUSE_Y != MAPY {
                MOVE_N += 1;
                if MOVE_N % 3 == 0 {
                    MAPX = MOUSE_X;
                    MAPY = MOUSE_Y;
                    let a = APPS[i];
                    wm_move(a.id, MOUSE_X - a.x - 12, MOUSE_Y - a.y - 40, MOUSE_BTN);
                }
            }
        }
    }
}

// ---------------------------------------------------------------- 主循环
fn init_fb() -> bool {
    let va = unsafe { sys3(SYS_MAP_DEVICE, CAP_FB, 0x4010_0000, 0) };
    if (va as i64) < 0 {
        serial(b"gui: MAP_DEVICE framebuffer failed\n");
        return false;
    }
    let mut info = [0u64; 3];
    let mut raw = [0u8; 24];
    let r = unsafe { sys3(SYS_FB_INFO, raw.as_mut_ptr() as u64, 0, 0) };
    if (r as i64) < 0 {
        serial(b"gui: FB_INFO failed\n");
        return false;
    }
    info[0] = u64::from_le_bytes([raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7]]);
    let pitch = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]) as usize;
    let w = u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]) as i32;
    let h = u32::from_le_bytes([raw[16], raw[17], raw[18], raw[19]]) as i32;
    if info[0] == 0 || pitch == 0 || w <= 0 || h <= 0 || pitch / 4 < w as usize {
        serial(b"gui: bad framebuffer geometry\n");
        return false;
    }
    let delta = (info[0] & 0xFFF) as usize;
    unsafe {
        FB = (va as *mut u32).add(delta / 4);
        // PITCH 以 u32 为单位（pitch 是字节步长）
        PITCH = pitch / 4;
        SW = w;
        SH = h;
        CLIP = (0, 0, w, h);
    }
    true
}

pub fn gui_main() -> ! {
    serial(b"gui: enter\n");
    if !init_fb() {
        serial(b"gui: no usable framebuffer, exiting\n");
        exit(3);
    }
    load_sys_label();
    {
        let mut b = [0u8; 40];
        let prefix = b"gui: framebuffer 800x600x32 ready\n";
        let n = prefix.len();
        b[..n].copy_from_slice(prefix);
        serial(&b[..n]);
    }
    // 帧缓冲读写自检（MMIO 可写且能读回）
    unsafe {
        let p = FB;
        core::ptr::write_volatile(p.add(1 * PITCH + 1), 0x00FF00FFu32);
        let back = core::ptr::read_volatile(p.add(1 * PITCH + 1));
        if back != 0x00FF00FF {
            serial(b"gui: fb mmio FAIL\n");
        } else {
            serial(b"gui: fb mmio ok\n");
        }
    }
    // 先铺一层黑，避免 GRUB 的残留画面
    fill(0, 0, unsafe { SW }, unsafe { SH }, 0);

    {
        // 鼠标初始化可能和 driver 进程抢 PS/2 控制器：失败就重试
        let mut ok = false;
        for _ in 0..3 {
            if mouse_init() {
                ok = true;
                break;
            }
            sleep_ms(30);
        }
        if ok {
            serial(b"gui: mouse init ok\n");
        } else {
            serial(b"gui: mouse init failed\n");
        }
    }
    update_clock();
    {
        // 整行一次写出，避免和别的进程的串口输出交错
        let (c, d) = unsafe { (CLOCK, DATE) };
        let mut line = [b' '; 40];
        line[..12].copy_from_slice(b"gui: clock= ");
        line[12..22].copy_from_slice(&d);
        line[22] = b'T';
        line[23..31].copy_from_slice(&c);
        line[31] = b'\n';
        serial(&line[..32]);
    }
    net_probe();

    serial(b"gui: ready\n");

    repaint();

    shell_poll();
    loop {
        let r = unsafe { sys3(SYS_IRQ_WAIT, CAP_KBD_IRQ, 4, 0) };
        if (r as i64) == -1 {
            // 键盘线被别的进程占着（driver 还在跑）：退化成轮询 PS/2 端口
            sleep_ms(10);
        } else if (r as i64) > 0 {
            unsafe {
                sys4(SYS_IRQ_ACK, CAP_KBD_IRQ, 0, 0, 0);
            }
        }
        shell_poll();
        wm_poll();
        net_service();
        app_net_poll();
        poll_input();
        handle_mouse_buttons();
        if unsafe { MOUSE_MOVED } {
            cursor_paint();
            unsafe { MOUSE_MOVED = false };
        }
        if update_clock() {
            unsafe { DIRTY = true };
        }
        if unsafe { DIRTY } {
            repaint();
        }
    }
}
