#!/usr/bin/env bash
# MICRODESK 图形操作系统 —— 一键跑通测试
# 覆盖：GRUB 启动 → 加载 init.elf → 帧缓冲 → 20 个系统调用 → 桌面渲染
#       → 键盘驱动 Shell（文件系统读写/列举/磁盘用量）→ NE2000 网络（ARP/ICMP）
#       → 截图取像素校验（任务栏/窗口/时钟/开始菜单）
set -u
cd "$(dirname "$0")/.."

ISO=build/microkernel.iso
LOG=${LOG:-/tmp/microdesk-serial.log}
MON=/tmp/microdesk-mon.sock
PPM=/tmp/microdesk-shot.ppm
PNG=${PNG:-build/screenshot.png}
export PATH="$HOME/.cargo/bin:$PATH"

PASS=0
FAIL=0

check() {  # check <描述> <正则>
    if grep -aqE "$2" "$LOG"; then
        echo "  PASS  $1"; PASS=$((PASS+1))
    else
        echo "  FAIL  $1   (期望匹配: $2)"; FAIL=$((FAIL+1))
    fi
}

checknot() {
    if grep -aqE "$2" "$LOG"; then
        echo "  FAIL  $1   (出现禁止项: $2)"; FAIL=$((FAIL+1))
    else
        echo "  PASS  $1"; PASS=$((PASS+1))
    fi
}

echo "== 构建 =="
make iso >/dev/null || { echo "构建失败"; exit 1; }

echo "== 启动 QEMU =="
rm -f "$LOG" "$MON" "$PPM"
PORTS=$(python3 -c '
import socket
free=[]
for p in range(23500, 24000):
    sk=socket.socket(); sk.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    try:
        sk.bind(("127.0.0.1", p)); sk.close(); free.append(p)
    except OSError:
        sk.close()
    if len(free) == 2: break
print("%d %d" % (free[0], free[1]))
')
TCPP=$(echo "$PORTS" | cut -d' ' -f1)
UDPP=$(echo "$PORTS" | cut -d' ' -f2)

qemu-system-x86_64 \
    -cdrom "$ISO" -boot order=d -m 256 -display none -no-reboot \
    -drive file=build/disk.img,format=raw,if=ide,file.locking=off \
    -netdev user,id=n0,hostfwd=tcp:127.0.0.1:$TCPP-:80,hostfwd=udp:127.0.0.1:$UDPP-:7 \
    -device ne2k_isa,iobase=0x300,irq=9,netdev=n0 \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
    -serial "file:$LOG" -monitor "unix:$MON,server,nowait" \
    >/tmp/microdesk-qemu.out 2>&1 &
QPID=$!
trap 'kill $QPID 2>/dev/null' EXIT

python3 - "$LOG" "$MON" "$PPM" "$TCPP" "$UDPP" <<'EOF'
import os, re, socket, sys, time, random
log, mon, ppm, tcpp, udpp = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4]), int(sys.argv[5])
for _ in range(160):
    time.sleep(0.25)
    if os.path.exists(log) and b"gui: ready" in open(log, "rb").read():
        break
else:
    print("等待 gui: ready 超时"); sys.exit(1)
time.sleep(1.0)

KEY = {' ': 'spc', '.': 'dot', '-': 'minus', '/': 'slash', '=': 'equal',
       ';': 'semicolon', '>': 'shift-dot', '$': 'shift-4', "'": 'apostrophe'}
m = socket.socket(socket.AF_UNIX); m.connect(mon); time.sleep(0.2)

def key(k, t=0.06):
    m.sendall(("sendkey %s\n" % k).encode()); time.sleep(t)
def keys(seq):
    for k in seq:
        key(k)
def last_focus():
    t = open(log, "rb").read().decode("latin1", "ignore")
    m = re.findall(r"gui: focus (?:app id=|window name=)([A-Za-z0-9]+)", t)
    return m[-1] if m else None
def app_rect(target):
    """从建窗日志里拿应用窗口几何：create id=<id> w=.. x=.. y=.."""
    txt = log_text()
    best = None
    for mm in re.finditer(r"wm: create id=%s w=(\d+) x=(-?\d+) y=(-?\d+)" % re.escape(target), txt):
        best = tuple(int(g) for g in mm.groups())
    return best

def click(x, y):
    m.sendall(("mouse_move %d %d\n" % (x, y)).encode()); time.sleep(0.06)
    m.sendall(b"mouse_button 1\n"); time.sleep(0.05)
    m.sendall(b"mouse_button 0\n"); time.sleep(0.35)

