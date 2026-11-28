#ifndef _UNISTD_H
#define _UNISTD_H
#include <stddef.h>
#include <sys/types.h>
#define O_RDONLY 0
#define O_WRONLY 1
#define O_RDWR   2
#define O_CREAT  0100
#define O_TRUNC  01000
#define STDIN_FILENO  0
#define STDOUT_FILENO 1
#define STDERR_FILENO 2
ssize_t write(int fd, const void *buf, size_t n);
ssize_t read(int fd, void *buf, size_t n);
int     open(const char *path, int flags, ...);
int     close(int fd);
int     unlink(const char *path);
long    uptime_ms(void);
void    msleep(long ms);
long    sys_call4(long nr, long a, long b, long c, long d);
int     getpid_c(void);
#endif
