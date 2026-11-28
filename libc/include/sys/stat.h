#ifndef _SYS_STAT_H
#define _SYS_STAT_H
#include <sys/types.h>
struct stat {
    off_t   st_size;
    mode_t  st_mode;
    long    st_dev;
    long    st_ino;
    long    st_nlink;
};
#define S_IFMT   0170000
#define S_IFREG  0100000
#define S_IFDIR  0040000
#define S_ISREG(m) (((m) & S_IFMT) == S_IFREG)
#define S_ISDIR(m) (((m) & S_IFMT) == S_IFDIR)
#define S_ISBLK(m) 0
#define S_ISCHR(m) 0
#define S_ISFIFO(m) 0
#define S_ISSOCK(m) 0
int stat(const char *path, struct stat *st);
int fstat(int fd, struct stat *st);
#endif
