#include <stdlib.h>
#include <string.h>

/* 静态 arena + 首次适配 + 相邻合并。
   用户镜像窗口 1 MiB，这里留 192 KiB 给堆（bsh 与 libc 共用）。 */
#define ARENA_SIZE (192 * 1024)
static unsigned char arena[ARENA_SIZE] __attribute__((aligned(16)));

typedef struct hdr {
    size_t size;          /* 数据区大小（不含头部） */
    struct hdr *next_free;
    int used;
} hdr;

static hdr *freelist;
static int inited;

static void init(void) {
    hdr *h = (hdr *)arena;
    h->size = ARENA_SIZE - sizeof(hdr);
    h->used = 0;
    h->next_free = 0;
    freelist = h;
    inited = 1;
}

void *malloc(size_t n) {
    if (!inited) init();
    if (!n) return 0;
    n = (n + 15) & ~(size_t)15;
    hdr *prev = 0, *h = freelist;
    while (h) {
        if (!h->used && h->size >= n) {
            /* 拆分 */
            if (h->size >= n + sizeof(hdr) + 32) {
                hdr *rest = (hdr *)((unsigned char *)(h + 1) + n);
                rest->size = h->size - n - sizeof(hdr);
                rest->used = 0;
                rest->next_free = h->next_free;
                h->size = n;
                h->next_free = rest;
            }
            h->used = 1;
            return (void *)(h + 1);
        }
        prev = h;
        h = h->next_free;
    }
    (void)prev;
    return 0;
}

void free(void *p) {
    if (!p) return;
    hdr *h = ((hdr *)p) - 1;
    h->used = 0;
    /* 线性重扫：把相邻空闲块合并，并重建空闲链（首块不一定是 arena） */
    hdr *cur = (hdr *)arena;
    hdr *prev = 0;
    freelist = 0;
    while ((unsigned char *)cur < arena + ARENA_SIZE) {
        unsigned char *next;
        if (!cur->used) {
            /* 向后吞并空闲邻居 */
            for (;;) {
                next = (unsigned char *)(cur + 1) + cur->size;
                if (next >= arena + ARENA_SIZE) break;
                hdr *nx = (hdr *)next;
                if (nx->used) break;
                cur->size += nx->size + sizeof(hdr);
            }
            cur->next_free = 0;
            if (prev) prev->next_free = cur; else freelist = cur;
            prev = cur;
        }
        cur = (hdr *)((unsigned char *)(cur + 1) + cur->size);
    }
}

void *calloc(size_t n, size_t sz) {
    size_t total = n * sz;
    void *p = malloc(total);
    if (p) memset(p, 0, total);
    return p;
}

void *realloc(void *p, size_t n) {
    if (!p) return malloc(n);
    if (!n) { free(p); return 0; }
    hdr *h = ((hdr *)p) - 1;
    size_t old = h->size;
    /* 原地够大就直接用 */
    if (old >= n) return p;
    void *q = malloc(n);
    if (!q) return 0;
    memcpy(q, p, old);
    free(p);
    return q;
}
