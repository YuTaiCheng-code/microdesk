#ifndef _DIRENT_H
#define _DIRENT_H
#include <stddef.h>
typedef struct {
    long idx;
    long size;
    char name[32];
} DIR;
typedef struct {
    char d_name[32];
    long d_size;
} dirent;
DIR     *opendir(const char *path);
dirent  *readdir(DIR *d);
int      closedir(DIR *d);
#endif
