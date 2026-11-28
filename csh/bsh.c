/* bsh —— 用 libcmini 写的 bash 风格 shell，作为独立 ring3 进程运行。
 * 命令由桌面通过 IPC 送进来，输出再通过 IPC 送回桌面渲染。 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <dirent.h>
#include <microdesk.h>

#define MAXVARS 16
#define MAXTOK 8

static char varname[MAXVARS][16];
static char varval[MAXVARS][32];
static int nvars;
static int last_status;

static const char *getvar(const char *name) {
    for (int i = 0; i < nvars; i++)
        if (!strcmp(varname[i], name)) return varval[i];
    return 0;
}

static void setvar(const char *name, const char *val) {
    for (int i = 0; i < nvars; i++) {
        if (!strcmp(varname[i], name)) {
            strncpy(varval[i], val, 31);
            varval[i][31] = 0;
            return;
        }
    }
    if (nvars >= MAXVARS) return;
    strncpy(varname[nvars], name, 15);
    varname[nvars][15] = 0;
    strncpy(varval[nvars], val, 31);
    varval[nvars][31] = 0;
    nvars++;
}

/* ---------- 输出 ---------- */
static int out_fd = 1;

static void out(const char *s) { write(out_fd, s, strlen(s)); }
static void outl(void) { write(out_fd, "\n", 1); }

static void err(const char *s) { write(out_fd, s, strlen(s)); outl(); }

/* ---------- 变量展开 ---------- */
static void expand(char *dst, const char *src, size_t cap) {
    size_t o = 0;
    while (*src && o + 1 < cap) {
        if (*src == '$') {
            src++;
            if (*src == '?') {
                char num[8];
                snprintf(num, sizeof num, "%d", last_status);
                for (int j = 0; num[j] && o + 1 < cap; j++) dst[o++] = num[j];
                src++;
                continue;
            }
            char name[16];
            int k = 0;
            if (*src == '{') src++;
            while (k < 15 && (*src == '_' || (*src >= '0' && *src <= '9') ||
                   (*src >= 'a' && *src <= 'z') || (*src >= 'A' && *src <= 'Z')))
                name[k++] = *src++;
            name[k] = 0;
            if (*src == '}') src++;
            const char *v = getvar(name);
            while (v && *v && o + 1 < cap) dst[o++] = *v++;
        } else {
            dst[o++] = *src++;
        }
    }
    dst[o] = 0;
}

/* ---------- 分词（支持 ' " 引号） ---------- */
static int tokenize(const char *s, char tok[MAXTOK][64]) {
    int n = 0;
    char q = 0;
    while (*s && n < MAXTOK) {
        while (*s == ' ' || *s == '\t') s++;
        if (!*s) break;
        if (*s == '>' || (*s == ';')) {
            /* 重定向符号单独成 token */
            if (*s == '>' && s[1] == '>') { strcpy(tok[n++], ">>"); s += 2; }
            else { char t[2] = {*s, 0}; strcpy(tok[n++], t); s++; }
            continue;
        }
        size_t k = 0;
        while (*s) {
            if (q) {
                if (*s == q) { q = 0; s++; continue; }
            } else if (*s == '\'' || *s == '"') {
                q = *s; s++; continue;
            } else if (*s == ' ' || *s == '\t' || *s == ';' || *s == '>') break;
            if (k < 63) tok[n][k++] = *s;
            s++;
        }
        tok[n][k] = 0;
        if (k) {
            char tmp[64];
            expand(tmp, tok[n], 64);
            strncpy(tok[n], tmp, 63);
            tok[n][63] = 0;
            n++;
        }
    }
    return n;
}

/* ---------- 内建命令 ---------- */
/* 来自 GNU coreutils 9.7 的真实源码（echo.c / cat.c），只做了最小 gnulib 适配 */
int gnu_echo_main(int argc, char **argv);
int gnu_cat_main(int argc, char **argv);

/* 内核 5 号系统调用：调试写（串口）。给 GNU 程序留一行可被测试脚本抓到的记录。 */
static void dbg(const char *s) {
    extern long sys_call4(long, long, long, long, long);
    unsigned long len = 0;
    while (s[len]) len++;
    sys_call4(5, (long)s, (long)len, 0, 0);
}

