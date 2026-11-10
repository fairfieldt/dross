/* How long unrelated small requests wait while the disk flushes. usage: stall DIR [SECONDS]
 * Phases, each between "ST begin NAME" and "ST end NAME" lines:
 *   fsync:   one program appends 4 KiB and fsyncs, 8 times, alone;
 *   idle:    stat and open+read+close of files read before, every 20 ms, alone;
 *   fsyncs:  the same reads while another program appends and fsyncs without a pause;
 *   dirsyncs: the same, with the directory fsynced after each file, as a program replacing files atomically does;
 *   commits: the same reads while another program writes 4 KiB every 100 ms and never syncs;
 *   cold:    64 KiB reads along a file no one has read since it was written, which have to ask the disk, while
 *            another program appends and fsyncs without a pause.
 * Each phase prints its latencies, in ms, and their percentiles. */
#define _GNU_SOURCE
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#define FILES 100
#define MOST 4096
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }
static void die(const char *what) { perror(what); exit(1); }
static const char *dir;
static char block[4096];
static int compare(const void *a, const void *b) { double x = *(const double *)a, y = *(const double *)b; return x < y ? -1 : x > y; }
static void report(const char *phase, const char *what, double *ms, int n) {
    for (int i = 0; i < n; i += 25) {
        printf("ST raw %s %s", phase, what);
        for (int j = i; j < n && j < i + 25; j++) printf(" %.1f", ms[j]);
        printf("\n");
    }
    if (!n) { printf("ST %s %s none\n", phase, what); return; }
    qsort(ms, n, sizeof *ms, compare);
    int over = 0;
    for (int i = 0; i < n; i++) over += ms[i] >= 100;
    printf("ST %s %s n %d p50 %.1f p90 %.1f p99 %.1f max %.1f over100ms %d\n", phase, what, n, ms[n / 2], ms[n * 9 / 10],
           ms[n * 99 / 100], ms[n - 1], over);
}
static void read_one(int i, double *stat_ms, double *read_ms) {
    char path[256];
    snprintf(path, sizeof path, "%s/ro/f%d", dir, i % FILES);
    struct stat st;
    double t0 = now();
    if (stat(path, &st)) die("stat");
    double t1 = now();
    int fd = open(path, O_RDONLY);
    if (fd < 0) die("open");
    if (read(fd, block, sizeof block) != (ssize_t)sizeof block) die("read");
    close(fd);
    *stat_ms = (t1 - t0) * 1e3;
    *read_ms = (now() - t1) * 1e3;
}
#define COLD_MIB 32
/* 64 KiB reads along `cold`, for `seconds`, while `other` runs. */
static void cold_reads(double seconds, pid_t other) {
    static double ms[MOST];
    static char chunk[64 << 10];
    char path[256];
    snprintf(path, sizeof path, "%s/cold", dir);
    int fd = open(path, O_RDONLY);
    if (fd < 0) die("open cold");
    int n = 0;
    double start = now(), end = start + seconds;
    while (now() < end && n < MOST && n < COLD_MIB * 16) {
        double t0 = now();
        if (pread(fd, chunk, sizeof chunk, (off_t)n * sizeof chunk) != (ssize_t)sizeof chunk) die("read cold");
        ms[n++] = (now() - t0) * 1e3;
    }
    double took = now() - start;
    close(fd);
    kill(other, SIGTERM);
    int status;
    waitpid(other, &status, 0);
    printf("ST cold read %d KiB in %.1f s\n", n * 64, took);
    report("cold", "read64k", ms, n);
}
/* Small reads of files read before, every 20 ms for `seconds`, while `other` (if not 0) runs. */
static void reads(const char *phase, double seconds, pid_t other) {
    static double stat_ms[MOST], read_ms[MOST];
    int n = 0;
    double end = now() + seconds;
    while (now() < end && n < MOST) {
        read_one(n, &stat_ms[n], &read_ms[n]);
        n++;
        usleep(20000);
    }
    if (other) {
        kill(other, SIGTERM);
        int status;
        waitpid(other, &status, 0);
    }
    report(phase, "stat", stat_ms, n);
    report(phase, "open-read", read_ms, n);
}
static volatile sig_atomic_t stop;
static void on_term(int s) { (void)s; stop = 1; }
/* Appends 4 KiB to `name`, then fsyncs it if `sync`, and its directory too if `sync` is 2, else sleeps 100 ms, until told
 * to stop. */
