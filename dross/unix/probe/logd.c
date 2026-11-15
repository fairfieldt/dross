/* logd DIRECTORY: keeps the kernel log on a disk, so it survives a reset.
 *
 * DIRECTORY/kernel.log is this boot's log as /dev/kmsg records ("6,SEQ,USEC,-;MESSAGE"), and kernel.1.log to
 * kernel.3.log the three boots before it, newest first. At a new boot logd moves each one up and starts kernel.log
 * afresh. It runs as an init `service` (DRIVER-RESTART.md §1): restarted within a boot, it carries on after the last
 * record kernel.log holds, so no record is written twice. It writes what it reads as soon as the log is drained and
 * syncs the file at most once a second; a reset loses at most the last second. When the kernel's ring has dropped
 * records logd had not yet read, it writes one line saying how many.
 *
 * A new boot is one without /run/logd.boot: /run is in memory, so the file goes with every reset. The boot epoch is
 * no use here: on a machine without a loader or battery clock it is the same at every boot.
 */
#include <errno.h>
#include <fcntl.h>
#include <sys/statvfs.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#define BOOTS 4                         /* kernel.log and kernel.1.log to kernel.(BOOTS-1).log */
#define LIMIT (256ull << 20)            /* past this, a boot's log stops: a runaway log must not fill the disk */
#define MARKER "/run/logd.boot"
#define POLL_NS 200000000L

static char path[4096];
static char other[4096];
static char tail[65536];
static char record[65536];
static char pending[65536];
static size_t used;

static const char *in(const char *dir, const char *name) {
    snprintf(path, sizeof path, "%s/%s", dir, name);
    return path;
}

static int mkdirs(const char *dir) {
    char at[4096];
    if (snprintf(at, sizeof at, "%s", dir) >= (int)sizeof at) return -1;
    for (char *slash = at + 1; ; slash++) {
        if (*slash != '/' && *slash != 0) continue;
        char end = *slash;
        *slash = 0;
        struct stat st;
        if (mkdir(at, 0755) < 0 && (stat(at, &st) < 0 || !S_ISDIR(st.st_mode))) return -1;
        if (!end) return 0;
        *slash = end;
    }
}

/* Moves each boot's log up one; kernel.1.log is then always the previous boot (absent if it kept none). */
static int rotate(const char *dir) {
    for (int n = BOOTS - 1; n >= 1; n--) {
        char from[64], to[64];
        if (n == 1) snprintf(from, sizeof from, "kernel.log");
        else snprintf(from, sizeof from, "kernel.%d.log", n - 1);
        snprintf(to, sizeof to, "kernel.%d.log", n);
        snprintf(other, sizeof other, "%s/%s", dir, to);
        if (rename(in(dir, from), other) == 0) continue;
        if (errno != ENOENT) { perror("logd: rename"); return -1; }
        if (unlink(other) < 0 && errno != ENOENT) { perror("logd: unlink"); return -1; }
    }
    return 0;
}

/* SEQ of a record line, or -1 if the line is not one. */
static long long sequence(const char *line, size_t length) {
    size_t at = 0;
    while (at < length && line[at] >= '0' && line[at] <= '9') at++;
    if (at == 0 || at >= length || line[at] != ',') return -1;
    long long seq = 0;
    size_t digits = 0;
    for (at++; at < length && line[at] >= '0' && line[at] <= '9'; at++, digits++) seq = seq * 10 + (line[at] - '0');
    return digits && at < length && line[at] == ',' ? seq : -1;
}

/* The last record's SEQ in the file (-1: none). A line cut short by a reset is removed first. */
static long long last_sequence(int fd, off_t *size) {
    *size = lseek(fd, 0, SEEK_END);
    if (*size <= 0) return -1;
    off_t from = *size > (off_t)sizeof tail ? *size - (off_t)sizeof tail : 0;
    ssize_t n = pread(fd, tail, (size_t)(*size - from), from);
    if (n <= 0) return -1;
    if (tail[n - 1] != '\n') {
        ssize_t end = n;
        while (end > 0 && tail[end - 1] != '\n') end--;
        if (ftruncate(fd, from + end) == 0) {
            *size = from + end;
            n = end;
        } else if (write(fd, "\n", 1) == 1) {
            *size += 1;
        }
    }
    for (ssize_t end = n; end > 0;) {
        ssize_t start = end - 1;
        while (start > 0 && tail[start - 1] != '\n') start--;
        long long seq = sequence(tail + start, (size_t)(end - start));
        if (seq >= 0) return seq;
        end = start;
    }
    return -1;
}

static int flush(int fd) {
    for (size_t at = 0; at < used;) {
        ssize_t n = write(fd, pending + at, used - at);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) { perror("logd: write"); return -1; }
        at += (size_t)n;
    }
    used = 0;
    return 0;
}

static int add(int fd, const char *bytes, size_t length) {
    if (used + length > sizeof pending && flush(fd) < 0) return -1;
    if (length > sizeof pending) {
        memcpy(pending, bytes, sizeof pending);
        used = sizeof pending;
        return flush(fd);
    }
    memcpy(pending + used, bytes, length);
    used += length;
    return 0;
}

