/* restart-check: a Linux program that writes, reads and maps files on an fsd mount while fsd restarts
 * (user/fsd/tools/test-restart-vm.py). Every line it prints starts with "restart-check:".
 *
 *   writer DIR N   writes DIR/w-1 .. DIR/w-N (64 KiB each, a pattern of its number) through one open file at a time,
 *                  syncing each; a call that fails (ESTALE: fsd's run went, EIO: a request went with it) is retried on
 *                  a new open, up to 50 times. "acked I" once w-I's fsync, its rename and its directory's fsync
 *                  all returned 0: only then is the name on the disk (a crash between the rename and the directory's
 *                  fsync may undo the rename, and the fsync then fails, as fsync must).
 *   mapper FILE N  maps FILE (1 MiB, shared) and fills it with round R's pattern for R = 1..N, msync each round, and
 *                  reads it back through a new descriptor. An msync that fails (the mapping's run went) maps the file
 *                  again and does the round over. "round R ok", or "round R BAD" when what was read back whole
 *                  differs; a read that fails (the run that answered it went) is read again.
 *   verify DIR N FILE ROUND   every w-I and the mapped file hold their patterns. "verified" or what is wrong. */
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

#define RECORD (64 << 10)
#define MAPPED (1 << 20)
#define TRIES 50

static void pattern(unsigned char *b, size_t n, uint64_t seed) {
    uint64_t x = seed * 0x9e3779b97f4a7c15ull + 1;
    for (size_t i = 0; i < n; i++) {
        x ^= x << 13; x ^= x >> 7; x ^= x << 17;
        b[i] = (unsigned char)x;
    }
}

static void pause_ms(int ms) { usleep(ms * 1000); }

static int write_record(const char *dir, int i, const unsigned char *data) {
    char path[512], tmp[512];
    snprintf(path, sizeof path, "%s/w-%d", dir, i);
    snprintf(tmp, sizeof tmp, "%s/.w-%d", dir, i);
    for (int attempt = 1; attempt <= TRIES; attempt++) {
        int fd = open(tmp, O_WRONLY | O_CREAT | O_TRUNC, 0644);
        if (fd < 0) { printf("restart-check: w-%d open: %s (try %d)\n", i, strerror(errno), attempt); fflush(stdout); pause_ms(200); continue; }
        size_t at = 0;
        int ok = 1;
        while (at < RECORD) {
            /* Small writes, so a restart lands among them. */
            ssize_t n = write(fd, data + at, 4096);
            if (n <= 0) { printf("restart-check: w-%d write at %zu: %s (try %d)\n", i, at, strerror(errno), attempt); ok = 0; break; }
            at += (size_t)n;
        }
        if (ok && fsync(fd) != 0) { printf("restart-check: w-%d fsync: %s (try %d)\n", i, strerror(errno), attempt); ok = 0; }
        close(fd);
        if (ok && rename(tmp, path) != 0) { printf("restart-check: w-%d rename: %s (try %d)\n", i, strerror(errno), attempt); ok = 0; }
        if (ok) {
            /* The rename is durable only once the directory's fsync says so. */
            int d = open(dir, O_RDONLY);
            if (d < 0) { printf("restart-check: w-%d directory open: %s (try %d)\n", i, strerror(errno), attempt); ok = 0; }
            else {
                if (fsync(d) != 0) { printf("restart-check: w-%d directory fsync: %s (try %d)\n", i, strerror(errno), attempt); ok = 0; }
                close(d);
            }
            if (ok) return 0;
        }
        fflush(stdout);
        pause_ms(200);
    }
    return -1;
}

static int writer(const char *dir, int n) {
    unsigned char *data = malloc(RECORD);
    for (int i = 1; i <= n; i++) {
        pattern(data, RECORD, (uint64_t)i);
        if (write_record(dir, i, data) != 0) { printf("restart-check: writer gave up at %d\n", i); return 1; }
        printf("restart-check: acked %d\n", i);
        fflush(stdout);
        pause_ms(20);
    }
    printf("restart-check: writer done %d\n", n);
    return 0;
}

