#include <unistd.h>
#include <stddef.h>

/* 系统调用约定：rax = 号，rdi/rsi/rdx/r10 = 参数，int 0x80 */
static long sc4(long nr, long a, long b, long c, long d) {
    register long r10 __asm__("r10") = d;
    long ret;
    __asm__ volatile("int $0x80"
                     : "=a"(ret)
                     : "a"(nr), "D"(a), "S"(b), "d"(c), "r"(r10)
                     : "memory");
    return ret;
}

long sys_call4(long nr, long a, long b, long c, long d) { return sc4(nr, a, b, c, d); }

/* 本 OS 的编号表（与 kernel/src/syscall.rs 一致） */
#define NR_SEND 1
#define NR_ENDPOINT_RECV 2
#define NR_EXIT 4
#define NR_DEBUG 5
#define NR_GETPID 6
#define NR_FS_LIST 13
#define NR_FS_READ 14
#define NR_FS_WRITE 15
#define NR_FS_STAT 16
#define NR_FS_DELETE 17
#define NR_SLEEP 19
#define NR_FORK 51
#define NR_WAIT 52
#define NR_EXECVE 54
#define NR_UPTIME 20
#define NR_TRY_RECV 21
#define NR_FS_VLIST 27
#define NR_FS_VREAD 28
#define NR_FS_VWRITE 29
#define NR_FS_VSTAT 30
#define NR_FS_VDELETE 32
#define NR_NET_SUBMIT 33
#define NR_NET_RESULT 36
#define NR_SOCKET 37
#define NR_BIND 38
#define NR_LISTEN 39
#define NR_CONNECT 40
#define NR_ACCEPT 41
#define NR_SENDTO 42
#define NR_SOCK_RECV 43
#define NR_RECVFROM 44
#define NR_SOCK_TX 45
#define NR_SOCK_RX 46
#define NR_RECV_OFF 47
#define NR_SOCK_CLOSE 48
#define NR_SOCK_NAME 49
#define NR_SHUTDOWN 50

int getpid_c(void) { return (int)sc4(NR_GETPID, 0, 0, 0, 0); }

long uptime_ms(void) { return sc4(NR_UPTIME, 0, 0, 0, 0); }

void msleep(long ms) { sc4(NR_SLEEP, ms, 0, 0, 0); }

void exit(int code) { sc4(NR_EXIT, code, 0, 0, 0); for (;;) {} }

void abort(void) { sc4(NR_DEBUG, 0, 0, 0, 0); exit(134); }

/* 端点消息：64 字节定长 */
long ep_send(int slot, const void *buf) { return sc4(NR_SEND, slot, (long)buf, 0, 0); }
long ep_recv(int slot, void *buf) { return sc4(NR_ENDPOINT_RECV, slot, (long)buf, 0, 0); }
long ep_try_recv(int slot, void *buf) { return sc4(NR_TRY_RECV, slot, (long)buf, 0, 0); }

long fs_list(long idx, char *buf, long len) { return sc4(NR_FS_LIST, idx, (long)buf, len, 0); }
long fs_read(const char *name, long nlen, void *buf, long max) {
    return sc4(NR_FS_READ, (long)name, nlen, (long)buf, max);
}
long fs_write(const char *name, long nlen, const void *buf, long len) {
    return sc4(NR_FS_WRITE, (long)name, nlen, (long)buf, len);
}
long fs_stat(const char *name, long nlen) { return sc4(NR_FS_STAT, (long)name, nlen, 0, 0); }
long fs_delete(const char *name, long nlen) { return sc4(NR_FS_DELETE, (long)name, nlen, 0, 0); }

/* fork/wait/execve：execve 的第三个参数会写进子进程入口的 rdi，
 * 这样同一份 init.elf 可以按参数跑不同应用。 */
long fork(void) { return sc4(NR_FORK, 0, 0, 0, 0); }
long wait(long pid) { return sc4(NR_WAIT, pid, 0, 0, 0); }
long execve(const char *path, long nlen, long arg) { return sc4(NR_EXECVE, (long)path, nlen, arg, 0); }
/* arg 低8位是应用号，后面带一个文件名参数 */
long execve_arg(const char *path, long nlen, long arg, const char *opt, long optlen)
{ return sc4(NR_EXECVE, (long)path, nlen, arg | (optlen << 8), (long)opt); }