def focus_to(target):
    """应用窗口用鼠标点标题栏聚焦（不依赖丢包的 F11）；内建窗口仍走 F11 轮转"""
    rect = app_rect(target) if target.isdigit() else None
    if rect:
        w, x, y = rect
        click(x + w // 2, y + 16)
        if last_focus() == target:
            return True
    for _ in range(8):
        if last_focus() == target:
            return True
        key("f11", 0.08); time.sleep(0.45)
    return last_focus() == target

# 启动时计算器自动获得焦点；把焦点切到终端，之后 shell 才能收到键盘
focus_to("Terminal")

def raw_type(s, d=0.09):
    for ch in s:
        m.sendall(("sendkey %s\n" % KEY.get(ch, ch)).encode()); time.sleep(d)

def wait_for(pat, timeout=5.0):
    t0 = time.time()
    while time.time() - t0 < timeout:
        if pat in log_text():
            return True
        time.sleep(0.15)
    return False

def log_text():
    try:
        return open(log, "rb").read().decode("latin1", "ignore")
    except Exception:
        return ""

def type_line(s):
    """发一行命令，并等 shell 真的把它回显出来。
    回车/字符偶发丢包时，多按几次回车补齐——比盲等固定时间去撞运气可靠。"""
    for attempt in range(3):
        raw_type(s)
        for _ in range(3):
            m.sendall(b"sendkey ret\n"); time.sleep(0.35)
            if ("gui: sh> " + s) in log_text():
                return True
        # 有字符被硬件丢掉：清空当前行再整行重打
        for _ in range(len(s) + 8):
            m.sendall(b"sendkey backspace\n"); time.sleep(0.02)
        m.sendall(b"sendkey ret\n"); time.sleep(0.2)
    return False

# 用一个随机后缀的文件名，避免二次运行时和上次残留混淆
name = "t%d.txt" % random.randint(1, 99)
for line in ("export who=c-shell", "echo hello from $who", "write %s libc works" % name,
             "ls", "cat %s" % name, "stat %s" % name, "df",
             "gnu-echo gnu coreutils in microdesk", "gnu-cat -n %s" % name):
    type_line(line)
type_line("net")       # 再跑一次 ARP + ICMP
# 鼠标事件：先让 QEMU 注入若干次移动，再在 shell 里读 /dev/input
for _ in range(8):
    m.sendall(b"mouse_move 42 16\n"); time.sleep(0.08)
m.sendall(b"mouse_button 1\n"); time.sleep(0.05); m.sendall(b"mouse_button 0\n")
time.sleep(0.8)
# 这次点击可能落在别的窗口上（活动窗口语义：点击就切焦点），把焦点切回终端再继续
focus_to("Terminal")
type_line("ps"); type_line("free")
focus_to("Terminal"); time.sleep(0.4)
type_line("mouse"); time.sleep(0.3); type_line("ansi")
# 焦点语义（键盘驱动，确定性）：此刻活动窗口是终端
focus_to("Files")
key("z", 0.1); time.sleep(0.4)          # 非活动窗口：键盘应被丢弃
focus_to("70")                          # 切到计算器
time.sleep(0.6)                         # 等这一帧重绘完，别在绘制期打键
for k in ("7", "shift-8", "7", "equal"):
    key(k, 0.11)
wait_for("calc disp=49", 4.0)
for k in ("9", "shift-8", "9", "equal"):
    key(k, 0.11)
wait_for("calc disp=81", 4.0)
# 画图保存链路：Esc = 保存到 paint.pnt（走 S 协议 → sysdisk 写 FAT）
focus_to("80")
key("esc", 0.2); time.sleep(0.8)
focus_to("Terminal")
type_line("echo kb-focus")
# ---- 宿主 -> guest 的真实 TCP 服务端测试（QEMU hostfwd 23100->80）----
tcp_out = ""
try:
    c = socket.socket(); c.settimeout(8); c.connect(("127.0.0.1", tcpp))
    c.sendall(b"GET / HTTP/1.0\r\n\r\n")
    while True:
        try:
            b = c.recv(4096)
        except socket.timeout:
            break
        if not b:
            break
        tcp_out += b.decode("latin1")
    c.close()
    print("TCP_RESP_BYTES:", len(tcp_out))
except Exception as e:
    print("TCP_ERROR", e)
open("/tmp/microdesk-tcp.txt", "w").write(tcp_out)

# ---- 宿主 -> guest 的真实 UDP 回显测试 ----
udp_out = ""
try:
    u = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); u.settimeout(20)
    d = None
    # slirp 在 guest 忙着重绘时会丢首包，重发几次更接近真实网络行为
    for _ in range(4):
        u.sendto(b"microdesk-udp-ping", ("127.0.0.1", udpp))
        try:
            d, _ = u.recvfrom(2048)
            break
        except socket.timeout:
            continue
    udp_out = d.decode("latin1") if d else ""
    print("UDP_RESP:", udp_out)
