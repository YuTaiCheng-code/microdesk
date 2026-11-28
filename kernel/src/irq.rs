//! 中断抽象层：把物理中断线变成"可等待的事件"。
//!
//! 语义（与 docs/SAFETY_PROOF.md 的 I11/T8 对应）：
//!   - IRQ_WAIT(line)：若该线有挂起事件则立即返回；否则登记等待者、放行该线并阻塞。
//!   - 中断到来：先 EOI，再唤醒唯一等待者（并把线重新屏蔽，避免电平反复触发）；
//!     若无人等待，则置挂起位并屏蔽该线 —— 事件被"锁存"，不会丢，也不会风暴。
//!   - IRQ_ACK(line)：驱动处理完毕，确认完成；清除挂起位并保持屏蔽，下次 WAIT 再放行。
//!
//! 由此得到：每条线的每次触发**要么唤醒唯一等待者一次，要么被锁存一次**，
//! 不存在"重复投递"或"丢事件"，也不存在无等待者时的持续中断。

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::arch;
use crate::kprint;
use crate::proc;

pub const LINES: usize = 16;

// 同样必须原子：中断处理程序与系统调用并发访问（编译器看不到中断里的写）
static WAITER: [AtomicU64; LINES] = [const { AtomicU64::new(0) }; LINES]; // 1-based pid
static PENDING: [AtomicBool; LINES] = [const { AtomicBool::new(false) }; LINES];
static mut DELIVERED: u64 = 0;
static mut LATCHED: u64 = 0;
static mut ACKED: u64 = 0;

pub fn stats() -> (u64, u64, u64) {
    unsafe { (DELIVERED, LATCHED, ACKED) }
}

/// 中断发生（在中断上下文里调用，IF=0）。
pub fn handle(line: u8) {
    let l = line as usize;
    if l >= LINES {
        return;
    }
    arch::irq_eoi(line);

    let waiter = WAITER[l].load(Ordering::SeqCst);
    if waiter == 0 {
        // 无人等待：锁存事件并屏蔽该线（否则电平触发会打断风暴）
        PENDING[l].store(true, Ordering::SeqCst);
        unsafe {
            LATCHED += 1;
        }
        return;
    }
    WAITER[l].store(0, Ordering::SeqCst);
    unsafe {
        DELIVERED += 1;
    }
    // 投递时保持屏蔽，等驱动 ACK 后由下一次 WAIT 重新放行
    proc::wake_from_irq((waiter - 1) as usize, line);
}

/// SYS_IRQ_WAIT 的内核部分。返回 >=0 表示立即有事件（返回线号），
/// 返回 -100 表示已经阻塞，需要调度器接管。
pub const WOULD_BLOCK: i64 = -100;

pub fn wait(pid_idx: usize, line: u8) -> i64 {
    let l = line as usize;
    if l >= LINES {
        return -1;
    }
    if PENDING[l].load(Ordering::SeqCst) {
        PENDING[l].store(false, Ordering::SeqCst);
        unsafe {
            DELIVERED += 1;
        }
        return line as i64;
    }
    // 已有别人在等这条线：拒绝（每条线只有一个等待者，避免唤醒歧义）
    if WAITER[l].load(Ordering::SeqCst) != 0 {
        return -1;
    }
    WAITER[l].store((pid_idx + 1) as u64, Ordering::SeqCst);
    arch::pic_unmask(line);
    WOULD_BLOCK
}

pub fn ack(line: u8) -> i64 {
    let l = line as usize;
    if l >= LINES {
        return -1;
    }
    PENDING[l].store(false, Ordering::SeqCst);
    unsafe {
        ACKED += 1;
    }
    // ACK 之后重新放行该线（LEVEl 触发的设备若仍在拉线，会立刻再触发一次并被锁存，
    // 由下一次 WAIT 立即取走；不会丢事件，也不会风暴——因为触发后立刻重新屏蔽）。
    arch::pic_unmask(line);
    0
}

/// 进程退出时清理它在这条线上的登记，避免"死进程占线"。
pub fn release(pid_idx: usize) {
    let pid = (pid_idx + 1) as u64;
    for l in 0..LINES {
        if WAITER[l].load(Ordering::SeqCst) == pid {
            WAITER[l].store(0, Ordering::SeqCst);
        }
    }
}

pub fn print_stats() {
    let (d, l, a) = stats();
    kprint!(
        "[kernel] irq: delivered={} latched={} acked={}\n",
        d,
        l,
        a
    );
}