static uint64_t now_ns(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * 1000000000u + (uint64_t)t.tv_nsec;
}

/* The disk can't be written (read-only, or not there): say so once and stay, rather than exit and be started again
 * every few seconds. The kernel log is then not kept on the disk this boot. */
static void idle(const char *dir, const char *what) {
    /* The disk's server (fsd) started again without handing this file on: init starts logd again, which opens the
       file afresh and carries on after the last record it holds. */
    if (errno == ESTALE) {
        fprintf(stderr, "logd: %s: %s; starting again\n", what, strerror(errno));
        exit(1);
    }
    fprintf(stderr, "logd: %s: %s; the kernel log is not kept on the disk this boot\n", what, strerror(errno));
    fprintf(stderr, "logd: %s stays as it was\n", dir);
    fflush(stderr);
    for (;;) pause();
}

/* True if DIR, or the nearest part of its path that exists, is on a read-only filesystem: logd then writes
   nothing there, not even a directory (a disk under investigation is mounted read-only on purpose). */
static int read_only(const char *dir) {
    char path[4096];
    snprintf(path, sizeof path, "%s", dir);
    for (;;) {
        struct statvfs v;
        if (statvfs(path, &v) == 0) return (v.f_flag & ST_RDONLY) != 0;
        char *slash = strrchr(path, '/');
        if (!slash || slash == path) return 0;
        *slash = 0;
    }
}

int main(int argc, char **argv) {
    if (argc != 2 || argv[1][0] != '/') {
        fprintf(stderr, "usage: logd DIRECTORY\n");
        return 2;
    }
    const char *dir = argv[1];
    if (read_only(dir)) {
        /* Exiting would only make init start it again: stay, idle, until init stops it. */
        fprintf(stderr, "logd: %s is on a read-only filesystem; the kernel log is not kept this boot\n", dir);
        for (;;) pause();
    }
    if (mkdirs(dir) < 0) idle(dir, "directory");
    int fresh = access(MARKER, F_OK) < 0;
    if (fresh) {
        if (rotate(dir) < 0) idle(dir, "rotating the boots' logs");
        (void)mkdir("/run", 0755);
        int marker = open(MARKER, O_WRONLY | O_CREAT, 0644);
        if (marker < 0) { perror("logd: " MARKER); return 1; }
        close(marker);
    }
    int fd = open(in(dir, "kernel.log"), O_RDWR | O_CREAT | O_APPEND, 0644);
    if (fd < 0) idle(dir, "kernel.log");
    off_t size;
    long long last = last_sequence(fd, &size);
    int input = open("/dev/kmsg", O_RDONLY | O_NONBLOCK);
    if (input < 0) { perror("logd: /dev/kmsg"); return 1; }
    printf("%s, %s after record %lld\n", in(dir, "kernel.log"), fresh ? "a new boot" : "continuing", last);
    fflush(stdout);
    uint64_t synced = now_ns();
    int unsynced = 0, full = 0;
    for (;;) {
        ssize_t n = read(input, record, sizeof record);
        if (n < 0 && errno == EINTR) continue;
        if (n > 0) {
            long long seq = sequence(record, (size_t)n);
            if (seq >= 0 && seq <= last) continue;
            if (full) { last = seq; continue; }
            if (seq > last + 1) {
                char line[128];
                int k = snprintf(line, sizeof line, "logd: %lld kernel log records were lost before logd read them\n",
                                 seq - last - 1);
                if (add(fd, line, (size_t)k) < 0) idle(dir, "writing kernel.log");
                size += k;
            }
            if (size + n > (off_t)LIMIT) {
                static const char stop[] = "logd: this boot's log reached its size limit; no more records are kept\n";
                if (add(fd, stop, sizeof stop - 1) < 0) idle(dir, "writing kernel.log");
                full = 1;
            } else {
                if (record[n - 1] != '\n' && n < (ssize_t)sizeof record) record[n++] = '\n';
                if (add(fd, record, (size_t)n) < 0) idle(dir, "writing kernel.log");
                size += n;
            }
            if (seq >= 0) last = seq;
            unsynced = 1;
        } else if (n < 0 && errno == EINVAL) {
            static const char skipped[] = "logd: a kernel log record longer than 64 KiB was skipped\n";
            if (add(fd, skipped, sizeof skipped - 1) < 0) idle(dir, "writing kernel.log");
            size += sizeof skipped - 1;
            unsynced = 1;
            continue;
        } else if (n < 0 && errno != EAGAIN) {
            perror("logd: read /dev/kmsg");
            return 1;
        }
        /* Sync at most once a second while records come in; when the ring is drained, write what was read. */
        uint64_t now = now_ns();
        if (unsynced && now - synced >= 1000000000u) {
            if (flush(fd) < 0) return 1;
            if (fsync(fd) < 0) { perror("logd: fsync"); return 1; }
            synced = now;
            unsynced = 0;
        }
        if (n > 0) continue;
        if (used && flush(fd) < 0) return 1;
        struct timespec pause = {0, POLL_NS};
        nanosleep(&pause, NULL);
    }
}