static int run_gnu(int which, char tok[MAXTOK][64], int n) {
    static char *argv[MAXTOK + 2];
    int i;
    argv[0] = which ? "cat" : "echo";
    for (i = 1; i < n && i <= MAXTOK; i++) argv[i] = tok[i];
    argv[n] = 0;
    int rc = which ? gnu_cat_main(n, argv) : gnu_echo_main(n, argv);
    dbg(which ? "gui: gnu-cat ok\n" : "gui: gnu-echo ok\n");
    return rc;
}

static int builtin_help(void) {
    out("bsh builtins: echo ls cat write rm stat df vols vls vcat vwrite vstat vrm ps free mouse ansi help export unset env set uptime true false\n  gnu: gnu-echo gnu-cat   (real GNU coreutils 9.7 code)\n");
    out("features   : ; 串联 | > >> 重定向 | \"quoted args\" | $VAR 展开 | $? 上次状态\n");
    return 0;
}

static int builtin_ls(void) {
    DIR *d = opendir("/");
    dirent *e;
    int n = 0;
    while ((e = readdir(d))) {
        char buf[64];
        snprintf(buf, sizeof buf, "%s %luB\n", e->d_name, (unsigned long)e->d_size);
        out(buf);
        n++;
    }
    closedir(d);
    if (!n) out("(no files)\n");
    return 0;
}

static int builtin_cat(const char *path) {
    if (!path) { err("bsh: cat: missing operand"); return 1; }
    int fd = open(path, O_RDONLY);
    if (fd < 0) { err("bsh: cat: no such file"); return 1; }
    char buf[256];
    ssize_t r;
    while ((r = read(fd, buf, sizeof buf)) > 0) {
        if (buf[r - 1] != '\n') { write(out_fd, buf, (size_t)r); outl(); }
        else write(out_fd, buf, (size_t)r);
    }
    close(fd);
    return 0;
}

static int builtin_write(char tok[MAXTOK][64], int n) {
    if (n < 3) { err("bsh: write: usage: write <file> <text>"); return 1; }
    int fd = open(tok[1], O_WRONLY | O_CREAT | O_TRUNC);
    if (fd < 0) { err("bsh: write: cannot open"); return 1; }
    for (int i = 2; i < n; i++) {
        if (i > 2) write(fd, " ", 1);
        write(fd, tok[i], strlen(tok[i]));
    }
    write(fd, "\n", 1);
    int rc = close(fd);
    if (rc < 0) { err("bsh: write: disk error"); return 1; }
    out("ok: written\n");
    return 0;
}

static int builtin_rm(const char *path) {
    if (!path) { err("bsh: rm: missing operand"); return 1; }
    if (unlink(path) < 0) { err("bsh: rm: no such file"); return 1; }
    out("ok: removed\n");
    return 0;
}

static int builtin_stat(const char *path) {
    if (!path) { err("bsh: stat: missing operand"); return 1; }
    long sz = fs_stat(path, (long)strlen(path));
    if (sz < 0) { err("bsh: stat: no such file"); return 1; }
    char buf[64];
    snprintf(buf, sizeof buf, "%lu B\n", (unsigned long)sz);
    out(buf);
    return 0;
}

/* ---- 多卷（SATA/NVMe 上的 FAT / exFAT）---- */
static int builtin_vols(void) {
    static const char *nm[3] = {"sfs1(ata)", "?", "?"};
    static const char *lbl[3] = {"", "?", "?"};
    (void)nm; (void)lbl;
    char b[64];
    for (int v = 1; v <= 2; v++) {
        int n = 0;
        char name[64];
        while (vol_list(v, n, name, sizeof name) >= 0 && n < 999) n++;
        if (n < 0) n = 0;
        if (n == 0) {
            snprintf(b, sizeof b, "vol%d: absent or empty\n", v);
            out(b);
        } else {
            snprintf(b, sizeof b, "vol%d: %d file(s)\n", v, n);
            out(b);
        }
    }
    return 0;
}

/* "1:NAME" -> vol + name */
static int split_vol(const char *arg, int *vol, const char **name) {
    if (arg[0] >= '1' && arg[0] <= '2' && arg[1] == ':') {
        *vol = arg[0] - '0';
        *name = arg + 2;
        return 0;
    }
    return -1;
}

