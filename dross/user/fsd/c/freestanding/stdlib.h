/* Minimal freestanding stdlib.h for the bare GNU m68k toolchain; allocation is fsd's Rust side. */
#ifndef _DROSS_STDLIB_H
#define _DROSS_STDLIB_H
#include <stddef.h>
void *malloc(size_t size);
void *calloc(size_t count, size_t size);
void *realloc(void *ptr, size_t size);
void free(void *ptr);
void qsort(void *base, size_t count, size_t width, int (*compare)(const void *, const void *));
#endif