/* 多卷接口：卷号打包进 a0 的高位（低 8 位是名字长度） */
long vol_list(long vol, long idx, char *buf, long len) {
    return sc4(NR_FS_VLIST, vol, idx, (long)buf, len);
}
long vol_read(long vol, const char *name, long nlen, void *buf, long max) {
    return sc4(NR_FS_VREAD, (vol << 8) | (nlen & 0xFF), (long)name, (long)buf, max);
}
long vol_write(long vol, const char *name, long nlen, const void *buf, long len) {
    return sc4(NR_FS_VWRITE, (vol << 8) | (nlen & 0xFF), (long)name, (long)buf, len);
}
long vol_delete(long vol, const char *name, long nlen) {
    return sc4(NR_FS_VDELETE, (vol << 8) | (nlen & 0xFF), (long)name, 0, 0);
}
long sock_socket(long ty) { return sc4(NR_SOCKET, ty, 0, 0, 0); }
long sock_bind(long fd, unsigned int ip, long port) { return sc4(NR_BIND, fd, (long)ip, port, 0); }
long sock_listen(long fd, long backlog) { return sc4(NR_LISTEN, fd, backlog, 0, 0); }
long sock_connect(long fd, unsigned int ip, long port) { return sc4(NR_CONNECT, fd, (long)ip, port, 0); }
long sock_accept(long fd) { return sc4(NR_ACCEPT, fd, 0, 0, 0); }
long sock_sendto(long fd, unsigned int ip, long port, const void *buf, long len) {
    return sc4(NR_SENDTO, fd, (long)ip, port, ((long)len << 32) | (unsigned long)(unsigned int)(unsigned long)buf);
}
long sock_recv(long fd, void *buf, long cap) { return sc4(NR_SOCK_RECV, fd, (long)buf, cap, 0); }
long sock_recvfrom(long fd, void *buf, long cap, void *src) { return sc4(NR_RECVFROM, fd, (long)buf, cap, (long)src); }
long sock_tx(long fd) { return sc4(NR_SOCK_TX, fd, 0, 0, 0); }
long sock_rx(long fd) { return sc4(NR_SOCK_RX, fd, 0, 0, 0); }
long sock_recv_off(long fd) { return sc4(NR_RECV_OFF, fd, 0, 0, 0); }
long sock_close(long fd) { return sc4(NR_SOCK_CLOSE, fd, 0, 0, 0); }
long sock_name(long fd, long peer, void *sa) { return sc4(NR_SOCK_NAME, fd, peer, (long)sa, 0); }
long sock_shutdown(long fd, long how) { return sc4(NR_SHUTDOWN, fd, how, 0, 0); }

long net_submit(long op, long a, long b, const void *data, long len) {
    return sc4(NR_NET_SUBMIT, op | (b << 16), a, (long)data, len);
}
long net_result(long id, void *buf, long len) {
    return sc4(NR_NET_RESULT, id, (long)buf, len, 0);
}

long vol_stat(long vol, const char *name, long nlen) {
    return sc4(NR_FS_VSTAT, (vol << 8) | (nlen & 0xFF), (long)name, 0, 0);
}

/* ---- 窗口绘图原语：拼命令行写进 dev/wm ---- */
static long wm_send(const char *line, long n) {
    return fs_write("dev/wm", 6, line, n);
}
/* 把整数写到 buf 末尾，返回新的长度 */
static long put_i(char *buf, long n, long v) {
    char t[12];
    long k = 0, neg = 0;
    if (v < 0) { neg = 1; v = -v; }
    if (v == 0) { t[k++] = '0'; }
    while (v > 0 && k < 12) { t[k++] = (char)('0' + v % 10); v /= 10; }
    if (neg && n < 508) buf[n++] = '-';
    while (k > 0 && n < 508) buf[n++] = t[--k];
    return n;
}
/* head + 若干整数 + '\n' */
static long wm_args(char head, const long *v, long cnt, long tail_flag, long mode) {
    char b[512];
    long n = 0;
    b[n++] = head;
    for (long i = 0; i < cnt; i++) {
        b[n++] = ' ';
        n = put_i(b, n, v[i]);
    }
    if (tail_flag) { b[n++] = ' '; n = put_i(b, n, mode); }
    b[n++] = '\n';
    return wm_send(b, n);
}

long wm_pixel(long id, long x, long y, long color) {
    long v[4] = {id, x, y, color};
    return wm_args('P', v, 4, 0, 0);
}
long wm_rect(long id, long x, long y, long w, long h, long color) {
    long v[6] = {id, x, y, w, h, color};
    return wm_args('O', v, 6, 0, 0);
}
long wm_rect_fill(long id, long x, long y, long w, long h, long color) {
    long v[6] = {id, x, y, w, h, color};
    return wm_args('F', v, 6, 0, 0);
}
long wm_tri(long id, long x1, long y1, long x2, long y2, long x3, long y3, long color) {
    long v[8] = {id, x1, y1, x2, y2, x3, y3, color};
    return wm_args('N', v, 8, 1, 0);
}
long wm_tri_outline(long id, long x1, long y1, long x2, long y2, long x3, long y3, long color) {
    long v[8] = {id, x1, y1, x2, y2, x3, y3, color};
    return wm_args('N', v, 8, 1, 1);
}

long wm_slider(long id, long x, long y, long w, long min, long max, long val, long color) {
    long v[8] = {id, x, y, w, min, max, val, color};
    return wm_args('V', v, 8, 0, 0);
}
long wm_input(long id, long x, long y, long w, long h, long color, const char *text) {
    char b[512];
    long n = 0;
    b[n++] = 'I';
    long v[6] = {id, x, y, w, h, color};
    for (long i = 0; i < 6; i++) { b[n++] = ' '; n = put_i(b, n, v[i]); }
    b[n++] = ' ';
    if (text) {
        while (*text && n < 500) b[n++] = *text++;
    }
    b[n++] = '\n';
    return wm_send(b, n);
}
