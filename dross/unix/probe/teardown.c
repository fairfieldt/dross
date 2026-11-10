// Threads blocked in Linux system calls when their process ends must end with it, never return to user code with
// EIO. Each child here starts threads that block in epoll_pwait, a futex wait or a pipe read, and is then ended by
// exit_group from its main thread, by SIGKILL, or by SIGTERM's default action. A thread whose call fails with EIO
// writes 'E' to the report pipe and keeps going, as libuv's poll loop would assert and abort.
#define _GNU_SOURCE
#include <errno.h>
#include <linux/futex.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define THREADS 8
#define RUNS 25

static int report = -1, epoll_fd = -1, idle[2];
static int word;
// Threads of this child that have started.
static int started;

static void sleep_ms(long ms) {
    struct timespec t = {ms / 1000, (ms % 1000) * 1000000};
    while (nanosleep(&t, &t) != 0 && errno == EINTR) {}
}

static void *blocker(void *arg) {
    long kind = (long)arg % 3;
    char byte = 'R';
    write(report, &byte, 1);
    __atomic_add_fetch(&started, 1, __ATOMIC_RELEASE);
    for (;;) {
        long r;
        char buffer;
        struct epoll_event event;
        if (kind == 0) r = epoll_pwait(epoll_fd, &event, 1, -1, NULL);
        else if (kind == 1) r = syscall(SYS_futex, &word, FUTEX_WAIT_PRIVATE, 0, NULL, NULL, 0);
        else r = read(idle[0], &buffer, 1);
        if (r < 0 && errno == EIO) {
            byte = 'E';
            write(report, &byte, 1);
        }
    }
    return NULL;
}

// One child: returns how many EIO reports its threads made, or -1 if it didn't end as `how` should end it.
static int run_child(int how) {
    int pipe_fds[2];
    if (pipe(pipe_fds) != 0) return -1;
    pid_t child = fork();
    if (child < 0) return -1;
    if (child == 0) {
        close(pipe_fds[0]);
        report = pipe_fds[1];
        epoll_fd = epoll_create1(0);
        if (epoll_fd < 0 || pipe(idle) != 0) _exit(90);
        for (long i = 0; i < THREADS; i++) {
            pthread_t thread;
            if (pthread_create(&thread, NULL, blocker, (void *)i) != 0) _exit(91);
        }
        if (how == 0) {
            // Every thread started (a fixed wait alone lost one that was slow to start), then long enough for each to
            // be blocked in its call.
            while (__atomic_load_n(&started, __ATOMIC_ACQUIRE) < THREADS) sleep_ms(1);
            sleep_ms(30);
            syscall(SYS_exit_group, 0);
        }
        for (;;) pause();
    }
    close(pipe_fds[1]);
    int ready = 0, eio = 0;
    char byte;
    while (ready < THREADS && read(pipe_fds[0], &byte, 1) == 1) {
        if (byte == 'R') ready++;
        else if (byte == 'E') eio++;
    }
    if (how != 0) {
        // Long enough for every thread to be blocked in its call.
        sleep_ms(30);
        kill(child, how == 1 ? SIGKILL : SIGTERM);
    }
    int status = 0;
    if (waitpid(child, &status, 0) != child) return -1;
    // EOF once every thread of the child has gone.
    while (read(pipe_fds[0], &byte, 1) == 1)
        if (byte == 'E') eio++;
    close(pipe_fds[0]);
    int ended = how == 0 ? WIFEXITED(status) && WEXITSTATUS(status) == 0
                         : WIFSIGNALED(status) && WTERMSIG(status) == (how == 1 ? SIGKILL : SIGTERM);
    if (ready != THREADS || !ended) {
        fprintf(stderr, "teardown: mode %d ready %d status %#x\n", how, ready, status);
        return -1;
    }
    return eio;
}

int main(void) {
    const char *names[] = {"exit_group", "SIGKILL", "SIGTERM"};
    int failed = 0;
    for (int how = 0; how < 3; how++) {
        int eio = 0, broken = 0;
        for (int run = 0; run < RUNS; run++) {
            int r = run_child(how);
            if (r < 0) broken++;
            else eio += r;
        }
        printf("teardown: %s: %d children, %d EIO returns to user, %d ended wrongly\n", names[how], RUNS, eio, broken);
        failed |= eio != 0 || broken != 0;
    }
    if (failed) {
        printf("teardown: FAILED\n");
        return 1;
    }
    printf("ok: teardown never returns EIO to a dying process's threads\n");
    return 0;
}