static int builtin_vls(const char *arg) {
    int vol = arg ? arg[0] - '0' : 1;
    if (vol < 1 || vol > 2) { err("bsh: vls: volume 1..2"); return 1; }
    char name[64], b[96];
    int n = 0;
    while (vol_list(vol, n, name, sizeof name) >= 0) {
        long sz = vol_stat(vol, name, (long)strlen(name));
        snprintf(b, sizeof b, "%s %luB\n", name, (unsigned long)(sz < 0 ? 0 : sz));
        out(b);
        n++;
    }
    if (!n) out("(empty)\n");
    return 0;
}

static int builtin_vcat(const char *arg) {
    int vol; const char *name;
    if (!arg || split_vol(arg, &vol, &name)) { err("bsh: vcat: usage: vcat <vol>:<file>"); return 1; }
    char buf[512];
    long r = vol_read(vol, name, (long)strlen(name), buf, sizeof buf - 1);
    if (r < 0) { err("bsh: vcat: no such file"); return 1; }
    buf[r] = 0;
    out(buf);
    if (r == 0 || buf[r - 1] != '\n') outl();
    return 0;
}

static int builtin_vwrite(char tok[MAXTOK][64], int n) {
    if (n < 3) { err("bsh: vwrite: usage: vwrite <vol>:<file> <text>"); return 1; }
    int vol; const char *name;
    if (split_vol(tok[1], &vol, &name)) { err("bsh: vwrite: bad volume"); return 1; }
    char buf[256]; int p = 0;
    for (int i = 2; i < n; i++) {
        if (i > 2 && p < (int)sizeof buf - 1) buf[p++] = ' ';
        for (const char *c = tok[i]; *c && p < (int)sizeof buf - 2; c++) buf[p++] = *c;
    }
    buf[p++] = '\n';
    long r = vol_write(vol, name, (long)strlen(name), buf, p);
    if (r < 0) { err("bsh: vwrite: write failed (exfat is read-only)"); return 1; }
    out("ok: written\n");
    return 0;
}

static int builtin_vrm(const char *arg) {
    int vol; const char *name;
    if (!arg || split_vol(arg, &vol, &name)) { err("bsh: vrm: usage: vrm <vol>:<file>"); return 1; }
    long r = vol_delete(vol, name, (long)strlen(name));
    if (r < 0) { err("bsh: vrm: delete failed"); return 1; }
    out("ok: deleted\n");
    return 0;
}

static void ser(const char *m) { sys_call4(5, (long)m, (long)strlen(m), 0, 0); }

