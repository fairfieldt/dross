/* Scanning a directory while it changes, on the disk and in the RAM tree: what isn't removed or added during the scan is
 * returned exactly once, whichever calls the entries come in. `make` lays the directories out and `scan` uses them up, so
 * the two can be in different boots: then the entries come from the disk.
 *   usage: dirtest DIR make|scan COUNT */
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#define MOST 3000
static int N;
static const char *root;
static int failed;
#define check(c) do { if (c) printf("dirtest: ok   %s\n", #c); else { printf("dirtest: FAIL %s:%d %s (errno %d)\n", __FILE__, __LINE__, #c, errno); failed = 1; } } while (0)
static char *at(const char *fmt, ...) __attribute__((format(printf, 1, 2)));
static char *at(const char *fmt, ...) {
    static char paths[4][1024];
    static int next;
    char *p = paths[next++ % 4];
    int n = sprintf(p, "%s/", root);
    __builtin_va_list a;
    __builtin_va_start(a, fmt);
    vsnprintf(p + n, 1024 - n, fmt, a);
    __builtin_va_end(a);
    return p;
}
/* KIND-I, then filler to a length that differs from one to the next, so a batch holds no set number of entries. */
static char *name(const char *kind, int i) {
    static char names[4][256];
    static int next;
    char *s = names[next++ % 4];
    int n = sprintf(s, "%s-%d-", kind, i), to = n + (i * 37) % 180;
    while (n < to) s[n++] = 'a' + n % 26;
    s[n] = 0;
    return s;
}
/* Which file a name is, if it is of this kind. */
static int index_of(const char *entry, const char *kind) {
    size_t k = strlen(kind);
    return strncmp(entry, kind, k) || entry[k] != '-' ? -1 : atoi(entry + k + 1);
}
static void touch(const char *path) {
    int fd = open(path, O_CREAT | O_WRONLY, 0644);
    if (fd < 0 || close(fd)) { printf("dirtest: FAIL create %s (errno %d)\n", path, errno); exit(1); }
}
static void fill(const char *dir, const char *kind) {
    for (int i = 0; i < N; i++) touch(at("%s/%s", dir, name(kind, i)));
}
static int named(const struct dirent *e) { return strcmp(e->d_name, ".") && strcmp(e->d_name, ".."); }
static int all_once(const int *seen) {
    for (int i = 0; i < N; i++) if (seen[i] != 1) { printf("dirtest: index %d seen %d times\n", i, seen[i]); return 0; }
    return 1;
}
static int count(const char *dir) {
    DIR *d = opendir(at("%s", dir));
    int n = 0;
    struct dirent *e;
    if (!d) return -1;
    while ((e = readdir(d))) n += named(e);
    closedir(d);
    return n;
}

