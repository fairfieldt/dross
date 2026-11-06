/* More files open at once than one program usually holds, through fsd: each keeps what was written to it, while all the others
 * stay open and after they close, and what an open, read and close costs with them all open.
 *   usage: manyfiles DIR COUNT */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#define MOST 4000
#define TRIALS 2000
static int fds[MOST];
static const char *dir;
#define fail(what, i) do { printf("manyfiles: FAIL %s of file %d: %s\n", what, i, strerror(errno)); exit(1); } while (0)

static char *path(int i) {
    static char name[256];
    snprintf(name, sizeof name, "%s/f%d", dir, i);
    return name;
}
static int text(int i, char *out, size_t size) { return snprintf(out, size, "file %d of many", i); }
static void compare(int fd, int i) {
    char want[64], got[64];
    int length = text(i, want, sizeof want);
    if (pread(fd, got, sizeof got, 0) != length || memcmp(want, got, length))
        fail("reading back", i);
}
/* Microseconds for an open, a read and a close of a file nothing else has open. */
static double cost(void) {
    char got[64];
    struct timespec from, to;
    clock_gettime(CLOCK_MONOTONIC, &from);
    for (int t = 0; t < TRIALS; t++) {
        int fd = open(path(MOST), O_RDONLY | O_CLOEXEC);
        if (fd < 0 || read(fd, got, sizeof got) < 0 || close(fd))
            fail("timing", MOST);
    }
    clock_gettime(CLOCK_MONOTONIC, &to);
    return ((to.tv_sec - from.tv_sec) * 1e9 + (to.tv_nsec - from.tv_nsec)) / 1e3 / TRIALS;
}

int main(int argc, char **argv) {
    int count = argc == 3 ? atoi(argv[2]) : 0;
    if (count < 1 || count > MOST)
        return 2;
    dir = argv[1];
    mkdir(dir, 0755);
    int probe = open(path(MOST), O_CREAT | O_WRONLY | O_CLOEXEC, 0644);
    if (probe < 0 || write(probe, "probe", 5) != 5 || close(probe))
        fail("making", MOST);
    double none = cost();
    for (int i = 0; i < count; i++) {
        char want[64];
        int length = text(i, want, sizeof want);
        fds[i] = open(path(i), O_CREAT | O_RDWR | O_CLOEXEC, 0644);
        if (fds[i] < 0)
            fail("opening", i);
        if (write(fds[i], want, length) != length)
            fail("writing", i);
    }
    printf("manyfiles: %d open\n", count);
    for (int i = 0; i < count; i++)
        compare(fds[i], i);
    double all = cost();
    for (int i = 0; i < count; i++)
        if (close(fds[i]))
            fail("closing", i);
    /* Closed means closed: all of them can open again, and still say the same. */
    for (int i = 0; i < count; i++) {
        fds[i] = open(path(i), O_RDONLY | O_CLOEXEC);
        if (fds[i] < 0)
            fail("reopening", i);
        compare(fds[i], i);
    }
    for (int i = 0; i < count; i++)
        close(fds[i]);
    printf("manyfiles: open, read and close: %.1f us with none open, %.1f us with %d open\n", none, all, count);
    printf("manyfiles: passed\n");
    return 0;
}