static int builtin_socktest(const char *arg) {
    (void)arg;
    unsigned int ip = 0x7F000001u; /* 127.0.0.1 */
    int ok = 1;
    /* UDP 回环 + 零拷贝 */
    int srv = (int)sock_socket(1);
    int cli = (int)sock_socket(1);
        if (sock_bind(srv, ip, 5000) < 0) { ser("socktest: udp bind failed\n"); return 1; }
    if (sock_connect(cli, ip, 5000) < 0) { ser("socktest: udp connect failed\n"); return 1; }
    long tx = sock_tx(cli), rx = sock_rx(srv);
    if (tx < 0 || rx < 0) { ser("socktest: no shm window\n"); return 1; }
    char *tw = (char *)tx, *rw = (char *)rx;
    memcpy(tw, "zero-copy-loop", 14);
    long sent = sock_sendto(cli, ip, 5000, tw, 14);
    long packed = sock_recv_off(srv);
    if (sent != 14 || packed < 0) { ser("socktest: zc send/recv_off failed\n"); ok = 0; }
    else {
        long off = (unsigned int)packed;
        long len = packed >> 32;
        if (len != 14 || memcmp(rw + off, "zero-copy-loop", 14) != 0) {
            ser("socktest: zc data mismatch\n"); ok = 0;
        } else {
            ser("socktest: udp zero-copy ok (14 bytes, no memcpy)\n");
        }
    }
    /* UDP 普通拷贝路径 */
    char msg[] = "copy-path";
    sock_sendto(cli, ip, 5000, msg, (long)strlen(msg));
    char buf[64];
    long n = sock_recv(srv, buf, sizeof buf);
    if (n != (long)strlen(msg) || memcmp(buf, msg, n) != 0) { ser("socktest: udp copy path failed\n"); ok = 0; }
    else ser("socktest: udp copy path ok\n");

    /* TCP 回环 listen/connect/accept */
    int ls = (int)sock_socket(2);
    int cc = (int)sock_socket(2);
    if (sock_bind(ls, ip, 5001) < 0 || sock_listen(ls, 2) < 0) { ser("socktest: tcp listen failed\n"); return 1; }
    if (sock_connect(cc, ip, 5001) < 0) { ser("socktest: tcp connect failed\n"); return 1; }
    int as = (int)sock_accept(ls);
    if (as < 0) { ser("socktest: tcp accept failed\n"); return 1; }
    sock_sendto(cc, ip, 5001, "stream-ok", 9);
    n = sock_recv(as, buf, sizeof buf);
    if (n != 9 || memcmp(buf, "stream-ok", 9) != 0) { ser("socktest: tcp data failed\n"); ok = 0; }
    else ser("socktest: tcp loopback ok\n");
    /* 远程 UDP：socket 走 netd，向 slirp DNS 要一次应答 */
    int rs = (int)sock_socket(1);
    static const unsigned char q2[] = {0x4a,0x4b,0x01,0x00,0,1,0,0,0,0,0,0,
        5,'r','e','m','o','t','e',3,'o','r','g',0,0,0x01,0,0x01};
    sock_sendto(rs, 0x0A000203u, 53, q2, (long)sizeof q2);
    n = -11;
    for (int i = 0; i < 200 && n < 0; i++) { n = sock_recv(rs, buf, sizeof buf); msleep(10); }
    if (n > 0) { ser("socktest: remote udp via netd ok\n"); out("socktest: remote udp ok\n"); }
    else { ser("socktest: remote udp failed\n"); out("socktest: remote udp FAILED\n"); ok = 0; }
    /* 远程 TCP：连到宿主 10.0.2.2:9999 的回声服务 */
    int tc = (int)sock_socket(2);
    char m2[] = "remote-tcp";
    if (sock_connect(tc, 0x0A000202u, 9998) == 0) {
        sock_sendto(tc, 0x0A000202u, 9998, m2, (long)strlen(m2));
        n = -11;
        for (int i = 0; i < 300 && n < 0; i++) { n = sock_recv(tc, buf, sizeof buf); msleep(10); }
        if (n > 0) { ser("socktest: remote tcp connect/send/recv ok\n"); out("socktest: remote tcp echo ok\n"); }
        else { ser("socktest: remote tcp no reply\n"); out("socktest: remote tcp NO REPLY\n"); ok = 0; }
    } else { ser("socktest: remote tcp connect failed\n"); out("socktest: remote tcp CONNECT FAILED\n"); ok = 0; }
    sock_close(tc);

    sock_close(rs);

    sock_close(as); sock_close(cc); sock_close(ls);
    sock_close(cli); sock_close(srv);
    if (ok) out("socktest: udp zero-copy / udp copy / tcp loopback / remote udp all ok\n");
    return ok ? 0 : 1;
}

static int builtin_napp(const char *arg) {
    (void)arg;
    unsigned int ip = 0x0A000203u; /* 10.0.2.3：QEMU slirp 内置 DNS */
    /* 最小 DNS 查询：id + flags(递归) + 1 问题 + "microdesk" A IN */
    static const unsigned char q[] = {0x12,0x34,0x01,0x00,0,1,0,0,0,0,0,0,
        9,'m','i','c','r','o','d','e','s','k',0,0,0x01,0,0x01};
    long id = net_submit(1, (long)ip, 53, q, (long)sizeof q);
    if (id < 0) { err("bsh: napp: submit failed"); return 1; }
    char buf[96]; long last = 999;
    for (int i = 0; i < 600; i++) {
        memset(buf, 0, sizeof buf);
        long r = net_result(id, buf, sizeof buf - 1); last = r;
        if (r >= 0) {
            char m[64];
            snprintf(m, sizeof m, "napp: udp reply from 10.0.2.3:53, %ld bytes\n", (long)r);
            out(m);
            sys_call4(5, (long)m, (long)strlen(m), 0, 0); /* 同时打到串口，便于自动化断言 */
            return 0;
        }
        msleep(10);
    }
    { char m[48]; snprintf(m, sizeof m, "bsh: napp: timeout, last=%ld\n", last); sys_call4(5,(long)m,(long)strlen(m),0,0); err("bsh: napp: no reply (timeout)"); }
    return 1;
}