static unsigned char *map_file(const char *file, int *fd) {
    for (int attempt = 1; attempt <= TRIES; attempt++) {
        *fd = open(file, O_RDWR | O_CREAT, 0644);
        if (*fd >= 0 && ftruncate(*fd, MAPPED) == 0) {
            void *at = mmap(NULL, MAPPED, PROT_READ | PROT_WRITE, MAP_SHARED, *fd, 0);
            if (at != MAP_FAILED) return at;
        }
        printf("restart-check: map %s: %s (try %d)\n", file, strerror(errno), attempt);
        fflush(stdout);
        if (*fd >= 0) close(*fd);
        pause_ms(200);
    }
    return NULL;
}

/* 0: the file holds `want`; 1: it differs (or is short); -1: it couldn't be read (open or a read failed: say which),
 * so nothing is known of its bytes. */
static int read_back(const char *file, const unsigned char *want) {
    unsigned char *got = malloc(MAPPED);
    int fd = open(file, O_RDONLY), result = -1;
    if (fd < 0) printf("restart-check: read back %s: open: %s\n", file, strerror(errno));
    if (fd >= 0) {
        size_t at = 0;
        while (at < MAPPED) {
            ssize_t n = pread(fd, got + at, MAPPED - at, (off_t)at);
            if (n < 0) { printf("restart-check: read back %s at %zu: %s\n", file, at, strerror(errno)); break; }
            if (n == 0) { printf("restart-check: read back %s: ends at %zu\n", file, at); result = 1; break; }
            at += (size_t)n;
        }
        if (at == MAPPED) result = memcmp(got, want, MAPPED) ? 1 : 0;
        close(fd);
    }
    free(got);
    return result;
}

static int mapper(const char *file, int rounds) {
    unsigned char *want = malloc(MAPPED);
    int fd, remaps = 0;
    unsigned char *map = map_file(file, &fd);
    if (!map) return 1;
    for (int r = 1; r <= rounds; r++) {
        pattern(want, MAPPED, 1000000 + (uint64_t)r);
        memcpy(map, want, MAPPED);
        if (msync(map, MAPPED, MS_SYNC) != 0) {
            printf("restart-check: round %d msync: %s; mapping again\n", r, strerror(errno));
            fflush(stdout);
            munmap(map, MAPPED);
            close(fd);
            if (++remaps > TRIES || !(map = map_file(file, &fd))) { printf("restart-check: mapper gave up at %d\n", r); return 1; }
            r--;
            continue;
        }
        int back = read_back(file, want);
        printf("restart-check: round %d %s\n", r, back == 0 ? "ok" : back < 0 ? "unreadable" : "BAD");
        fflush(stdout);
        if (back > 0) return 1;
        if (back < 0) r--;
        pause_ms(150);
    }
    printf("restart-check: mapper done %d (%d remaps)\n", rounds, remaps);
    return 0;
}

static int verify(const char *dir, int n, const char *file, int round) {
    unsigned char *want = malloc(MAPPED), *got = malloc(MAPPED);
    int bad = 0;
    for (int i = 1; i <= n; i++) {
        char path[512];
        snprintf(path, sizeof path, "%s/w-%d", dir, i);
        pattern(want, RECORD, (uint64_t)i);
        int fd = open(path, O_RDONLY);
        ssize_t got_n = fd >= 0 ? read(fd, got, MAPPED) : -1;
        if (fd >= 0) close(fd);
        if (got_n != RECORD || memcmp(got, want, RECORD)) { printf("restart-check: %s wrong (%zd bytes)\n", path, got_n); bad++; }
    }
    pattern(want, MAPPED, 1000000 + (uint64_t)round);
    if (read_back(file, want) != 0) { printf("restart-check: %s doesn't hold round %d\n", file, round); bad++; }
    printf(bad ? "restart-check: verify FAILED %d\n" : "restart-check: verified%.0d\n", bad);
    return bad != 0;
}

int main(int argc, char **argv) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    if (argc == 4 && !strcmp(argv[1], "writer")) return writer(argv[2], atoi(argv[3]));
    if (argc == 4 && !strcmp(argv[1], "mapper")) return mapper(argv[2], atoi(argv[3]));
    if (argc == 6 && !strcmp(argv[1], "verify")) return verify(argv[2], atoi(argv[3]), argv[4], atoi(argv[5]));
    fprintf(stderr, "usage: restart-check writer DIR N | mapper FILE N | verify DIR N FILE ROUND\n");
    return 2;
}
