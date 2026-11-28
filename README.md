# MICRODESK

一个用 Rust 写的 x86_64 图形操作系统。GRUB 引导，内核跑在高特权层，桌面、窗口服务、Shell、应用全部在 ring3。

严格说它**不是微内核**：文件系统、进程调度、驱动发现、IPC 核心都在内核里，只有图形与网络协议栈这类"重活"被推到用户态，用能力约束的通道访问硬件。按分类更接近**混合内核（hybrid kernel）**——和 Windows NT、XNU 的思路一致，而不是 L4/seL4 那种把文件系统也搬到用户态的纯微内核。

![MICRODESK 桌面](docs/desktop.png)

*桌面：计算器、画图板、Windows 风格记事本、文件管理器、终端同屏。*

## 下载

预编译 ISO：[Releases](https://github.com/YuTaiCheng-code/microdesk/releases) → `microdesk-*-x86_64.iso`

```bash
qemu-system-x86_64 -cdrom microdesk-0.1.0-x86_64.iso -m 256
```

## 截图

| 记事本（白底 + 菜单栏/状态栏） | 画图板 |
| --- | --- |
| ![Notepad](docs/notepad.png) | ![Paint](docs/paint.png) |

## 现在能做什么

- **启动到桌面**：VBE 800×600×32 线性帧缓冲，任务栏、开始菜单、时钟、可拖动/可关闭的窗口。
- **窗口服务在用户态**（`gui` 进程）：窗口创建、标题栏、焦点、事件队列、位图画布、文字/矩形/椭圆/线条原语，客户端通过 `dev/wm`（请求）和 `dev/wme`（事件）通信。
- **终端 + Shell**：`bsh` 是独立的 ring3 进程，C 写的 bash 风格 shell，支持内建命令、管道、`fork`/`wait`/`execve`。
- **应用**：计算器（`calc`）、画图板（`paint`，带调色板/线宽/工具，画布由窗口服务持有）、记事本（`note`，Windows 记事本样式，可带文件名参数打开指定文件）。
- **文件系统**：系统盘 FAT16（ATA PIO），支持多级目录、8.3 短名、读写删除；另有 AHCI(SATA) 与 NVMe(exFAT) 通路。
- **网络**：用户态协议栈，ARP/ICMP/UDP/TCP 与 socket 接口。
- **进程与内存**：每进程独立地址空间（四级页表）、16KiB 内核栈、能力槽授权、抢占式调度（PIT 100Hz）。
- **动态链接（实验性）**：内核按 `PT_DYNAMIC` 装载 ET_DYN 共享对象，处理 `R_X86_64_RELATIVE/GLOB_DAT/JUMP_SLOT`；用户态自己解析 `.dynsym` 做 `dlsym`。示例库 `lib/dl/hello.c` 编出 `HELLO.SO` 放在系统盘，`dyn` 应用开机即调用它并把结果打到串口。

## 构建与运行

依赖：`rustc`（`x86_64-unknown-none` target）、`gcc`（交叉编译用户态 C 部分）、`grub-mkrescue`、`xorriso`、`mtools`、`dosfstools`、`qemu-system-x86_64`。

```bash
bash scripts/build.sh        # 一键：检查依赖 → 建 FAT16 盘 → 编内核/用户态 → 打 ISO
bash scripts/build.sh --run  # 编完直接进 QEMU

make iso        # 产出 build/microkernel.iso 与 16MB FAT16 系统盘 build/disk.img
make run        # QEMU 启动（串口输出到 stdout）
bash scripts/run_test.sh   # 回归套件（串口断言 + 宿主侧文件系统校验 + 截图断言）
```

## 目录

```
kernel/    内核：启动、分页、中断、调度、能力、VFS/FAT/exFAT、ATA/AHCI/NVMe、网络队列
user/      ring3：窗口服务、桌面、终端、计算器、画图板、记事本
csh/       bsh —— C 写的 shell
libc/      用户态 C 运行时（系统调用封装）
scripts/   回归测试与辅助脚本
docs/      文档与截图
```

## 设计要点

- 内核只暴露最小系统调用面；设备访问按能力槽授权，用户态进程拿不到未授予的端口/MMIO。
- 窗口服务是唯一接触帧缓冲的进程，应用只发绘图命令，不共享帧缓冲。
- 系统盘用 FAT16 而不是自研格式，方便在宿主上用 `mdir`/`mtype` 直接验证落盘结果。
- 回归套件把"真的写进盘了吗"作为断言，而不是只看串口打印。

## 状态

可用但不是成品：动态链接只支持"一个 .so + 静态符号绑定"，`DT_NEEDED` 依赖链、符号版本、TLS、构造函数还没做。回归套件 `scripts/run_test.sh` 当前 48 项全绿（含 FAT16/卷标、Paint 落盘、`.so` 装载与调用）。欢迎 issue。
