/* fcntl locks between processes: what SQLite and others rely on. usage: locktest DIR */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#ifndef F_OFD_GETLK
#define F_OFD_GETLK 36
#define F_OFD_SETLK 37
#define F_OFD_SETLKW 38
#endif
static int failures;
#define CHECK(c) do { if (c) printf("locktest: ok   %s\n", #c); else { printf("locktest: FAIL %s (line %d, errno %d)\n", #c, __LINE__, errno); failures++; } fflush(stdout); } while (0)
static int lock_at(int fd, int cmd, short type, off_t start, off_t len, short whence) {
    struct flock l = { .l_type = type, .l_whence = whence, .l_start = start, .l_len = len };
    return fcntl(fd, cmd, &l);
}
static int set(int fd, short type, off_t start, off_t len) { return lock_at(fd, F_SETLK, type, start, len, SEEK_SET); }
/* What another process sees at a range: F_UNLCK, or the kind of lock in the way. */
static struct flock seen;
static int probe_pipe[2];
static short other_sees(const char *path, short type, off_t start, off_t len) {
    if (pipe(probe_pipe)) exit(9);
    pid_t c = fork();
    if (c == 0) {
        int fd = open(path, O_RDWR);
        struct flock l = { .l_type = type, .l_whence = SEEK_SET, .l_start = start, .l_len = len };
        if (fcntl(fd, F_GETLK, &l)) _exit(1);
        if (write(probe_pipe[1], &l, sizeof l) != sizeof l) _exit(2);
        _exit(0);
    }
    int status;
    waitpid(c, &status, 0);
    if (read(probe_pipe[0], &seen, sizeof seen) != sizeof seen) seen.l_type = -1;
    close(probe_pipe[0]); close(probe_pipe[1]);
    return seen.l_type;
}
static int other_can(const char *path, short type, off_t start, off_t len) {
    pid_t c = fork();
    if (c == 0) {
        int fd = open(path, O_RDWR);
        _exit(lock_at(fd, F_SETLK, type, start, len, SEEK_SET) ? (errno == EAGAIN || errno == EACCES ? 1 : 2) : 0);
    }
    int status;
    waitpid(c, &status, 0);
    return WEXITSTATUS(status) == 0;
}
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }
static void on_alarm(int s) { (void)s; }
int main(int argc, char **argv) {
    if (argc < 2) return 2;
    setvbuf(stdout, 0, _IOLBF, 0);
    char path[256], other[256];
    snprintf(path, sizeof path, "%s/locks", argv[1]);
    snprintf(other, sizeof other, "%s/locks2", argv[1]);
    int fd = open(path, O_CREAT | O_TRUNC | O_RDWR, 0644);
    CHECK(fd >= 0);
    CHECK(ftruncate(fd, 4096) == 0);
    /* The basics, as another process sees them. */
    CHECK(other_sees(path, F_WRLCK, 0, 0) == F_UNLCK);
    CHECK(set(fd, F_WRLCK, 100, 10) == 0);
    CHECK(other_sees(path, F_RDLCK, 105, 1) == F_WRLCK);
    CHECK(seen.l_start == 100 && seen.l_len == 10 && seen.l_pid == getpid() && seen.l_whence == SEEK_SET);
    CHECK(other_sees(path, F_WRLCK, 110, 100) == F_UNLCK);
    CHECK(!other_can(path, F_RDLCK, 109, 1));
    CHECK(other_can(path, F_WRLCK, 110, 1));
    CHECK(other_can(path, F_WRLCK, 99, 1));
    /* A process's own locks never conflict, and its GETLK sees nothing. */
    struct flock mine = { .l_type = F_WRLCK, .l_whence = SEEK_SET, .l_start = 100, .l_len = 10 };
    CHECK(fcntl(fd, F_GETLK, &mine) == 0 && mine.l_type == F_UNLCK);
    /* Splitting: unlock the middle. */
    CHECK(set(fd, F_UNLCK, 103, 2) == 0);
    CHECK(other_can(path, F_WRLCK, 103, 2));
    CHECK(!other_can(path, F_WRLCK, 102, 1));
    CHECK(!other_can(path, F_WRLCK, 105, 1));
    /* Changing kind in part of a range; readers share. */
    CHECK(set(fd, F_RDLCK, 100, 2) == 0);
    CHECK(other_can(path, F_RDLCK, 100, 2));
    CHECK(!other_can(path, F_WRLCK, 100, 1));
    CHECK(!other_can(path, F_RDLCK, 102, 1));
    /* Joining: all one range again, and to the end of the file and beyond. */
    CHECK(set(fd, F_WRLCK, 100, 10) == 0);
    CHECK(other_sees(path, F_RDLCK, 100, 1) == F_WRLCK && seen.l_start == 100 && seen.l_len == 10);
    CHECK(set(fd, F_WRLCK, 110, 10) == 0);
    CHECK(other_sees(path, F_RDLCK, 115, 1) == F_WRLCK && seen.l_start == 100 && seen.l_len == 20);
    CHECK(set(fd, F_UNLCK, 0, 0) == 0);
    CHECK(other_sees(path, F_WRLCK, 0, 0) == F_UNLCK);
    CHECK(set(fd, F_WRLCK, 1 << 20, 0) == 0);
    CHECK(!other_can(path, F_WRLCK, 1ll << 40, 1));
    CHECK(other_sees(path, F_RDLCK, 1ll << 40, 1) == F_WRLCK && seen.l_len == 0);
    CHECK(set(fd, F_UNLCK, 0, 0) == 0);
    /* Whence, and a negative length. */
    CHECK(lseek(fd, 500, SEEK_SET) == 500);
    CHECK(lock_at(fd, F_SETLK, F_WRLCK, 10, 5, SEEK_CUR) == 0);
    CHECK(!other_can(path, F_WRLCK, 510, 1) && other_can(path, F_WRLCK, 515, 1));
    CHECK(lock_at(fd, F_SETLK, F_UNLCK, 0, 0, SEEK_SET) == 0);
    CHECK(lock_at(fd, F_SETLK, F_WRLCK, -10, 5, SEEK_END) == 0);
    CHECK(!other_can(path, F_WRLCK, 4086, 1) && other_can(path, F_WRLCK, 4091, 1));
    CHECK(lock_at(fd, F_SETLK, F_UNLCK, 0, 0, SEEK_SET) == 0);
    CHECK(set(fd, F_WRLCK, 200, -50) == 0);
    CHECK(!other_can(path, F_WRLCK, 150, 1) && other_can(path, F_WRLCK, 200, 1) && other_can(path, F_WRLCK, 149, 1));
    CHECK(set(fd, F_UNLCK, 0, 0) == 0);
    /* Bad requests. */
    CHECK(set(fd, 99, 0, 1) == -1 && errno == EINVAL);
    CHECK(lock_at(fd, F_SETLK, F_WRLCK, -1, 1, SEEK_SET) == -1 && errno == EINVAL);
    int ro = open(path, O_RDONLY), wo = open(path, O_WRONLY);
    CHECK(set(ro, F_WRLCK, 0, 1) == -1 && errno == EBADF);
    CHECK(set(wo, F_RDLCK, 0, 1) == -1 && errno == EBADF);
    close(ro); close(wo);
    /* SQLite's trap: closing any descriptor of the file drops the process's locks on it. */
    CHECK(set(fd, F_WRLCK, 0, 1) == 0);
    int second = open(path, O_RDWR);
    CHECK(!other_can(path, F_WRLCK, 0, 1));
    close(second);
    CHECK(other_can(path, F_WRLCK, 0, 1));
    /* A lock on another file stays; dup2 over a descriptor counts as closing it. */
    int fd2 = open(other, O_CREAT | O_RDWR, 0644);
    CHECK(set(fd2, F_WRLCK, 0, 1) == 0 && set(fd, F_WRLCK, 0, 1) == 0);
    second = open(path, O_RDWR);
    close(second);
    CHECK(!other_can(other, F_WRLCK, 0, 1));
    second = open(path, O_RDWR);
    int scratch = open(other, O_RDONLY);
    dup2(scratch, second);
    CHECK(other_can(path, F_WRLCK, 0, 1));
    close(second); close(scratch);
    CHECK(other_can(other, F_WRLCK, 0, 1));
    close(fd2);
    /* A fork's child doesn't inherit them, and closing there doesn't drop the parent's. */
    CHECK(set(fd, F_WRLCK, 0, 1) == 0);
    pid_t c = fork();
    if (c == 0) {
        if (lock_at(fd, F_SETLK, F_WRLCK, 0, 1, SEEK_SET) == 0) _exit(1);
        close(fd);
        _exit(0);
    }
    int status;
    waitpid(c, &status, 0);
    CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    CHECK(!other_can(path, F_WRLCK, 0, 1));
    CHECK(set(fd, F_UNLCK, 0, 0) == 0);
    /* They go when the process does, however it ends. */
    int ready[2];
    CHECK(pipe(ready) == 0);
    c = fork();
    if (c == 0) {
        lock_at(fd, F_SETLK, F_WRLCK, 0, 1, SEEK_SET);
        if (write(ready[1], "x", 1) != 1) _exit(1);
        for (;;) pause();
    }
    char byte;
    CHECK(read(ready[0], &byte, 1) == 1);
    CHECK(set(fd, F_WRLCK, 0, 1) == -1 && (errno == EAGAIN || errno == EACCES));
    kill(c, SIGKILL);
    waitpid(c, &status, 0);
    CHECK(set(fd, F_WRLCK, 0, 1) == 0);
    /* Blocking: F_SETLKW waits for the holder. */
    c = fork();
    if (c == 0) {
        int own = open(path, O_RDWR);
        if (write(ready[1], "x", 1) != 1) _exit(1);
        double t0 = now();
        if (lock_at(own, F_SETLKW, F_WRLCK, 0, 1, SEEK_SET)) _exit(2);
        _exit(now() - t0 > 0.1 ? 0 : 3);
    }
    CHECK(read(ready[0], &byte, 1) == 1);
    usleep(300000);
    CHECK(set(fd, F_UNLCK, 0, 1) == 0);
    waitpid(c, &status, 0);
    CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    /* And a signal interrupts it. */
    CHECK(set(fd, F_WRLCK, 0, 1) == 0);
    c = fork();
    if (c == 0) {
        struct sigaction sa = { .sa_handler = on_alarm };
        sigaction(SIGALRM, &sa, 0);
        int own = open(path, O_RDWR);
        if (write(ready[1], "x", 1) != 1) _exit(1);
        int r = lock_at(own, F_SETLKW, F_WRLCK, 0, 1, SEEK_SET);
        _exit(r == -1 && errno == EINTR ? 0 : 4);
    }
    CHECK(read(ready[0], &byte, 1) == 1);
    usleep(200000);
    kill(c, SIGALRM);
    waitpid(c, &status, 0);
    CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    CHECK(set(fd, F_UNLCK, 0, 0) == 0);
    /* A deadlock is refused, not waited for: A holds 0 and wants 1, B holds 1 and wants 0. */
    int go[2];
    CHECK(pipe(go) == 0);
    CHECK(set(fd, F_WRLCK, 0, 1) == 0);
    c = fork();
    if (c == 0) {
        int own = open(path, O_RDWR);
        lock_at(own, F_SETLK, F_WRLCK, 1, 1, SEEK_SET);
        if (write(ready[1], "x", 1) != 1) _exit(1);
        /* Waits for the parent, until it gets EDEADLK and lets go. */
        int r = lock_at(own, F_SETLKW, F_WRLCK, 0, 1, SEEK_SET);
        _exit(r == 0 ? 0 : 5);
    }
    CHECK(read(ready[0], &byte, 1) == 1);
    usleep(200000);
    CHECK(lock_at(fd, F_SETLKW, F_WRLCK, 1, 1, SEEK_SET) == -1 && errno == EDEADLK);
    CHECK(set(fd, F_UNLCK, 0, 0) == 0);
    waitpid(c, &status, 0);
    CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    /* Open file description locks: owned by the description, so two opens in one process conflict. */
    int a = open(path, O_RDWR), b = open(path, O_RDWR);
    CHECK(lock_at(a, F_OFD_SETLK, F_WRLCK, 0, 1, SEEK_SET) == 0);
    CHECK(lock_at(b, F_OFD_SETLK, F_WRLCK, 0, 1, SEEK_SET) == -1 && (errno == EAGAIN || errno == EACCES));
    struct flock q = { .l_type = F_RDLCK, .l_whence = SEEK_SET, .l_start = 0, .l_len = 1 };
    CHECK(fcntl(b, F_OFD_GETLK, &q) == 0 && q.l_type == F_WRLCK && q.l_pid == -1);
    /* A dup shares it, and closing the dup or another descriptor doesn't drop it. */
    int d = dup(a);
    CHECK(lock_at(d, F_OFD_SETLK, F_WRLCK, 0, 1, SEEK_SET) == 0);
    close(d);
    int third = open(path, O_RDWR);
    close(third);
    CHECK(lock_at(b, F_OFD_SETLK, F_WRLCK, 0, 1, SEEK_SET) == -1);
    CHECK(!other_can(path, F_RDLCK, 0, 1));
    /* It conflicts with a process's lock too, and goes with its last close. */
    close(a);
    CHECK(lock_at(b, F_OFD_SETLK, F_WRLCK, 0, 1, SEEK_SET) == 0);
    CHECK(fcntl(b, F_OFD_SETLK, &(struct flock){ .l_type = F_WRLCK, .l_pid = 1 }) == -1 && errno == EINVAL);
    close(b);
    CHECK(other_can(path, F_WRLCK, 0, 1));
    /* flock is a separate thing, as on Linux. */
    CHECK(set(fd, F_WRLCK, 0, 0) == 0);
    int f = open(path, O_RDWR);
    CHECK(flock(f, LOCK_EX | LOCK_NB) == 0);
    close(f);
    close(fd);
    /* Renamed and hard-linked: a lock belongs to the inode, not the name. */
    fd = open(path, O_RDWR);
    CHECK(set(fd, F_WRLCK, 0, 1) == 0);
    CHECK(rename(path, other) == 0);
    CHECK(!other_can(other, F_WRLCK, 0, 1));
    close(fd);
    printf("locktest: %s\n", failures ? "FAILED" : "passed");
    return failures ? 1 : 0;
}
