//! 线性帧缓冲（来自 multiboot2 framebuffer 标签），供 GUI 进程通过 SYS_FB_INFO 读取。

use crate::mb2::FbInfo;

static mut FB: Option<FbInfo> = None;

pub fn init(fb: Option<FbInfo>) {
    unsafe {
        FB = fb;
    }
}

pub fn info() -> Option<FbInfo> {
    unsafe { FB }
}