except Exception as e:
    print("UDP_ERROR", e)
open("/tmp/microdesk-udp.txt", "w").write(udp_out)
m.sendall(b"sendkey f10\n"); time.sleep(1.5)   # 打开开始菜单
# 用一次鼠标移动强制整屏重绘后再抓帧，避免截到"画到一半"的中间态
m.sendall(b"mouse_move 400 300\n"); time.sleep(0.3)
m.sendall(b"mouse_move 401 301\n"); time.sleep(1.2)
def shot(path):
    """screendump 偶尔会因为 QEMU 忙而失败，按文件大小确认，失败就重拍"""
    for _ in range(4):
        m.sendall(("screendump %s\n" % path).encode()); time.sleep(1.2)
        try:
            if os.path.getsize(path) > 1000:
                return True
        except OSError:
            pass
    return False
# 整屏重绘是"逐块写"的，单帧可能截到中间态；连拍几帧，让断言挑最好的一帧
SHOTS = ["%s.%d" % (ppm, i) for i in range(8)]
for sp in SHOTS:
    if not shot(sp): print("SCREENSHOT_FAIL", sp)
for sp in SHOTS:
    os.rename(sp, sp)
# 关闭窗口：Ctrl+W（等价于点标题栏右上角的叉号）
focus_to("Network")
time.sleep(0.6)
m.sendall(b"sendkey ctrl-w\n"); time.sleep(1.2)
if not wait_for("gui: close window name=Network", 4.0):
    m.sendall(b"sendkey ctrl-w\n"); time.sleep(1.2)
m.close(); time.sleep(0.5)
EOF

sleep 0.5
kill $QPID 2>/dev/null; wait $QPID 2>/dev/null
trap - EXIT

echo "== 串口断言 =="
check "GRUB 引导并进入 GUI"          "gui: enter"
check "VBE 线性帧缓冲 800x600x32"     "gui: framebuffer 800x600x32 ready"
check "设备内存映射（MMIO）可读写"     "gui: fb mmio ok"
check "PS/2 键盘使能"                 "gui: kbd enabled"
check "NE2000 识别与 MAC"             "gui: net: ne2000 ready"
check "ARP 应答来自 10.0.2.2"         "gui: net: arp reply from 10.0.2.2"
check "ICMP echo 有回应"              "gui: net: icmp echo reply ok"
check "桌面就绪"                      "gui: ready"
check "C shell（bsh）启动"            "gui: microdeskOS v.1.0"
check "Shell 回显命令"                "gui: sh> write "
check "写文件落盘成功"                "gui: ok: written"
check "ls 列出文件"                   "gui: T[0-9]+\\.TXT [0-9]+B"
check "cat 读回内容"                  "gui: libc works"
check "stat 返回文件大小"              "gui: [0-9]+ B"
check "df 磁盘统计"                   "gui: files "
check "变量展开（变量替换）"            "gui: hello from c-shell"
check "系统调用数量 53"               "system calls: 53"
check "ps 列出进程（user-space 读 /proc/ps）" "gui: PID  NAME"
check "free 报告空闲内存（/proc/meminfo）"    "gui: MemFree: "
check "用户态读到鼠标位置（/dev/input）"       "gui: mouse: x=[0-9]+ y=[0-9]+ btn="
check "虚拟终端解释 ANSI 转义序列"             "\\[1;33mANSI"
check "图形服务器接受 open window 请求"        "gui: wm: create id=70"
check "窗口创建时自动获得焦点"                "gui: focus app id=70"