/* As rm does: each entry goes as it is read. */
static void unlink_each(void) {
    static int seen[MOST];
    DIR *d = opendir(at("unlink-each"));
    struct dirent *e;
    check(d != 0);
    while ((e = readdir(d))) {
        if (!named(e)) continue;
        int i = index_of(e->d_name, "f");
        if (i >= 0 && i < N) seen[i]++;
        if (unlink(at("unlink-each/%s", e->d_name))) { printf("dirtest: unlink %s errno %d\n", e->d_name, errno); failed = 1; }
    }
    closedir(d);
    check(all_once(seen));
    check(count("unlink-each") == 0);
    check(rmdir(at("unlink-each")) == 0);
}
/* Entries not yet returned go too. The others must each still come once. */
static void unlink_ahead(void) {
    static int seen[MOST], gone[MOST];
    DIR *d = opendir(at("unlink-ahead"));
    struct dirent *e;
    int next = N - 1;
    check(d != 0);
    while ((e = readdir(d))) {
        int i = index_of(e->d_name, "keep");
        if (i >= 0 && i < N) seen[i]++;
        i = index_of(e->d_name, "gone");
        if (i >= 0 && i < N) gone[i]++;
        if (next >= 0 && unlink(at("unlink-ahead/%s", name("gone", next--)))) failed = 1;
    }
    closedir(d);
    check(all_once(seen));
    int twice = 0;
    for (int i = 0; i < N; i++) twice += gone[i] > 1;
    check(twice == 0);
    check(next < 0 && count("unlink-ahead") == N);
}
/* What Cargo does beside files it leaves alone: a rename of each temporary as it comes, and files made meanwhile. */
static void rename_each(void) {
    static int keep[MOST], before[MOST], after[MOST];
    DIR *d = opendir(at("rename-each"));
    struct dirent *e;
    int made = 0;
    check(d != 0);
    while ((e = readdir(d))) {
        int i = index_of(e->d_name, "keep");
        if (i >= 0 && i < N) keep[i]++;
        if ((i = index_of(e->d_name, "done")) >= 0 && i < N) after[i]++;
        if ((i = index_of(e->d_name, "tmp")) >= 0 && i < N) {
            before[i]++;
            if (rename(at("rename-each/%s", e->d_name), at("rename-each/%s", name("done", i)))) failed = 1;
        }
        if (made < N) touch(at("rename-each/%s", name("new", made++)));
    }
    closedir(d);
    check(all_once(keep));
    check(all_once(before));
    int twice = 0;
    for (int i = 0; i < N; i++) twice += after[i] > 1;
    check(twice == 0);
    check(count("rename-each") == 3 * N);
}
/* A position can be gone back to, and a rewind sees what is there now. */
static void positions(void) {
    DIR *d = opendir(at("positions"));
    struct dirent *e;
    long mark = -1;
    char expected[256] = "";
    int n = 0;
    check(d != 0);
    while ((e = readdir(d))) {
        if (!named(e)) continue;
        if (++n == N / 2) {
            mark = telldir(d);
            e = readdir(d);
            strcpy(expected, e->d_name);
            n++;
        }
    }
    seekdir(d, mark);
    e = readdir(d);
    check(e && !strcmp(e->d_name, expected));
    touch(at("positions/%s", name("late", 1)));
    rewinddir(d);
    int late = 0;
    n = 0;
    while ((e = readdir(d))) {
        n += named(e);
        late += index_of(e->d_name, "late") == 1;
    }
    closedir(d);
    check(n == N + 1 && late == 1);
}
/* A build's target directory. */
static void make_target(const char *t) {
    mkdir(at("%s", t), 0755);
    const char *dirs[] = { "x86_64-unknown-none", "x86_64-unknown-none/release", "x86_64-unknown-none/release/deps", "x86_64-unknown-none/release/build",
                           "x86_64-unknown-none/release/build/foo-0123456789abcdef", "x86_64-unknown-none/release/build/foo-0123456789abcdef/out",
                           "debug", "debug/incremental", "debug/incremental/pmderive-055pz2ykmig7q", "debug/incremental/pmderive-055pz2ykmig7q/s-hnwztluait-1749isb-ev5czfh7u83f294u19anrdzhm" };
    for (size_t i = 0; i < sizeof dirs / sizeof *dirs; i++) mkdir(at("%s/%s", t, dirs[i]), 0755);
    for (int i = 0; i < N; i++) {
        static const char *const kinds[] = { "rlib", "rmeta", "d", "o" };
        touch(at("%s/x86_64-unknown-none/release/deps/lib%s_%d-%016x.%s", t, i % 3 ? "core" : "compiler_builtins", i / 4, i * 2654435761u, kinds[i % 4]));
        touch(at("%s/debug/incremental/pmderive-055pz2ykmig7q/s-hnwztluait-1749isb-ev5czfh7u83f294u19anrdzhm/%08x-cgu.%d.rcgu.o", t, i * 2654435761u, i));
    }
    if (symlink("libcore_0-00000000.rlib", at("%s/x86_64-unknown-none/release/deps/link", t))) failed = 1;
    int fd = open(at("%s/x86_64-unknown-none/release/build/foo-0123456789abcdef/out/mapped", t), O_CREAT | O_RDWR, 0644);
    if (fd < 0 || ftruncate(fd, 1 << 20) || close(fd)) failed = 1;
}
static void busybox_rm(const char *t) {
    /* Still mapped and open while it is removed. */
    int fd = open(at("%s/x86_64-unknown-none/release/build/foo-0123456789abcdef/out/mapped", t), O_RDWR);
    char *m = fd < 0 ? MAP_FAILED : mmap(0, 1 << 20, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    check(m != MAP_FAILED);
    pid_t c = fork();
    if (c == 0) { execl("/bin/busybox", "rm", "-rf", at("%s", t), (char *)0); _exit(127); }
    int status = 1;
    waitpid(c, &status, 0);
    check(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    struct stat s;
    check(lstat(at("%s", t), &s) < 0 && errno == ENOENT);
    m[5] = 1;
    munmap(m, 1 << 20);
    close(fd);
}
/* As Rust's remove_dir_all does: everything relative to an open directory. */
static int remove_at(int parent, const char *dir) {
    int fd = openat(parent, dir, O_RDONLY | O_DIRECTORY | O_NOFOLLOW);
    DIR *d = fd < 0 ? 0 : fdopendir(fd);
    struct dirent *e;
    int bad = !d;
    while (d && (e = readdir(d))) {
        if (!named(e)) continue;
        if (e->d_type == DT_DIR) bad |= remove_at(fd, e->d_name);
        else bad |= unlinkat(fd, e->d_name, 0) != 0;
    }
    if (d) closedir(d);
    return bad || unlinkat(parent, dir, AT_REMOVEDIR);
}
int main(int argc, char **argv) {
    setvbuf(stdout, 0, _IOLBF, 0);
    if (argc != 4 || (N = atoi(argv[3])) < 1 || N > MOST) return 2;
    root = argv[1];
    if (mkdir(root, 0755) && errno != EEXIST) { printf("dirtest: FAIL mkdir %s (errno %d)\n", root, errno); return 1; }
    const char *dirs[] = { "unlink-each", "unlink-ahead", "rename-each", "positions" };
    if (!strcmp(argv[2], "make")) {
        for (int i = 0; i < 4; i++) mkdir(at("%s", dirs[i]), 0755);
        fill("unlink-each", "f");
        fill("unlink-ahead", "keep");
        fill("unlink-ahead", "gone");
        fill("rename-each", "keep");
        fill("rename-each", "tmp");
        fill("positions", "f");
        make_target("target");
        make_target("target-at");
        sync();
        printf("dirtest: made\n");
        return 0;
    }
    unlink_each();
    unlink_ahead();
    rename_each();
    positions();
    busybox_rm("target");
    int parent = open(root, O_RDONLY | O_DIRECTORY);
    errno = 0;
    check(remove_at(parent, "target-at") == 0);
    close(parent);
    /* What the scans left goes the same way. */
    errno = 0;
    check(remove_at(AT_FDCWD, root) == 0);
    if (failed) return 1;
    printf("dirtest: passed\n");
    return 0;
}
