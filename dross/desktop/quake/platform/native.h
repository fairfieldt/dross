/*
 * Included first in every C file of the native build (build.rs, __dross__): what the engine calls that the native
 * runtime's headers don't declare, and the platform layer's part in surviving a lost GPU device. native.c defines it.
 */
#ifndef OSCAR_QUAKE_NATIVE_H
#define OSCAR_QUAKE_NATIVE_H
#include <pthread.h>

/* The runtime sets a thread's stack size but doesn't report it. */
int pthread_attr_getstacksize (const pthread_attr_t *attr, size_t *size);

/* Whether the GPU device is lost: the engine's submits and waits do nothing until it recreates the device. */
int oscar_vulkan_device_lost (void);
/* Marks the device lost, logging the call that showed it the first time. */
void oscar_vulkan_note_lost (const char *call, int result);
/* Destroys every object of the device (a VkDevice) that the engine left, newest first, then the device itself; the
 * device is no longer lost. Returns how many objects that was. */
unsigned oscar_vulkan_release_device (void *device);
#endif
