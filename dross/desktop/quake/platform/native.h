/*
 * Included first in every C file of the native build (build.rs, __dross__): what the engine calls that the native
 * runtime's headers don't declare. native.c defines it.
 */
#ifndef OSCAR_QUAKE_NATIVE_H
#define OSCAR_QUAKE_NATIVE_H
#include <pthread.h>

/* The runtime sets a thread's stack size but doesn't report it. */
int pthread_attr_getstacksize (const pthread_attr_t *attr, size_t *size);
#endif
