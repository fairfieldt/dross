/* Shared file mappings on a writable mount, with two processes, and how a large mapping behaves.
 *   usage: maptest DIR               coherence, msync, growth, truncation, last unmap
 *          maptest DIR verify        what the first run left, after a reboot
 *          maptest FILE large        maps a large file while another process times lookups beside it */
#define _GNU_SOURCE
#include <dirent.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }
static int failures;
#define CHECK(c) do { if (c) printf("maptest: ok   %s\n", #c); else { printf("maptest: FAIL %s (line %d)\n", #c, __LINE__); failures++; } fflush(stdout); } while (0)
static void wait_for(volatile char *at, char want) { for (int i = 0; i < 20000 && *at != want; i++) usleep(1000); }
static void coherence(const char *dir) {
    char path[256];
    snprintf(path, sizeof path, "%s/shared", dir);
    int fd = open(path, O_CREAT | O_TRUNC | O_RDWR, 0644);
    CHECK(fd >= 0);
    CHECK(posix_fallocate(fd, 0, 1 << 20) == 0);
    struct stat st;
    CHECK(fstat(fd, &st) == 0 && st.st_size == 1 << 20);
    char *a = mmap(0, 1 << 20, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    CHECK(a != MAP_FAILED);
    /* The mapping stays after its descriptor closes, as Mesa's index does. */
    close(fd);
    pid_t child = fork();
    if (child == 0) {
        /* A second process, with its own open and mapping of the same file. */
        int own = open(path, O_RDWR);
        char *b = mmap(0, 1 << 20, PROT_READ | PROT_WRITE, MAP_SHARED, own, 0);
        if (b == MAP_FAILED) _exit(10);
        for (int i = 0; i < 20000 && b[0] != 'P'; i++) usleep(1000);
        if (b[0] != 'P') _exit(11);
        b[1] = 'C';
        char byte = 0;
        if (pwrite(own, "W", 1, 2) != 1) _exit(12);
        for (int i = 0; i < 20000 && b[3] != 'R'; i++) usleep(1000);
        if (b[3] != 'R') _exit(13);
        if (pread(own, &byte, 1, 4) != 1 || byte != 'S') _exit(14);
        if (msync(b, 1 << 20, MS_SYNC)) _exit(15);
        _exit(0);
    }
    a[0] = 'P';
    wait_for(a + 1, 'C');
    CHECK(a[1] == 'C');
    wait_for(a + 2, 'W');
    CHECK(a[2] == 'W');
    a[4] = 'S';
    a[3] = 'R';
    int status = -1;
    waitpid(child, &status, 0);
    CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    /* read() sees a store at once; a store past a chunk stays too. */
    int rd = open(path, O_RDONLY);
    char got[5] = {0};
    CHECK(pread(rd, got, 5, 0) == 5 && !memcmp(got, "PCWRS", 5));
    a[(1 << 20) - 1] = 'E';
    CHECK(msync(a, 1 << 20, MS_SYNC) == 0);
    char end = 0;
    CHECK(pread(rd, &end, 1, (1 << 20) - 1) == 1 && end == 'E');
    CHECK(msync(a, 4096, MS_ASYNC) == 0);
    /* Growth: an old mapping and a new, larger one are the same memory. */
    int rw = open(path, O_RDWR);
    CHECK(ftruncate(rw, 3 << 20) == 0);
    char *big = mmap(0, 3 << 20, PROT_READ | PROT_WRITE, MAP_SHARED, rw, 0);
    CHECK(big != MAP_FAILED);
    a[7] = 'A';
    CHECK(big[7] == 'A');
    big[8] = 'B';
    CHECK(a[8] == 'B');
    big[(2 << 20) + 5] = 'G';
    CHECK(pread(rd, &end, 1, (2 << 20) + 5) == 1 && end == 'G');
    CHECK(pwrite(rw, "H", 1, (2 << 20) + 6) == 1 && big[(2 << 20) + 6] == 'H');
    /* A write past the end of the file, and truncation. */
    CHECK(ftruncate(rw, 1 << 20) == 0);
    CHECK(big[(1 << 20) + 1] == 0);
    CHECK(pread(rd, &end, 1, (2 << 20) + 5) == 0);
    munmap(big, 3 << 20);
    /* A private mapping: its stores stay its own. */
    char *private_ = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE, rw, 0);
    CHECK(private_ != MAP_FAILED);
    private_[20] = 'Z';
    CHECK(pread(rd, &end, 1, 20) == 1 && end != 'Z');
    munmap(private_, 4096);
    /* A read-only descriptor can't map for writing, nor a read-only mapping become writable. */
    CHECK(mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, rd, 0) == MAP_FAILED);
    char *ro = mmap(0, 4096, PROT_READ, MAP_PRIVATE, rd, 0);
    CHECK(ro != MAP_FAILED && mprotect(ro, 4096, PROT_READ | PROT_WRITE) != 0);
    munmap(ro, 4096);
    /* Unlinked while mapped: still there until the last unmap. */
    snprintf(path, sizeof path, "%s/gone", dir);
    int g = open(path, O_CREAT | O_TRUNC | O_RDWR, 0644);
    CHECK(ftruncate(g, 8192) == 0);
    char *gone = mmap(0, 8192, PROT_READ | PROT_WRITE, MAP_SHARED, g, 0);
    CHECK(gone != MAP_FAILED && unlink(path) == 0);
    gone[0] = 'U';
    CHECK(pread(g, &end, 1, 0) == 1 && end == 'U');
    close(g);
    munmap(gone, 8192);
    /* What the last unmap writes back, with no msync, survives: see verify. */
    a[100] = 'M';
    a[1 << 18] = 'N';
    munmap(a, 1 << 20);
    close(rw);
    close(rd);
    snprintf(path, sizeof path, "%s/shared", dir);
    rd = open(path, O_RDONLY);
    CHECK(pread(rd, &end, 1, 100) == 1 && end == 'M');
    /* A replaced file is a different file. */
    char other[256];
    snprintf(other, sizeof other, "%s/other", dir);
    int o = open(other, O_CREAT | O_TRUNC | O_RDWR, 0644);
    CHECK(pwrite(o, "new", 3, 0) == 3);
    close(o);
    char *old = mmap(0, 4096, PROT_READ, MAP_SHARED, rd, 0);
    CHECK(old != MAP_FAILED && old[0] == 'P');
    CHECK(rename(other, path) == 0);
    int fresh = open(path, O_RDONLY);
    char *replaced = mmap(0, 4096, PROT_READ, MAP_SHARED, fresh, 0);
    CHECK(replaced != MAP_FAILED && !memcmp(replaced, "new", 3));
    CHECK(old[0] == 'P');
    /* The last unmap writes back, with no msync: sync afterwards, and verify reads it after a reboot. */
    snprintf(path, sizeof path, "%s/kept", dir);
    int k = open(path, O_CREAT | O_TRUNC | O_RDWR, 0644);
    CHECK(ftruncate(k, 300000) == 0);
    char *kept = mmap(0, 300000, PROT_READ | PROT_WRITE, MAP_SHARED, k, 0);
    CHECK(kept != MAP_FAILED);
    close(k);
    memcpy(kept + 5, "first", 5);
    memcpy(kept + 200000, "second", 6);
    munmap(kept, 300000);
    for (int i = 0; i < 100; i++) usleep(1000);
    sync();
}
/* A file mapped on demand: some of it in memory, some still only on the disk. */
static void partly_loaded(const char *dir) {
    enum { MIB = 1 << 20, SIZE = 5 * MIB };
    char path[256];
    snprintf(path, sizeof path, "%s/partly", dir);
    int fd = open(path, O_CREAT | O_TRUNC | O_RDWR, 0644);
    CHECK(fd >= 0);
    static unsigned char block[SIZE], back[SIZE];
    for (int i = 0; i < SIZE; i++) block[i] = (unsigned char)(i / 4096 * 7 + i);
    CHECK(pwrite(fd, block, SIZE, 0) == SIZE);
    /* Through a new description, so that this is the file and not what was just written. */
    fsync(fd);
    unsigned char *a = mmap(0, SIZE, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    CHECK(a != MAP_FAILED);
    /* Only the second megabyte comes in. */
    CHECK(a[MIB + 5] == block[MIB + 5]);
    /* A read across what is loaded and what isn't must be whole: a short read looks like the end of the file. */
    CHECK(pread(fd, back, 3 * MIB, MIB / 2) == 3 * MIB && !memcmp(back, block + MIB / 2, 3 * MIB));
    /* A store in a loaded part shows in a read at once; a write to a part not loaded shows when that part comes in. */
    a[MIB + 9] = 0xa5;
    CHECK(pread(fd, back, 1, MIB + 9) == 1 && back[0] == 0xa5);
    block[MIB + 9] = 0xa5;
    block[3 * MIB + 3] = 0x5a;
    CHECK(pwrite(fd, block + 3 * MIB + 3, 1, 3 * MIB + 3) == 1);
    CHECK(a[3 * MIB + 3] == 0x5a);
    /* And a write to a loaded part shows in the mapping. */
    block[MIB + 11] = 0x3c;
    CHECK(pwrite(fd, block + MIB + 11, 1, MIB + 11) == 1 && a[MIB + 11] == 0x3c);
    /* Stores beside a write are kept: the chunk isn't called clean. */
    a[MIB + 13] = 0x77;
    block[MIB + 13] = 0x77;
    CHECK(msync(a, SIZE, MS_SYNC) == 0);
    CHECK(pread(fd, back, SIZE, 0) == SIZE && !memcmp(back, block, SIZE));
    /* Truncated in the part not loaded, then in the part that is; grown again, it's zero. */
    CHECK(ftruncate(fd, 4 * MIB + 100) == 0);
    CHECK(ftruncate(fd, MIB + 100) == 0);
    CHECK(a[MIB + 200] == 0);
    CHECK(ftruncate(fd, 2 * MIB) == 0);
    CHECK(pread(fd, back, MIB, MIB) == MIB && !memcmp(back, block + MIB, 100));
    int zeros = 1;
    for (int i = 100; i < MIB; i++) if (back[i]) zeros = 0;
    CHECK(zeros);
    munmap(a, SIZE);
    /* A program's own file: read through memory, copied by a private mapping, across a fork. */
    unsigned char *p = mmap(0, 2 * MIB, PROT_READ | PROT_WRITE, MAP_PRIVATE, fd, 0);
    CHECK(p != MAP_FAILED && p[MIB + 50] == block[MIB + 50]);
    p[0] = 0x11;
    CHECK(pread(fd, back, 1, 0) == 1 && back[0] != 0x11);
    munmap(p, 2 * MIB);
    unsigned char *ro = mmap(0, 2 * MIB, PROT_READ, MAP_PRIVATE, fd, 0);
    pid_t c = fork();
    if (c == 0) _exit(ro[MIB + 60] == block[MIB + 60] ? 0 : 1);
    int status;
    waitpid(c, &status, 0);
    CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    /* The kernel reading a page of it for a system call, not yet loaded in this mapping's clusters. */
    int out = open(path, O_RDWR);
    char other[256];
    snprintf(other, sizeof other, "%s/copied", dir);
    int w = open(other, O_CREAT | O_TRUNC | O_WRONLY, 0644);
    munmap(ro, 2 * MIB);
    ro = mmap(0, 2 * MIB, PROT_READ, MAP_SHARED, out, 0);
    CHECK(write(w, ro + MIB + 4096, 4096) == 4096);
    close(w);
    w = open(other, O_RDONLY);
    /* (Truncated above: past the first hundred bytes of this megabyte, zero.) */
    static const unsigned char nothing[4096];
    CHECK(read(w, back, 4096) == 4096 && !memcmp(back, nothing, 4096));
    close(w);
    munmap(ro, 2 * MIB);
    close(out);
    close(fd);
}
static long free_kb(void) {
    FILE *f = fopen("/proc/meminfo", "r");
    char line[128];
    long kb = -1;
    while (f && fgets(line, sizeof line, f)) if (sscanf(line, "MemFree: %ld", &kb) == 1) break;
    if (f) fclose(f);
    return kb;
}
static void large(const char *path) {
    struct stat st;
    if (stat(path, &st)) { perror(path); exit(1); }
    char dir[256];
    snprintf(dir, sizeof dir, "%s", path);
    *strrchr(dir, '/') = 0;
    int pipefd[2];
    if (pipe(pipefd)) exit(1);
    pid_t prober = fork();
    if (prober == 0) {
        /* Beside the mapping: lookups in the same mount, and listing its directory. */
        close(pipefd[1]);
        /* While only reading goes on, and then with this changing the filesystem too: the parent says when. */
        double worst[2] = {0}, sum[2] = {0}, worst_change = 0, sum_change = 0;
        long count[2] = {0};
        int changing = 0;
        fcntl(pipefd[0], F_SETFL, O_NONBLOCK);
        char c;
        char other[300], temp[300];
        snprintf(temp, sizeof temp, "%s/prober", dir);
        for (;;) {
            ssize_t got = read(pipefd[0], &c, 1);
            if (got == 0) break;
            if (got == 1) changing = 1;
            /* As ls -l does. */
            double t0 = now();
            struct stat s;
            stat(dir, &s);
            DIR *d = opendir(dir);
            if (d) {
                struct dirent *e;
                while ((e = readdir(d))) { snprintf(other, sizeof other, "%s/%s", dir, e->d_name); lstat(other, &s); }
                closedir(d);
            }
            double t = now() - t0;
            if (t > worst[changing]) worst[changing] = t;
            sum[changing] += t;
            count[changing]++;
            usleep(2000);
            if (!changing) continue;
            t0 = now();
            int f = open(temp, O_CREAT | O_WRONLY, 0644);
            if (f >= 0) { close(f); unlink(temp); }
            t = now() - t0;
            if (t > worst_change) worst_change = t;
            sum_change += t;
            usleep(2000);
        }
        for (int i = 0; i < 2; i++)
            printf("maptest: beside it, %s, %ld listings with lstat: worst %.1f ms, mean %.2f ms\n", i ? "changing files too" : "only reading", count[i], worst[i] * 1000, count[i] ? sum[i] / count[i] * 1000 : 0);
        printf("maptest: beside it, %ld create+unlink: worst %.1f ms, mean %.2f ms\n", count[1], worst_change * 1000, count[1] ? sum_change / count[1] * 1000 : 0);
        fflush(stdout);
        _exit(0);
    }
    close(pipefd[0]);
    int fd = open(path, O_RDONLY);
    long before = free_kb();
    double t0 = now();
    void *a = mmap(0, st.st_size, PROT_READ, MAP_SHARED, fd, 0);
    double t1 = now();
    if (a == MAP_FAILED) { perror("mmap"); exit(1); }
    printf("maptest: first mmap of %lld MiB: %.2f s, %.0f MiB/s, %ld MiB of memory taken\n", (long long)st.st_size >> 20, t1 - t0, (st.st_size >> 20) / (t1 - t0), (before - free_kb()) / 1024);
    t1 = now();
    volatile unsigned char one = ((unsigned char *)a)[st.st_size / 2];
    (void)one;
    printf("maptest: one page from its middle: %.1f ms, %ld MiB of memory taken\n", (now() - t1) * 1000, (before - free_kb()) / 1024);
    t1 = now();
    uint64_t sum = 0;
    for (off_t i = 0; i < st.st_size; i += 4096) {
        sum += ((unsigned char *)a)[i];
        if (i == st.st_size / 2 / 4096 * 4096 && write(pipefd[1], "c", 1) != 1) failures++;
    }
    printf("maptest: touching every page %.2f s, sum %llu\n", now() - t1, (unsigned long long)sum);
    double t2 = now();
    void *b = mmap(0, st.st_size, PROT_READ, MAP_SHARED, fd, 0);
    printf("maptest: second mmap, with the first alive: %.1f ms, same memory: %s\n", (now() - t2) * 1000, b != MAP_FAILED && !memcmp(a, b, 4096) ? "yes" : "NO");
    close(pipefd[1]);
    int status;
    waitpid(prober, &status, 0);
    /* If the mount can write, the mapping follows the file. */
    int w = open(path, O_WRONLY);
    if (w >= 0) {
        unsigned char old = ((unsigned char *)b)[1 << 20];
        unsigned char next = old + 1;
        if (pwrite(w, &next, 1, 1 << 20) == 1) {
            printf("maptest: after a write: %s\n", ((unsigned char *)b)[1 << 20] == next ? "the mapping shows it" : "STALE MAPPING");
            if (((unsigned char *)b)[1 << 20] != next) failures++;
            if (pwrite(w, &old, 1, 1 << 20) != 1) failures++;
        }
        close(w);
    }
    munmap(a, st.st_size);
    munmap(b, st.st_size);
    double t3 = now();
    void *c = mmap(0, st.st_size, PROT_READ, MAP_SHARED, fd, 0);
    printf("maptest: mmap after all were unmapped: %.2f s\n", now() - t3);
    munmap(c, st.st_size);
}
/* Small reads share what one read brought (OpenFile::read_along in unixd): a change must still show at once. */
static void small_reads(const char *dir) {
    char path[256], other[256], back[1024], block[8192];
    snprintf(path, sizeof path, "%s/small", dir);
    snprintf(other, sizeof other, "%s/small-link", dir);
    int w = open(path, O_CREAT | O_RDWR | O_TRUNC, 0644), r = open(path, O_RDONLY);
    CHECK(w >= 0 && r >= 0);
    memset(block, 'a', sizeof block);
    for (int i = 0; i < 12; i++) CHECK(write(w, block, sizeof block) == sizeof block);
    CHECK(read(r, back, 1024) == 1024 && back[0] == 'a');
    /* Through another descriptor, and another name. */
    CHECK(pwrite(w, "b", 1, 2000) == 1);
    CHECK(pread(r, back, 1, 2000) == 1 && back[0] == 'b');
    CHECK(link(path, other) == 0);
    int l = open(other, O_WRONLY);
    CHECK(l >= 0 && pread(r, back, 1, 3000) == 1);
    CHECK(pwrite(l, "c", 1, 3000) == 1);
    CHECK(pread(r, back, 1, 3000) == 1 && back[0] == 'c');
    CHECK(close(l) == 0);
    /* From another process. */
    CHECK(pread(r, back, 1, 4000) == 1 && back[0] == 'a');
    pid_t child = fork();
    if (child == 0) _exit(pwrite(w, "d", 1, 4000) == 1 ? 0 : 1);
    int status;
    CHECK(waitpid(child, &status, 0) == child && status == 0);
    CHECK(pread(r, back, 1, 4000) == 1 && back[0] == 'd');
    /* Mapped writable after being read. */
    char *m = mmap(0, 8192, PROT_READ | PROT_WRITE, MAP_SHARED, w, 0);
    CHECK(m != MAP_FAILED);
    m[5000] = 'e';
    CHECK(pread(r, back, 1, 5000) == 1 && back[0] == 'e');
    m[5001] = 'f';
    CHECK(pread(r, back, 2, 5000) == 2 && !memcmp(back, "ef", 2));
    CHECK(munmap(m, 8192) == 0);
    CHECK(pread(r, back, 1, 5001) == 1 && back[0] == 'f');
    /* Growing and shrinking: a read past what it brought asks again, and SEEK_END asks for the size. */
    off_t size = lseek(r, 0, SEEK_END);
    CHECK(size == 12 * (off_t)sizeof block);
    CHECK(read(r, back, 1024) == 0);
    CHECK(pwrite(w, "g", 1, size) == 1);
    CHECK(read(r, back, 1024) == 1 && back[0] == 'g');
    CHECK(lseek(r, 0, SEEK_END) == size + 1);
    CHECK(pread(r, back, 1, 100) == 1);
    CHECK(ftruncate(w, 200) == 0);
    CHECK(pread(r, back, 1024, 100) == 100);
    CHECK(pread(r, back, 1, 300) == 0);
    CHECK(lseek(r, 0, SEEK_END) == 200);
    CHECK(close(r) == 0 && close(w) == 0 && unlink(path) == 0 && unlink(other) == 0);
}

static void verify(const char *dir) {
    char path[256];
    snprintf(path, sizeof path, "%s/shared", dir);
    /* `shared` was replaced at the end of the first run: the replacement must be there. */
    int fd = open(path, O_RDONLY);
    char got[3] = {0};
    CHECK(fd >= 0 && pread(fd, got, 3, 0) == 3 && !memcmp(got, "new", 3));
    snprintf(path, sizeof path, "%s/kept", dir);
    fd = open(path, O_RDONLY);
    char word[6] = {0};
    CHECK(fd >= 0 && pread(fd, word, 5, 5) == 5 && !memcmp(word, "first", 5));
    CHECK(pread(fd, word, 6, 200000) == 6 && !memcmp(word, "second", 6));
}
int main(int argc, char **argv) {
    if (argc < 2) return 2;
    setvbuf(stdout, 0, _IOLBF, 0);
    if (argc > 2 && !strcmp(argv[2], "large")) large(argv[1]);
    else if (argc > 2 && !strcmp(argv[2], "verify")) verify(argv[1]);
    else { coherence(argv[1]); partly_loaded(argv[1]); small_reads(argv[1]); }
    printf("maptest: %s\n", failures ? "FAILED" : "ok");
    return failures ? 1 : 0;
}
