#ifndef _STDIO_H
#define _STDIO_H
#include <stddef.h>
#include <stdarg.h>
int  vsnprintf(char *buf, size_t n, const char *fmt, va_list ap);
int  snprintf(char *buf, size_t n, const char *fmt, ...);
int  sprintf(char *buf, const char *fmt, ...);
int  printf(const char *fmt, ...);
int  dprintf(int fd, const char *fmt, ...);
/* 最小 FILE 垫片：只为移植 GNU 程序（stdout/stderr 映射到 fd 1/2） */
typedef struct __md_file { int fd; } FILE;
extern FILE *stdin, *stdout, *stderr;
int  fputs(const char *s, FILE *f);
int  fputc(int c, FILE *f);
int  fflush(FILE *f);
int  fileno(FILE *f);
FILE *fdopen(int fd, const char *mode);
int  puts(const char *s);
int  putchar(int c);
#endif
