#ifndef _STDLIB_H
#define _STDLIB_H
#include <stddef.h>
void *malloc(size_t n);
void *calloc(size_t n, size_t sz);
void *realloc(void *p, size_t n);
void  free(void *p);
void  exit(int code) __attribute__((noreturn));
void  abort(void) __attribute__((noreturn));
int   abs(int v);
long  strtol(const char *s, char **end, int base);
#endif
