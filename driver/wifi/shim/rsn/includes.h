#ifndef DROSS_RSN_INCLUDES_H
#define DROSS_RSN_INCLUDES_H
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include <stdarg.h>
#include <limits.h>
long strtol(const char *, char **, int);
int abs(int);
void free(void *ptr);
void abort(void);
int isspace(int);
int atoi(const char *);
int vsnprintf(char *, size_t, const char *, va_list);
void qsort(void *, size_t, size_t, int (*)(const void *, const void *));
void *memset(void *, int, size_t);

typedef struct deck_FILE FILE;
typedef long ssize_t;
#define __BYTE_ORDER 1234
#define __LITTLE_ENDIAN 1234
#define __BIG_ENDIAN 4321
#ifndef __APPLE__
#define bswap_16 __builtin_bswap16
#define bswap_32 __builtin_bswap32
#endif
#define bswap_64 __builtin_bswap64
#define EINVAL 22
#define ENOMEM 12
#define ENOENT 2
#define EBUSY 16
#define EIO 5
#endif
