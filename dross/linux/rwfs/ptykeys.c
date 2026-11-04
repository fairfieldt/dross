/* Runs a program on a new PTY and types at it, for what only works on a terminal.
 *   usage: ptykeys KEYS PROGRAM ARGS...      in KEYS, \e is escape and \n a newline */
#define _GNU_SOURCE
#include <fcntl.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/wait.h>
#include <termios.h>
#include <unistd.h>
int main(int argc, char **argv) {
    if (argc < 3) return 2;
    int master = posix_openpt(O_RDWR | O_NOCTTY);
    if (master < 0 || grantpt(master) || unlockpt(master)) { perror("pty"); return 2; }
    struct winsize size = { .ws_row = 24, .ws_col = 80 };
    ioctl(master, TIOCSWINSZ, &size);
    /* Held open here, or the master reports a hangup until the child gets as far as opening it. */
    int held = open(ptsname(master), O_RDWR | O_NOCTTY);
    if (held < 0) { perror("pty slave"); return 2; }
    pid_t child = fork();
    if (child == 0) {
        setsid();
        int slave = open(ptsname(master), O_RDWR);
        if (slave < 0) _exit(3);
        ioctl(slave, TIOCSCTTY, 0);
        dup2(slave, 0); dup2(slave, 1); dup2(slave, 2);
        close(master);
        setenv("TERM", "vt100", 1);
        execv(argv[2], argv + 2);
        _exit(4);
    }
    char keys[1024];
    size_t n = 0;
    for (const char *k = argv[1]; *k && n < sizeof keys; k++) {
        if (k[0] == '\\' && k[1] == 'e') { keys[n++] = 27; k++; }
        else if (k[0] == '\\' && k[1] == 'n') { keys[n++] = '\n'; k++; }
        else keys[n++] = *k;
    }
    char sink[4096];
    size_t last = 0;
    /* Whatever the screen gets goes nowhere. Start typing when it has drawn and gone quiet: going to raw mode drops what
     * was typed before. */
    for (int i = 0, seen = 0, quiet = 0; i < 1500 && !(seen && quiet >= 15); i++) {
        struct pollfd p = { master, POLLIN, 0 };
        if (poll(&p, 1, 20) > 0) {
            if (read(master, sink, sizeof sink) <= 0) break;
            seen = 1;
            quiet = 0;
        } else {
            quiet++;
        }
    }
    for (size_t i = 0; i < n; i++) {
        if (write(master, keys + i, 1) != 1) break;
        /* A person pauses after escape: BusyBox takes what follows within 50 ms for an escape sequence, and drops it. */
        for (int wait = keys[i] == 27 ? 15 : 1; wait > 0; wait--) {
            struct pollfd p = { master, POLLIN, 0 };
            if (poll(&p, 1, 20) > 0 && read(master, sink, sizeof sink) <= 0) break;
        }
    }
    int status = 0;
    for (int i = 0; i < 500; i++) {
        pid_t done = waitpid(child, &status, WNOHANG);
        if (done == child) return WIFEXITED(status) ? WEXITSTATUS(status) : 1;
        struct pollfd p = { master, POLLIN, 0 };
        ssize_t got = 0;
        if (poll(&p, 1, 20) > 0 && (got = read(master, sink, sizeof sink)) > 0) last = got;
    }
    /* Still running: show the screen, for whoever reads the log. */
    kill(child, 9);
    fprintf(stderr, "ptykeys: %s did not finish; last output:\n", argv[2]);
    for (size_t i = 0; i < last; i++) if (sink[i] >= 32 && sink[i] < 127) fputc(sink[i], stderr);
    fputc('\n', stderr);
    return 1;
}