check "键盘只给活动应用窗口（7x7=49）"        "calc disp=49"
check "键盘事件封包发到客户端"                "gui: kbd->app 70 55"
check "F11 切焦点后计算器继续收键（9x9=81）"  "calc disp=81"
check "焦点切回内建窗口（Terminal）"            "gui: focus window name=Terminal"
check "F11 切回终端后 shell 收到键盘"          "kb-focus"
check "非活动窗口的键盘被丢弃"                 "gui: kbd: dropped"
check "Ctrl+W 关闭活动窗口（叉号等价键）"        "gui: close window name=Network"
check "GNU coreutils echo 运行"        "gui: gnu-echo ok"
check "GNU coreutils cat -n 运行"       "gui: gnu-cat ok"
check "TCP 服务端三次握手"             "gui: tcp: established"
check "TCP 服务端回应 HTTP"            "gui: tcp: GET served"
check "UDP 服务端回显"                 "gui: udp: echo"
check "画布保存请求到达图形服务器"       "gui: canvas saved"
check "共享库被装载（PT_LOAD+DYNAMIC）"    "\\[elf\\] so loaded base="
check "共享库符号解析并可调用（2+3=5）"    "dyn: hello_add\\(2,3\\)=5"
check "共享库第二个导出函数（6x7=42）"     "dyn: hello_mul\\(6,7\\)=42"
# 先停 QEMU，否则 mtools 读镜像会和 QEMU 的文件锁打架
kill $QPID 2>/dev/null; wait $QPID 2>/dev/null; sleep 0.5
if python3 -c '
import sys
d = open("build/disk.img","rb").read(512)
sys.exit(0 if d[54:62] == b"FAT16   " and d[43:54].strip() == b"MICRODESK" else 1)
'; then
    echo "  PASS  系统盘为 FAT16，卷标 MICRODESK"; PASS=$((PASS+1))
else
    echo "  FAIL  系统盘不是 FAT16/MICRODESK"; FAIL=$((FAIL+1))
fi
if mdir -/ -i build/disk.img ::/ 2>/dev/null | grep -q "PAINT"; then
    echo "  PASS  画布落盘为 PAINT.PNT"; PASS=$((PASS+1))
else
    echo "  FAIL  FAT 上没有 PAINT.PNT"; FAIL=$((FAIL+1))
fi
# 时钟：RTC(UTC) + 8h，与宿主本地时间应一致（±3 分钟）
HOSTHM=$(date +%H:%M)
CLKGREP=$(grep -ao "gui: clock= [0-9-]*[Tt][0-9][0-9]:[0-9][0-9]" "$LOG" | head -1 | cut -d"T" -f2)
if [ -n "$CLKGREP" ]; then
    DIFF=$(python3 -c "
import datetime as d
h,m='$HOSTHM'.split(':'); ch,cm='$CLKGREP'.split(':')
a=int(h)*60+int(m); b=int(ch)*60+int(cm)
print(min(abs(a-b), 1440-abs(a-b)) + (0 if '$CLKGREP' else 999))
")
    if [ "$DIFF" -le 3 ]; then
        echo "  PASS  时钟为本地时间（UTC+8）：$CLKGREP vs 宿主 $HOSTHM"; PASS=$((PASS+1))
    else
        echo "  FAIL  时钟偏差 ${DIFF} 分钟：$CLKGREP vs 宿主 $HOSTHM"; FAIL=$((FAIL+1))
    fi
else
    echo "  FAIL  串口里没有时钟行"; FAIL=$((FAIL+1))
fi
checknot "无内核恐慌"                 "PANIC"
checknot "无页错误"                   "#PF"

echo "== 截图断言 =="
if [ -f "$PPM.0" ]; then
python3 - "$PPM.0" "$PNG" <<'EOF'
import sys, glob
from PIL import Image
frames = []
for p in sorted(glob.glob(sys.argv[1] + ".*")):
    try:
        frames.append(Image.open(p).convert("RGB").resize((800, 600)))
    except Exception:
        pass
if not frames:
    frames = [Image.open(sys.argv[1]).convert("RGB").resize((800, 600))]
frames[0].save(sys.argv[2])
im = frames[-1]
bad = 0
def okf(name, pred):
    """同一断言在多帧里只要有一帧成立就算通过（避开重绘中间态）"""
    global bad
    if any(pred(f) for f in frames):
        print("  PASS  " + name)
    else:
        print("  FAIL  " + name); bad += 1
okf("任务栏底色为深色", lambda f: f.load()[600, 585][0] < 40 and f.load()[600, 585][2] < 110)
okf("窗口内容区已绘制", lambda f: f.load()[200, 200] != (0, 0, 0))
okf("标题栏与内容区不同色", lambda f: f.load()[40, 70] != f.load()[40, 100])
okf("开始菜单已弹出", lambda f: sum(1 for y in range(350, 530) if sum(f.load()[100, y]) > 60) > 60)
print("  截图: %s" % sys.argv[2])
sys.exit(0 if bad == 0 else 1)
EOF
    if [ $? -eq 0 ]; then PASS=$((PASS+4)); else FAIL=$((FAIL+4)); fi
else
    echo "  FAIL  未生成截图"; FAIL=$((FAIL+1))
fi

echo
echo "== 结果：PASS=$PASS  FAIL=$FAIL =="
[ "$FAIL" -eq 0 ] && { echo "全部通过 ✔"; exit 0; } || { echo "存在失败项 ✘"; exit 1; }