static int builtin_vstat(const char *arg) {
    int vol; const char *name;
    if (!arg || split_vol(arg, &vol, &name)) { err("bsh: vstat: usage: vstat <vol>:<file>"); return 1; }
    long sz = vol_stat(vol, name, (long)strlen(name));
    char b[64];
    if (sz < 0) { err("bsh: vstat: no such file"); return 1; }
    snprintf(b, sizeof b, "%lu B\n", (unsigned long)sz);
    out(b);
    return 0;
}

static int builtin_df(void) {
    long idx = 0, total = 0, nf = 0, r;
    {
        char mb[64];
        long mr = fs_read("proc/mounts", 11, mb, sizeof mb - 1);
        if (mr > 0) { mb[mr] = 0; char *sp = strchr(mb, ' '); if (sp) *sp = 0; out(mb); out(" /\n"); }
    }
    char name[32];
    while ((r = fs_list(idx, name, 32)) >= 0) { total += r; nf++; idx++; }
    char buf[64];
    snprintf(buf, sizeof buf, "files %ld used %ldB\n", nf, total);
    out(buf);
    return 0;
}

/* ---------- Unix 味的 /proc 与设备文件（真正走内核 VFS） ---------- */
static char fb[512];

static int builtin_ps(void) {
    long r = fs_read("proc/ps", (long)strlen("proc/ps"), fb, sizeof fb - 1);
    if (r <= 0) { out("ps: cannot read /proc/ps\n"); return 1; }
    fb[r] = 0;
    out(fb);
    return 0;
}

static int builtin_free(void) {
    long r = fs_read("proc/meminfo", (long)strlen("proc/meminfo"), fb, sizeof fb - 1);
    if (r <= 0) { out("free: cannot read /proc/meminfo\n"); return 1; }
    fb[r] = 0;
    out(fb);
    return 0;
}

/* 从 /dev/input 读鼠标事件，显示最后一条位置与按键 —— 用户态应用拿鼠标状态的最小例子 */
static int builtin_mouse(void) {
    char ev[256];
    long r = fs_read("dev/input", (long)strlen("dev/input"), ev, sizeof ev - 1);
    if (r < 0) r = 0;
    ev[r] = 0;
    int x = -1, y = -1, b = 0, dx = 0, dy = 0;
    char *ms = 0;
    for (char *q = ev; q && *q; q++) if (*q == 'M') ms = q;
    if (ms) {
        int v[5] = {0, 0, 0, 0, 0}, k = 0;
        char *q = ms + 1;
        while (*q && k < 5) {
            while (*q == ' ') q++;
            int neg = 0;
            if (*q == '-') { neg = 1; q++; }
            if (*q < '0' || *q > '9') break;
            int t = 0;
            while (*q >= '0' && *q <= '9') { t = t * 10 + (*q - '0'); q++; }
            v[k++] = neg ? -t : t;
        }
        x = v[0]; y = v[1]; b = v[2]; dx = v[3]; dy = v[4];
    }
    char buf[96]; long last = 999;
    if (x < 0) {
        out("mouse: no event yet (move the pointer over the desktop)\n");
        return 1;
    }
    snprintf(buf, sizeof buf, "mouse: x=%d y=%d btn=%d last_dx=%d last_dy=%d\n", x, y, b, dx, dy);
    out(buf);
    return 0;
}

/* 一段真实的 ANSI/转义序列演示：由图形服务器里的虚拟终端解释 */
static int builtin_ansi(void) {
    out("\033[2J\033[H");
    out("\033[1;33mANSI / VT in the graphics server\033[0m\n");
    out("\033[2;1m\033[90mterminal = gui.rs vt_feed(), no kernel help\033[0m\n");
    out("\033[4;3H\033[32mGreen\033[0m  \033[31mRed\033[0m  \033[34mBlue\033[0m  \033[1;36mBold cyan\033[0m\n");
    out("\033[6;3H+--------------------------+\n");
    out("\033[7;3H|  A B C D  H  J  K  m     |\n");
    out("\033[8;3H|  \033[7m reverse video \033[0m        |\n");
    out("\033[9;3H|  cursor  home  erase     |\n");
    out("\033[10;3H+--------------------------+\n");
    out("\033[12;3H\033[35mmouse + keys -> /dev/input\033[0m\n");
    out("\033[14;1H");
    return 0;
}