static pid_t writer(const char *phase, const char *name, int sync) {
    fflush(stdout);
    pid_t pid = fork();
    if (pid < 0) die("fork");
    if (pid) return pid;
    signal(SIGTERM, on_term);
    char path[256];
    snprintf(path, sizeof path, "%s/%s", dir, name);
    int fd = open(path, O_CREAT | O_WRONLY | O_TRUNC, 0644);
    if (fd < 0) die("open writer");
    int directory = open(dir, O_RDONLY | O_DIRECTORY);
    if (directory < 0) die("open directory");
    static double ms[MOST];
    int n = 0;
    while (!stop && n < MOST) {
        if (write(fd, block, sizeof block) != (ssize_t)sizeof block) die("write");
        if (sync) {
            double t0 = now();
            if (fsync(fd)) die("fsync");
            if (sync == 2 && fsync(directory)) die("fsync directory");
            ms[n++] = (now() - t0) * 1e3;
        } else {
            usleep(100000);
        }
    }
    if (sync) report(phase, "fsync", ms, n);
    fflush(stdout);
    _exit(0);
}
int main(int argc, char **argv) {
    setvbuf(stdout, 0, _IOLBF, 0);
    if (argc < 2) { fprintf(stderr, "usage: stall DIR [SECONDS]\n"); return 2; }
    dir = argv[1];
    double seconds = argc > 2 ? atof(argv[2]) : 20;
    memset(block, 'x', sizeof block);
    char path[256];
    snprintf(path, sizeof path, "%s/ro", dir);
    if (mkdir(path, 0755)) die("mkdir");
    for (int i = 0; i < FILES; i++) {
        snprintf(path, sizeof path, "%s/ro/f%d", dir, i);
        int fd = open(path, O_CREAT | O_WRONLY, 0644);
        if (fd < 0 || write(fd, block, sizeof block) != (ssize_t)sizeof block) die("create");
        close(fd);
    }
    /* Written, synced and never read: its reads go to the disk. */
    snprintf(path, sizeof path, "%s/cold", dir);
    int cold = open(path, O_CREAT | O_WRONLY | O_TRUNC, 0644);
    if (cold < 0) die("create cold");
    for (int i = 0; i < COLD_MIB * 256; i++)
        if (write(cold, block, sizeof block) != (ssize_t)sizeof block) die("write cold");
    close(cold);
    sync();
    double ignore[2];
    for (int i = 0; i < FILES; i++) read_one(i, &ignore[0], &ignore[1]);
    /* Nothing left to commit or checkpoint: the timers start from an idle disk. */
    sleep(7);
    printf("ST begin fsync\n");
    {
        snprintf(path, sizeof path, "%s/alone", dir);
        int fd = open(path, O_CREAT | O_WRONLY | O_TRUNC, 0644);
        if (fd < 0) die("open alone");
        double ms[8];
        for (int i = 0; i < 8; i++) {
            if (write(fd, block, sizeof block) != (ssize_t)sizeof block) die("write");
            double t0 = now();
            if (fsync(fd)) die("fsync");
            ms[i] = (now() - t0) * 1e3;
        }
        close(fd);
        report("fsync", "fsync", ms, 8);
    }
    printf("ST end fsync\n");
    sleep(7);
    printf("ST begin idle\n");
    reads("idle", 3, 0);
    printf("ST end idle\n");
    sleep(2);
    printf("ST begin fsyncs\n");
    reads("fsyncs", seconds, writer("fsyncs", "synced", 1));
    printf("ST end fsyncs\n");
    sleep(7);
    printf("ST begin dirsyncs\n");
    reads("dirsyncs", seconds, writer("dirsyncs", "dirsynced", 2));
    printf("ST end dirsyncs\n");
    sleep(7);
    printf("ST begin commits\n");
    reads("commits", seconds + 15, writer("commits", "unsynced", 0));
    printf("ST end commits\n");
    sleep(7);
    printf("ST begin cold\n");
    cold_reads(seconds, writer("cold", "coldsynced", 1));
    printf("ST end cold\n");
    printf("ST done\n");
    return 0;
}
