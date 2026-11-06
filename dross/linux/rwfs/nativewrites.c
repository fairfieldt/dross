/* What a Linux program sees of a native program's writes to a file on the same mount: at once, like any other program's.
 *   usage: nativewrites DIR          with user/filetest %phase=writer on the same directory; see native-writes-test.py */
#define _GNU_SOURCE
#include <dirent.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
static int failures;
#define CHECK(c) do { if (c) printf("nativewrites: ok   %s\n", #c); else { printf("nativewrites: FAIL %s (line %d)\n", #c, __LINE__); failures++; } } while (0)
static char dir[256];
static const char *at(const char *name) { static char b[4][300]; static int i; i = (i + 1) % 4; snprintf(b[i], 300, "%s/%s", dir, name); return b[i]; }
static void touch(const char *name) { int fd = open(at(name), O_CREAT | O_WRONLY, 0644); if (fd >= 0) close(fd); }
/* Written by the other program last: the only way to know it is done that doesn't go through what is being checked. */
static int wait_for(const char *name) {
    for (int i = 0; i < 6000; i++) {
        int fd = open(at(name), O_RDONLY);
        if (fd >= 0) { close(fd); return 1; }
        usleep(5000);
    }
    return 0;
}
static int byte_at(int fd, off_t off) { char c = 0; return pread(fd, &c, 1, off) == 1 ? c : -1; }
/* Small reads all over a file, as a linker's: past a few, unixd reads it through the file's memory. */
static void read_about(int fd, int size) {
    char b[1024];
    for (int i = 0; i < 40; i++) { off_t off = (i * 37) % (size / 1024) * 1024; if (pread(fd, b, sizeof b, off) != sizeof b) { printf("short read\n"); failures++; } }
}
int main(int argc, char **argv) {
    if (argc < 2) return 2;
    setvbuf(stdout, 0, _IOLBF, 0);
    snprintf(dir, sizeof dir, "%s", argv[1]);
    static char block[4096];
    memset(block, 'a', sizeof block);
    int w = open(at("along"), O_CREAT | O_WRONLY | O_TRUNC, 0644), w2 = open(at("about"), O_CREAT | O_WRONLY | O_TRUNC, 0644);
    for (int i = 0; i < 64; i++) { if (write(w, block, sizeof block) != sizeof block || write(w2, block, sizeof block) != sizeof block) return 3; }
    close(w); close(w2);
    int along = open(at("along"), O_RDONLY), about = open(at("about"), O_RDONLY);
    char b[1024];
    CHECK(read(along, b, sizeof b) == sizeof b && b[0] == 'a');
    read_about(about, 64 * 4096);
    struct stat before;
    CHECK(stat(at("along"), &before) == 0 && before.st_size == 64 * 4096);
    /* Looked up before the writer makes it, so that a cache of having looked is what is checked. */
    struct stat st;
    CHECK(stat(at("new"), &st) != 0);
    touch("old-name");
    touch("to-move");
    int moving = open(at("to-move"), O_RDONLY);
    CHECK(stat(at("old-name"), &st) == 0 && moving >= 0);
    touch("go");
    CHECK(wait_for("done"));
    /* An existing descriptor, in what its last read brought. */
    CHECK(byte_at(along, 100) == 'b');
    /* An existing descriptor, through the file's memory. */
    CHECK(byte_at(about, 100) == 'b');
    /* Past where the file ended, as tail -f reads. */
    CHECK(lseek(along, 0, SEEK_END) == 64 * 4096 + 5);
    CHECK(lseek(along, 64 * 4096, SEEK_SET) == 64 * 4096 && read(along, b, sizeof b) == 5 && !memcmp(b, "bbbbb", 5));
    CHECK(byte_at(about, 64 * 4096) == 'b');
    CHECK(fstat(along, &st) == 0 && st.st_size == 64 * 4096 + 5);
    /* By path, without opening. */
    CHECK(stat(at("along"), &st) == 0 && st.st_size == 64 * 4096 + 5);
    /* A new descriptor, and another process's. */
    int fresh = open(at("along"), O_RDONLY);
    CHECK(fresh >= 0 && byte_at(fresh, 100) == 'b' && byte_at(fresh, 64 * 4096) == 'b');
    close(fresh);
    pid_t child = fork();
    if (child == 0) {
        int fd = open(at("along"), O_RDONLY);
        _exit(fd >= 0 && byte_at(fd, 100) == 'b' && byte_at(along, 101) == 'b' ? 0 : 1);
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && status == 0);
    /* What it removed and moved, which were here before. */
    CHECK(stat(at("old-name"), &st) != 0 && open(at("old-name"), O_RDONLY) < 0);
    CHECK(stat(at("to-move"), &st) != 0 && stat(at("moved"), &st) == 0);
    CHECK(fstat(moving, &st) == 0);
    /* What the writer made and removed. */
    CHECK(stat(at("new"), &st) == 0 && st.st_size == 3);
    CHECK(stat(at("removed-by-writer"), &st) != 0);
    int found = 0, gone = 0, old = 0;
    DIR *d = opendir(dir);
    for (struct dirent *e; d && (e = readdir(d));) { found += !strcmp(e->d_name, "new"); gone += !strcmp(e->d_name, "removed-by-writer"); old += !strcmp(e->d_name, "old-name") + !strcmp(e->d_name, "to-move"); }
    if (d) closedir(d);
    CHECK(found == 1 && gone == 0 && old == 0);
    /* Shrunk. */
    touch("go2");
    CHECK(wait_for("done2"));
    CHECK(byte_at(along, 8192) == -1 || byte_at(along, 8192) == 0);
    CHECK(pread(along, b, 1, 4096) == 0);
    CHECK(lseek(along, 0, SEEK_END) == 4096);
    printf("nativewrites: %s\n", failures ? "FAILED" : "ok");
    return failures ? 1 : 0;
}
