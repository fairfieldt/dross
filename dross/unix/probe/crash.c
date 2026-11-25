/* Dies on purpose, for unixd's crash report (user/unixd/src/compat/linux/unix/crash.rs): `crash segv` writes to an
 * unmapped address two calls deep; `crash abort` calls abort(). aarch64/test-virtio.py crash-reports checks the
 * report. Build with frame pointers so the report's frame walk has something to follow. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

__attribute__((noinline)) static void inner(volatile int *at) { *at = 1; }
__attribute__((noinline)) static void outer(volatile int *at) { inner(at); __asm__ volatile("" ::: "memory"); }

int main(int argc, char **argv) {
    const char *mode = argc > 1 ? argv[1] : "segv";
    printf("crash-probe: %s\n", mode);
    fflush(stdout);
    if (strcmp(mode, "abort") == 0) abort();
    outer((volatile int *)0xdead0000);
    printf("crash-probe: still running, which a fault should have prevented\n");
    return 0;
}
