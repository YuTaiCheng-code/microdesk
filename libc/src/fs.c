#include <unistd.h>
#include <string.h>
#include <stdlib.h>
#include <dirent.h>
#include <fcntl.h>
#include <microdesk.h>
#include <sys/stat.h>

/* 端点槽：bsh 的 0=标准输入(回想)，1=标准输出 */
#define EP_IN  0
#define EP_OUT 1
#define MSG_MAX 64

#define NR_OPEN  22
#define NR_CLOSE 23
#define NR_READ  24
#define NR_WRITE 25
#define NR_LSEEK 26

/* ---------- 控制台 ---------- */
ssize_t write(int fd, const void *buf, size_t n) {
    if (fd == STDOUT_FILENO || fd == STDERR_FILENO) {
        const unsigned char *p = buf;
        size_t off = 0;
        char msg[MSG_MAX];
        while (off < n) {
            size_t chunk = n - off;
            if (chunk > MSG_MAX - 1) chunk = MSG_MAX - 1;
            memset(msg, 0, MSG_MAX);
            memcpy(msg, p + off, chunk);
            /* 端点缓冲满时退让重试，避免和 gui 的双向 IPC 互相卡死 */
            long tries = 0;
            while (ep_send(EP_OUT, msg) == -2 && tries < 400) { msleep(1); tries++; }
            off += chunk;
        }
        return (ssize_t)n;
    }
    if (fd < 0) return -1;
    return (ssize_t)sys_call4(NR_WRITE, fd, (long)buf, (long)n, 0);
}

/* ---------- 文件描述符：全部交给内核的 Unix 式 fd 层 ---------- */
ssize_t read(int fd, void *buf, size_t n) {
    if (fd == STDIN_FILENO) {
        char msg[MSG_MAX];
        memset(msg, 0, MSG_MAX);
        long r = ep_recv(EP_IN, msg);
        if (r < 0) return -1;
        size_t m = strlen(msg);
        if (m > n) m = n;
        memcpy(buf, msg, m);
        return (ssize_t)m;
    }
    if (fd < 0) return -1;
    return (ssize_t)sys_call4(NR_READ, fd, (long)buf, (long)n, 0);
}

int open(const char *path, int flags, ...) {
    size_t nl = strlen(path);
    if (nl == 0 || nl > 15) return -1;
    return (int)sys_call4(NR_OPEN, (long)path, (long)nl, flags, 0);
}

int close(int fd) {
    if (fd < 3) return -1;
    return (int)sys_call4(NR_CLOSE, fd, 0, 0, 0);
}

off_t lseek(int fd, off_t off, int whence) {
    return (off_t)sys_call4(NR_LSEEK, fd, (long)off, whence, 0);
}

int unlink(const char *path) {
    return (int)fs_delete(path, (long)strlen(path));
}

/* ---------- dirent ---------- */
DIR *opendir(const char *path) {
    (void)path;
    DIR *d = malloc(sizeof(DIR));
    if (!d) return 0;
    d->idx = 0;
    d->size = 0;
    d->name[0] = 0;
    return d;
}

dirent *readdir(DIR *d) {
    static dirent ent;
    memset(&ent, 0, sizeof ent);
    if (!d) return 0;
    long r = fs_list(d->idx, ent.d_name, 32);
    if (r < 0) return 0;
    ent.d_size = r;
    d->idx++;
    d->size = r;
    return &ent;
}

int closedir(DIR *d) {
    if (d) free(d);
    return 0;
}

/* ---------- stat：让移植来的 GNU 程序能查文件 ---------- */
int stat(const char *path, struct stat *st) {
    if (!path || !st) return -1;
    long sz = fs_stat(path, (long)strlen(path));
    if (sz < 0) return -1;
    st->st_size = sz;
    st->st_mode = 0100644;
    st->st_dev = 0;
    st->st_ino = 0;
    st->st_nlink = 1;
    return 0;
}
