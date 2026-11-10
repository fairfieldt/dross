/* The guest's half of crash-test.py: creates, appends, renames, unlinks and fsyncs in DIR until the machine is killed,
 * reporting on stdout what has become durable. It first checks what the last run left and reports that too.
 *   usage: crash-workload DIR [mmap] [ops=N]         with ops=N, ends after that many operations
 * Files start with a header naming their seed and length; every later byte follows from those, so any stale or misplaced
 * block shows. Sector files hold 512-byte records with a counter that only grows. Lines:
 *   CW have PATH SEED SIZE       found at the start          CW logack PATH LEN    the first LEN bytes are durable
 *   CW intent PATH SEED          about to become SEED        CW sector PATH I N    sector I has a counter of at least N
 *   CW ack PATH SEED             durably SEED (0: gone)      CW bad PATH WHY       a check failed */
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/random.h>
#include <sys/stat.h>
#include <termios.h>
#include <unistd.h>

#define MAGIC 0x31574353u
#define KEEP 24
#define SECTOR_FILE (64 << 10)
static const char *root;
static int dirfd_;
static int failed;
static uint64_t state;
static uint64_t rnd(void) { state ^= state << 13; state ^= state >> 7; state ^= state << 17; return state; }
static void say(const char *f, ...) __attribute__((format(printf, 1, 2)));
static void say(const char *f, ...) {
    char line[512];
    __builtin_va_list a;
    __builtin_va_start(a, f);
    int n = vsnprintf(line, sizeof line, f, a);
    __builtin_va_end(a);
    line[n] = '\n';
    if (write(1, line, n + 1) < 0) _exit(3);
    /* The harness reads what the disk may hold from these lines: each must be on the console before what it
     * announces happens, and the kernel writes program lines out after the call returns. */
    if (tcdrain(1) < 0) _exit(3);
}
static void die(const char *what, const char *path) { say("CW bad %s %s errno %d", path, what, errno); _exit(4); }
struct header { uint32_t magic, pad; uint64_t seed, size; };
/* A page's bytes follow from the seed and the page: stale blocks and blocks from other files differ. */
static void fill(uint8_t *out, uint64_t off, size_t n, uint64_t seed) {
    for (size_t i = 0; i < n; i++) { uint64_t at = off + i; out[i] = (uint8_t)((seed * 31 + (at / 4096) * 7 + at % 4096 + 1) & 255); }
}
static uint8_t buffer[1 << 20];
/* All of it, or -1 with why: a write cut short (the disk filled) is followed by one that fails and says. */
static int write_all(int fd, const uint8_t *data, size_t n) {
    while (n) {
        errno = 0;
        ssize_t w = write(fd, data, n);
        if (w <= 0) return -1;
        data += w;
        n -= (size_t)w;
    }
    return 0;
}
static int put(int fd, uint64_t seed, uint64_t size) {
    struct header h = { MAGIC, 0, seed, size };
    uint64_t at = 0;
    while (at < size) {
        size_t n = 1 + rnd() % (64 << 10);
        if (n > size - at) n = size - at;
        fill(buffer, at, n, seed);
        if (at < sizeof h) memcpy(buffer, (char *)&h + at, n < sizeof h - at ? n : sizeof h - at);
        if (write_all(fd, buffer, n)) return -1;
        at += n;
    }
    return 0;
}
static uint64_t new_seed(void) { return rnd() >> 1 | 1; }
static uint64_t pick_size(void) { unsigned r = rnd() % 10; return sizeof(struct header) + (r < 6 ? rnd() % 8192 : r < 9 ? rnd() % (256 << 10) : rnd() % (2 << 20)); }
static char *at(const char *fmt, ...) __attribute__((format(printf, 1, 2)));
static char *at(const char *fmt, ...) {
    static char paths[4][256];
    static int next;
    char *p = paths[next++ % 4];
    __builtin_va_list a;
    __builtin_va_start(a, fmt);
    vsnprintf(p, 256, fmt, a);
    __builtin_va_end(a);
    return p;
}
static void sync_dir(void) { if (fsync(dirfd_)) die("fsync directory", root); }
/* Replace by rename: durable when fsynced, else one of the two. */
static void replace(int durable) {
    unsigned k = rnd() % 16;
    uint64_t seed = new_seed(), size = pick_size();
    char *tmp = at("%s/t%u", root, k), *name = at("%s/f%u", root, k), *shown = at("f%u", k);
    int fd = open(tmp, O_CREAT | O_TRUNC | O_WRONLY, 0644);
    if (fd < 0) die("create", tmp);
    if (put(fd, seed, size)) die("write", tmp);
    if (durable && fsync(fd)) die("fsync", tmp);
    close(fd);
    say("CW intent %s %llu", shown, (unsigned long long)seed);
    if (rename(tmp, name)) die("rename", tmp);
    if (durable) { sync_dir(); say("CW ack %s %llu", shown, (unsigned long long)seed); }
}
static void remove_one(void) {
    unsigned k = rnd() % 16;
    char *name = at("%s/f%u", root, k), *shown = at("f%u", k);
    say("CW intent %s 0", shown);
    if (unlink(name) && errno != ENOENT) die("unlink", name);
    sync_dir();
    say("CW ack %s 0", shown);
}
static void log_append(int durable) {
    unsigned k = rnd() % 4;
    char *name = at("%s/l%u", root, k), *shown = at("l%u", k);
    int fd = open(name, O_CREAT | O_WRONLY | O_APPEND, 0644);
    if (fd < 0) die("open log", name);
    struct stat st;
    if (fstat(fd, &st)) die("fstat log", name);
    size_t n = 1 + rnd() % (durable ? 8192 : (128 << 10));
    fill(buffer, st.st_size, n, 7);
    if (write_all(fd, buffer, n)) die("append", name);
    if (durable) {
        if (fsync(fd)) die("fsync log", name);
        say("CW logack %s %llu", shown, (unsigned long long)st.st_size + n);
    }
    close(fd);
}
struct record { uint64_t counter, sector; uint8_t rest[496]; };
static void make_record(struct record *r, uint64_t counter, uint64_t sector) {
    r->counter = counter; r->sector = sector;
    memset(r->rest, (int)(counter * 13 + sector), sizeof r->rest);
}
static int record_ok(const struct record *r, uint64_t sector) {
    if (r->counter == 0 && r->sector == 0) { for (size_t i = 0; i < sizeof r->rest; i++) if (r->rest[i]) return 0; return 1; }
    if (r->sector != sector) return 0;
    for (size_t i = 0; i < sizeof r->rest; i++) if (r->rest[i] != (uint8_t)(r->counter * 13 + sector)) return 0;
    return 1;
}
static uint64_t counters[4][SECTOR_FILE / 512];
/* In-place rewrites, through write() or a shared mapping. */
static void sectors(int k, int mapped) {
    char *name = at("%s/%c%d", root, mapped ? 'm' : 'o', k), *shown = at("%c%d", mapped ? 'm' : 'o', k);
    int fd = open(name, O_CREAT | O_RDWR, 0644);
    if (fd < 0) die("open sector file", name);
    if (ftruncate(fd, SECTOR_FILE)) die("ftruncate", name);
    unsigned first = rnd() % (SECTOR_FILE / 512), count = 1 + rnd() % 8, table = k + (mapped ? 2 : 0);
    if (first + count > SECTOR_FILE / 512) count = SECTOR_FILE / 512 - first;
    struct record *map = 0;
    if (mapped) { map = mmap(0, SECTOR_FILE, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0); if (map == MAP_FAILED) die("mmap", name); }
    for (unsigned i = first; i < first + count; i++) {
        struct record r;
        make_record(&r, ++counters[table][i], i);
        if (mapped) map[i] = r;
        else if (pwrite(fd, &r, sizeof r, i * 512ull) != sizeof r) die("pwrite", name);
    }
    if (mapped) {
        if (msync(map, SECTOR_FILE, MS_SYNC)) die("msync", name);
        munmap(map, SECTOR_FILE);
    } else if (fsync(fd)) die("fsync sector file", name);
    close(fd);
    for (unsigned i = first; i < first + count; i++) say("CW sector %s %u %llu", shown, i, (unsigned long long)counters[table][i]);
}
/* What is only checked by e2fsck: directories, links, attributes, open unlinked files, and bursts that fill any queue. */
static void noise(void) {
    switch (rnd() % 7) {
    case 0: {
        char d[256];
        snprintf(d, sizeof d, "%s/d%u", root, (unsigned)(rnd() % 8));
        if (mkdir(d, 0755) && errno != EEXIST) die("mkdir", d);
        for (unsigned i = 0, n = rnd() % 16; i < n; i++) {
            char *f = at("%s/n%u", d, i);
            int fd = open(f, O_CREAT | O_TRUNC | O_WRONLY, 0640);
            if (fd < 0) die("create", f);
            if (put(fd, new_seed(), pick_size() % 16384 + 24)) die("write", f);
            close(fd);
        }
        break;
    }
    case 1: {
        char d[256];
        snprintf(d, sizeof d, "%s/d%u", root, (unsigned)(rnd() % 8));
        for (unsigned i = 0; i < 16; i++) { char *f = at("%s/n%u", d, i); if (unlink(f) && errno != ENOENT && errno != ENOTDIR) die("unlink", f); }
        if (rmdir(d) && errno != ENOENT && errno != ENOTEMPTY) die("rmdir", d);
        break;
    }
    case 2: {
        char *a = at("%s/t%u", root, (unsigned)(rnd() % 16)), *l = at("%s/h%u", root, (unsigned)(rnd() % 4));
        unlink(l);
        if (link(a, l) && errno != ENOENT) die("link", a);
        char *s = at("%s/s%u", root, (unsigned)(rnd() % 4));
        unlink(s);
        if (symlink("f1", s)) die("symlink", s);
        break;
    }
    case 3: {
        char *f = at("%s/f%u", root, (unsigned)(rnd() % 16));
        if (chmod(f, 0600 | (rnd() & 044)) && errno != ENOENT) die("chmod", f);
        break;
    }
    case 4: {
        char *f = at("%s/x-unlinked", root);
        int fd = open(f, O_CREAT | O_TRUNC | O_RDWR, 0644);
        if (fd < 0) die("create", f);
        if (put(fd, new_seed(), pick_size())) die("write", f);
        if (unlink(f)) die("unlink", f);
        if (put(fd, new_seed(), pick_size() % 65536)) die("write unlinked", f);
        close(fd);
        break;
    }
    case 5: {
        char *f = at("%s/b%u", root, (unsigned)(rnd() % 2));
        int fd = open(f, O_CREAT | O_TRUNC | O_WRONLY, 0644);
        if (fd < 0) die("create", f);
        if (put(fd, new_seed(), (rnd() % (8 << 20)) + 24)) die("burst", f);
        close(fd);
        break;
    }
    case 6: {
        char *f = at("%s/b%u", root, (unsigned)(rnd() % 2));
        struct stat st;
        if (!stat(f, &st) && st.st_size > 24 && truncate(f, 24 + rnd() % (st.st_size - 24))) die("truncate", f);
        break;
    }
    }
}
/* Whatever the last run left: every byte of every file must follow from its name or header. */
static void check_tree(const char *dir, const char *shown_dir) {
    DIR *d = opendir(dir);
    if (!d) die("opendir", dir);
    struct dirent *e;
    for (;;) {
        errno = 0;
        if (!(e = readdir(d))) { if (errno) { failed = 1; say("CW bad %s readdir errno %d", shown_dir, errno); } break; }
        if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")) continue;
        char path[256], shown[256];
        snprintf(path, sizeof path, "%s/%s", dir, e->d_name);
        snprintf(shown, sizeof shown, "%s%s", shown_dir, e->d_name);
        struct stat st;
        if (lstat(path, &st)) { failed = 1; say("CW bad %s lstat errno %d", shown, errno); continue; }
        if (S_ISDIR(st.st_mode)) { char sub[256]; snprintf(sub, sizeof sub, "%s/", shown); check_tree(path, sub); continue; }
        if (!S_ISREG(st.st_mode)) continue;
        int fd = open(path, O_RDONLY);
        if (fd < 0) { failed = 1; say("CW bad %s open errno %d", shown, errno); continue; }
        uint64_t seed = 0, off = 0;
        char kind = e->d_name[0];
        int bad = 0;
        if (kind == 'l') seed = 7;
        while (off < (uint64_t)st.st_size) {
            ssize_t n = pread(fd, buffer, sizeof buffer, off);
            if (n <= 0) { failed = 1; say("CW bad %s read errno %d", shown, errno); bad = 1; break; }
            if (kind == 'o' || kind == 'm') {
                for (uint64_t i = 0; i + 512 <= (uint64_t)n; i += 512) {
                    struct record *r = (void *)(buffer + i);
                    uint64_t sector = (off + i) / 512;
                    if (!record_ok(r, sector)) { failed = 1; bad = 1; say("CW bad %s sector %llu", shown, (unsigned long long)sector); break; }
                    counters[(e->d_name[1] - '0') + (kind == 'm' ? 2 : 0)][sector] = r->counter;
                }
            } else {
                uint64_t skip = 0;
                if (kind != 'l' && off == 0) {
                    struct header h;
                    if (n < (ssize_t)sizeof h) { if (kind == 'f') { failed = 1; bad = 1; say("CW bad %s short", shown); } break; }
                    memcpy(&h, buffer, sizeof h);
                    if (h.magic != MAGIC || (kind == 'f' && h.size != (uint64_t)st.st_size)) { failed = 1; bad = 1; say("CW bad %s header", shown); break; }
                    seed = h.seed;
                    skip = sizeof h;
                }
                static uint8_t want[sizeof buffer];
                fill(want, off, n, seed);
                if (memcmp(buffer + skip, want + skip, n - skip)) { failed = 1; bad = 1; say("CW bad %s content near %llu", shown, (unsigned long long)off); break; }
            }
            off += n;
        }
        close(fd);
        if (!bad) say("CW have %s %llu %llu", shown, (unsigned long long)seed, (unsigned long long)st.st_size);
    }
    closedir(d);
}
int main(int argc, char **argv) {
    if (argc < 2) return 2;
    root = argv[1];
    int mapped = 0;
    long remaining = -1;
    for (int i = 2; i < argc; i++) {
        if (!strcmp(argv[i], "mmap")) mapped = 1;
        else if (!strncmp(argv[i], "ops=", 4)) remaining = atol(argv[i] + 4);
    }
    if (getrandom(&state, sizeof state, 0) != sizeof state) return 2;
    state |= 1;
    if (mkdir(root, 0755) && errno != EEXIST) die("mkdir", root);
    dirfd_ = open(root, O_RDONLY | O_DIRECTORY);
    if (dirfd_ < 0) die("open directory", root);
    check_tree(root, "");
    if (failed) return 5;
    sync();
    say("CW synced");
    while (remaining--) {
        unsigned r = rnd() % 100;
        if (r < 25) replace(1);
        else if (r < 35) replace(0);
        else if (r < 45) remove_one();
        else if (r < 60) log_append(1);
        else if (r < 70) log_append(0);
        else if (r < 80) sectors(rnd() % 2, 0);
        else if (r < 85 && mapped) sectors(rnd() % 2, 1);
        else noise();
    }
    say("CW done");
    return 0;
}
