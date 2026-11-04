/* Filesystem throughput from a program's view: small files, one large file, fsync. usage: fsbench DIR [FILES] [MIB] [FSYNCS] [CHUNK]; 0 skips a part */
#define _GNU_SOURCE
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }
static void die(const char *what) { perror(what); exit(1); }
static char block[1 << 20];
static void small(const char *dir, int files) {
    char path[256];
    snprintf(path, sizeof path, "%s/small", dir);
    if (mkdir(path, 0755)) die("mkdir small");
    double t0 = now();
    for (int i = 0; i < files; i++) {
        if (i % 100 == 0) { snprintf(path, sizeof path, "%s/small/d%d", dir, i / 100); if (mkdir(path, 0755)) die("mkdir d"); }
        snprintf(path, sizeof path, "%s/small/d%d/f%d", dir, i / 100, i);
        int fd = open(path, O_CREAT | O_EXCL | O_WRONLY, 0644);
        if (fd < 0) die("create");
        if (write(fd, block, 4096) != 4096) die("write");
        close(fd);
    }
    double t1 = now();
    sync();
    double t2 = now();
    printf("fsbench: small create %d files %.2f s, sync %.2f s, %.0f files/s\n", files, t1 - t0, t2 - t1, files / (t2 - t0));
    struct stat st;
    for (int i = 0; i < files; i++) {
        snprintf(path, sizeof path, "%s/small/d%d/f%d", dir, i / 100, i);
        if (stat(path, &st) || st.st_size != 4096) die("stat");
    }
    double t3 = now();
    printf("fsbench: small stat %.0f files/s\n", files / (t3 - t2));
    for (int i = 0; i < files; i++) {
        snprintf(path, sizeof path, "%s/small/d%d/f%d", dir, i / 100, i);
        int fd = open(path, O_RDONLY);
        if (fd < 0 || read(fd, block, 4096) != 4096) die("read");
        close(fd);
    }
    double t4 = now();
    printf("fsbench: small read %.0f files/s\n", files / (t4 - t3));
    for (int i = 0; i < files; i++) {
        snprintf(path, sizeof path, "%s/small/d%d/f%d", dir, i / 100, i);
        if (unlink(path)) die("unlink");
        if (i % 100 == 99 || i == files - 1) { snprintf(path, sizeof path, "%s/small/d%d", dir, i / 100); if (rmdir(path)) die("rmdir"); }
    }
    sync();
    double t5 = now();
    printf("fsbench: small unlink+sync %.0f files/s\n", files / (t5 - t4));
    snprintf(path, sizeof path, "%s/small", dir);
    if (rmdir(path)) die("rmdir small");
}
static size_t chunk = sizeof block;
static void large(const char *dir, int mib) {
    char path[256];
    snprintf(path, sizeof path, "%s/large", dir);
    int fd = open(path, O_CREAT | O_TRUNC | O_RDWR, 0644);
    if (fd < 0) die("large");
    double t0 = now();
    for (int i = 0; i < mib; i++) {
        memset(block, i, sizeof block);
        for (size_t at = 0; at < sizeof block; at += chunk) { if (write(fd, block + at, chunk) != (ssize_t)chunk) die("large write"); }
    }
    double t1 = now();
    if (fsync(fd)) die("fsync");
    double t2 = now();
    printf("fsbench: large write %d MiB %.2f s, fsync %.2f s, %.1f MiB/s\n", mib, t1 - t0, t2 - t1, mib / (t2 - t0));
    if (lseek(fd, 0, SEEK_SET)) die("lseek");
    for (int i = 0; i < mib; i++) { if (read(fd, block, sizeof block) != sizeof block || block[4096] != (char)i) die("large read"); }
    double t3 = now();
    printf("fsbench: large read %.1f MiB/s\n", mib / (t3 - t2));
    close(fd);
    if (unlink(path)) die("unlink large");
    sync();
    printf("fsbench: large unlink+sync %.2f s\n", now() - t3);
}
static void fsyncs(const char *dir, int count) {
    char path[256];
    snprintf(path, sizeof path, "%s/log", dir);
    int fd = open(path, O_CREAT | O_TRUNC | O_WRONLY | O_APPEND, 0644);
    if (fd < 0) die("log");
    double t0 = now();
    for (int i = 0; i < count; i++) { if (write(fd, block, 4096) != 4096 || fsync(fd)) die("log append"); }
    printf("fsbench: append+fsync %.1f per s\n", count / (now() - t0));
    close(fd);
    if (unlink(path)) die("unlink log");
}
int main(int argc, char **argv) {
    if (argc < 2) return 2;
    setvbuf(stdout, 0, _IOLBF, 0);
    int files = argc > 2 ? atoi(argv[2]) : 2000, mib = argc > 3 ? atoi(argv[3]) : 256;
    if (argc > 5) chunk = atol(argv[5]);
    if (files) small(argv[1], files);
    if (mib) large(argv[1], mib);
    int count = argc > 4 ? atoi(argv[4]) : 200;
    if (count) fsyncs(argv[1], count);
    printf("fsbench: done\n");
    return 0;
}
