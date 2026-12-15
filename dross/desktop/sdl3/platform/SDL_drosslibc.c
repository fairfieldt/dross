/* Where the native runtime's C library (toolchain/c-runtime) has less than SDL's POSIX code asks for. */
#include "SDL_internal.h"

/* SDL's pthread threads without priorities, which SDL leaves out for RISC OS. */
#define SDL_PLATFORM_RISCOS 1
#include "thread/pthread/SDL_systhread.c"

/* Its streams have no descriptors. SDL asks to sync one and to name it in a property. */
int fileno(FILE *file) { return -1; }
