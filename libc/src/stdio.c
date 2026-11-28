#include <stdio.h>
#include <string.h>
#include <unistd.h>

/* ---------- vsnprintf ---------- */
static void emit(char *buf, size_t n, size_t *pos, char c) {
    if (*pos + 1 < n) buf[*pos] = c;
    (*pos)++;
}

static void emit_str(char *buf, size_t n, size_t *pos, const char *s) {
    while (*s) emit(buf, n, pos, *s++);
}

static void emit_num(char *buf, size_t n, size_t *pos, unsigned long v, int base, int width,
                     int zero, int neg) {
    char tmp[32];
    int i = 0;
    if (v == 0) tmp[i++] = '0';
    while (v) {
        int d = (int)(v % (unsigned long)base);
        tmp[i++] = (char)(d < 10 ? '0' + d : 'a' + d - 10);
        v /= (unsigned long)base;
    }
    int len = i + (neg ? 1 : 0);
    if (zero)
        while (len < width) { emit(buf, n, pos, '0'); len++; }
    if (neg) emit(buf, n, pos, '-');
    while (i > 0) emit(buf, n, pos, tmp[--i]);
    while (len < width) { emit(buf, n, pos, ' '); len++; }
}

int vsnprintf(char *buf, size_t n, const char *fmt, va_list ap) {
    size_t pos = 0;
    for (; *fmt; fmt++) {
        if (*fmt != '%') { emit(buf, n, &pos, *fmt); continue; }
        fmt++;
        int zero = 0, width = 0;
        if (*fmt == '0') { zero = 1; fmt++; }
        while (*fmt >= '0' && *fmt <= '9') { width = width * 10 + (*fmt - '0'); fmt++; }
        int is_long = 0;
        if (*fmt == 'l') { is_long = 1; fmt++; }
        switch (*fmt) {
        case 'd': case 'i': {
            long v = is_long ? va_arg(ap, long) : va_arg(ap, int);
            unsigned long uv = v < 0 ? (unsigned long)(-v) : (unsigned long)v;
            emit_num(buf, n, &pos, uv, 10, width, zero, v < 0);
            break;
        }
        case 'u': emit_num(buf, n, &pos, va_arg(ap, unsigned long), 10, width, zero, 0); break;
        case 'x': emit_num(buf, n, &pos, va_arg(ap, unsigned long), 16, width, zero, 0); break;
        case 'c': emit(buf, n, &pos, (char)va_arg(ap, int)); break;
        case 's': {
            const char *s = va_arg(ap, const char *);
            emit_str(buf, n, &pos, s ? s : "(null)");
            break;
        }
        case '%': emit(buf, n, &pos, '%'); break;
        case 0: fmt--; break;
        default: emit(buf, n, &pos, '%'); emit(buf, n, &pos, *fmt); break;
        }
    }
    if (n) buf[pos < n ? pos : n - 1] = 0;
    return (int)pos;
}

int snprintf(char *buf, size_t n, const char *fmt, ...) {
    va_list ap; va_start(ap, fmt);
    int r = vsnprintf(buf, n, fmt, ap);
    va_end(ap);
    return r;
}

int sprintf(char *buf, const char *fmt, ...) {
    va_list ap; va_start(ap, fmt);
    int r = vsnprintf(buf, 4096, fmt, ap);
    va_end(ap);
    return r;
}

int dprintf(int fd, const char *fmt, ...) {
    char buf[512];
    va_list ap; va_start(ap, fmt);
    int r = vsnprintf(buf, sizeof buf, fmt, ap);
    va_end(ap);
    write(fd, buf, (size_t)r);
    return r;
}

int printf(const char *fmt, ...) {
    char buf[512];
    va_list ap; va_start(ap, fmt);
    int r = vsnprintf(buf, sizeof buf, fmt, ap);
    va_end(ap);
    write(STDOUT_FILENO, buf, (size_t)r);
    return r;
}

int puts(const char *s) {
    size_t n = strlen(s);
    write(STDOUT_FILENO, s, n);
    write(STDOUT_FILENO, "\n", 1);
    return (int)n + 1;
}

int putchar(int c) { char ch = (char)c; write(STDOUT_FILENO, &ch, 1); return c; }