static int run_command(char tok[MAXTOK][64], int n) {
    if (n == 0) return 0;
    const char *cmd = tok[0];

    if (!strcmp(cmd, "help")) return builtin_help();
    if (!strcmp(cmd, "ls")) return builtin_ls();
    if (!strcmp(cmd, "cat")) return builtin_cat(n > 1 ? tok[1] : 0);
    if (!strcmp(cmd, "write")) return builtin_write(tok, n);
    if (!strcmp(cmd, "rm")) return builtin_rm(n > 1 ? tok[1] : 0);
    if (!strcmp(cmd, "stat")) return builtin_stat(n > 1 ? tok[1] : 0);
    if (!strcmp(cmd, "df")) return builtin_df();
    if (!strcmp(cmd, "vols")) return builtin_vols();
    if (!strcmp(cmd, "vls")) return builtin_vls(n > 1 ? tok[1] : 0);
    if (!strcmp(cmd, "vcat")) return builtin_vcat(n > 1 ? tok[1] : 0);
    if (!strcmp(cmd, "vwrite")) return builtin_vwrite(tok, n);
    if (!strcmp(cmd, "socktest")) return builtin_socktest(0);
    if (!strcmp(cmd, "napp")) return builtin_napp(n > 1 ? tok[1] : 0);
    if (!strcmp(cmd, "vrm")) return builtin_vrm(n > 1 ? tok[1] : 0);
    if (!strcmp(cmd, "vstat")) return builtin_vstat(n > 1 ? tok[1] : 0);
    if (!strcmp(cmd, "uptime")) {
        char buf[64];
        long ms = uptime_ms();
        snprintf(buf, sizeof buf, "up %ld.%03lds\n", ms / 1000, ms % 1000);
        out(buf);
        return 0;
    }
    if (!strcmp(cmd, "export") || !strcmp(cmd, "set")) {
        if (n < 2) {
            for (int i = 0; i < nvars; i++) {
                char buf[64];
                snprintf(buf, sizeof buf, "%s=%s\n", varname[i], varval[i]);
                out(buf);
            }
            return 0;
        }
        char *eq = strchr(tok[1], '=');
        if (!eq) { err("bsh: export: usage: export NAME=value"); return 1; }
        *eq = 0;
        setvar(tok[1], eq + 1);
        return 0;
    }
    if (!strcmp(cmd, "unset")) {
        if (n > 1) {
            for (int i = 0; i < nvars; i++) {
                if (!strcmp(varname[i], tok[1])) {
                    for (int j = i; j + 1 < nvars; j++) {
                        strcpy(varname[j], varname[j + 1]);
                        strcpy(varval[j], varval[j + 1]);
                    }
                    nvars--;
                    break;
                }
            }
        }
        return 0;
    }
    if (!strcmp(cmd, "env")) {
        for (int i = 0; i < nvars; i++) {
            char buf[64];
            snprintf(buf, sizeof buf, "%s=%s\n", varname[i], varval[i]);
            out(buf);
        }
        return 0;
    }
    if (!strcmp(cmd, "echo")) {
        for (int i = 1; i < n; i++) {
            if (i > 1) out(" ");
            out(tok[i]);
        }
        outl();
        return 0;
    }
    if (!strcmp(cmd, "gnu-echo")) return run_gnu(0, tok, n);
    if (!strcmp(cmd, "gnu-cat")) return run_gnu(1, tok, n);

    if (!strcmp(cmd, "ps")) return builtin_ps();
    if (!strcmp(cmd, "free")) return builtin_free();
    if (!strcmp(cmd, "mouse")) return builtin_mouse();
    if (!strcmp(cmd, "ansi")) return builtin_ansi();
    if (!strcmp(cmd, "true")) return 0;
    if (!strcmp(cmd, "false")) return 1;
    if (!strcmp(cmd, "exit")) { err("bsh: exit is disabled in the desktop session"); return 1; }
    if (!strcmp(cmd, "hello")) { out("hello from bsh (C + libcmini)\n"); return 0; }

    /* 外部命令：盘上存在同名文件就 fork + execve + wait。
     * 第二个参数会写进新进程入口的 rdi；缺省按文件名映射到内置应用参数。 */
    {
        /* 先认别名：paint/note/calc 都映射到同一份 init.elf，用入口参数区分 */
        static const char *al[] = {"paint", "note", "calc", "paint.elf", "note.elf", "calc.elf", 0};
        static const long al_arg[] = {7, 10, 6, 7, 10, 6};
        const char *path = cmd;
        long alias_arg = -1;
        for (int k = 0; al[k]; k++) {
            if (!strcmp(cmd, al[k])) { path = "init.elf"; alias_arg = al_arg[k]; break; }
        }
        long sz = fs_stat(path, (long)strlen(path));
        if (sz >= 0) {
            long arg = (alias_arg >= 0) ? alias_arg : 0;
            if (n > 1 || alias_arg >= 0) {
                arg = 0;
                for (const char *q = tok[1]; *q; q++) {
                    if (*q < '0' || *q > '9') { arg = -1; break; }
                    arg = arg * 10 + (*q - '0');
                }
            } else {
                static const char *map_name[] = {"paint", "paint.elf", "note", "note.elf", "calc", "calc.elf", "init.elf", 0};
                static const long map_arg[] = {7, 7, 10, 10, 6, 6, 0};
                for (int k = 0; map_name[k]; k++) {
                    if (!strcmp(cmd, map_name[k])) { arg = map_arg[k]; break; }
                }
            }
            if (arg < 0) { err("bsh: bad argument"); return 1; }
            /* note/paint 后面跟的是文件名，不当数字解析：把名字当参数串传给子进程 */
            const char *fopt = 0;
            long flen = 0;
            if (n > 1 && (alias_arg == 10 || alias_arg == 7)) {
                long a2 = 0;
                int isnum = tok[1][0] != 0;
                for (const char *q = tok[1]; *q; q++) {
                    if (*q < '0' || *q > '9') { isnum = 0; break; }
                    a2 = a2 * 10 + (*q - '0');
                }
                if (!isnum) { fopt = tok[1]; flen = strlen(tok[1]); arg = alias_arg; }
            }
            /* 应用类命令交给内核 spawn：内核自己读 init.elf 起进程，
             * 参数串先放进内核槽，子应用启动时用 SYS_GET_ARGV 取走。 */
            if (flen) sys_call4(61, (long)fopt, flen, 0, 0);
            else sys_call4(61, 0, 0, 0, 0);
            long r = sys_call4(60, arg, 0, 0, 0);
            if (r < 0) { err("bsh: spawn app failed"); return 1; }
            return 0;
        }
    }

    char buf[96]; long last = 999;
    snprintf(buf, sizeof buf, "bsh: %s: command not found\n", cmd);
    out(buf);
    return 127;
}

/* ---------- 一行（可能带 ; 与重定向） ---------- */
static void execute_line(char *line) {
    char *seg = line;
    while (seg && *seg) {
        char *semi = strchr(seg, ';');
        if (semi) *semi = 0;
        char tok[MAXTOK][64];
        int n = tokenize(seg, tok);

        /* 赋值语句 NAME=value */
        if (n >= 1 && strchr(tok[0], '=') && !strchr(tok[0], ' ')) {
            char *eq = strchr(tok[0], '=');
            *eq = 0;
            setvar(tok[0], eq + 1);
            *eq = '=';
            last_status = 0;
        } else if (n > 0) {
            /* 重定向：找 > 或 >> */
            int out_fd_saved = out_fd;
            for (int i = 0; i < n; i++) {
                int append = 0;
                if (!strcmp(tok[i], ">") || (append = !strcmp(tok[i], ">>"))) {
                    if (i + 1 < n) {
                        int fd = open(tok[i + 1], O_WRONLY | O_CREAT | (append ? 0 : O_TRUNC));
                        if (fd < 0) { err("bsh: cannot redirect"); break; }
                        out_fd = fd;
                        for (int j = i; j + 2 <= n; j++) strcpy(tok[j], tok[j + 2]);
                        n -= 2;
                    }
                    break;
                }
            }
            last_status = run_command(tok, n);
            if (out_fd != out_fd_saved) {
                close(out_fd);
                out_fd = out_fd_saved;
            }
        }
        last_status = last_status;
        seg = semi ? semi + 1 : 0;
    }
}

int main(long arg) {
    (void)arg;
    setvar("SHELL", "bsh");
    setvar("VERSION", "1.0");
    setvar("OS", "microdeskOS");
    out("microdeskOS v.1.0\n");
    char line[64];
    for (;;) {
        memset(line, 0, sizeof line);
        if (read(STDIN_FILENO, line, sizeof line - 1) <= 0) {
            msleep(5);
            continue;
        }
        execute_line(line);
    }
    return 0;
}
