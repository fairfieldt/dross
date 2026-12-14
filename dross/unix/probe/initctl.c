/* initctl: init's control from a root shell, through /dev/initctl (dross_rt::initctl; DRIVER-RESTART.md,
 * "Init control"). One request per open, fixed-size messages. */
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

#define REQUEST_BYTES 64
#define REPLY_BYTES 96
#define NAME_BYTES 48

static const char usage[] =
    "usage: initctl list\n"
    "       initctl stop NAME|NUMBER\n"
    "       initctl restart NAME|NUMBER\n"
    "       initctl start NAME|NUMBER\n"
    "       initctl kill NAME|NUMBER\n"
    "       initctl threads\n"
    "       initctl memory\n"
    "       initctl reset [--power-off]\n"
    "\n"
    "list     what init started: number, kind, process id, state, starts, last exit code, name.\n"
    "stop     a service: asks it to stop, ends it after its %stop-ms, and keeps it stopped until start or\n"
    "         restart. Any other program: ends it; it is not started again.\n"
    "restart  stops a service and starts it again at once.\n"
    "start    starts a stopped service.\n"
    "kill     ends a service's run at once with no stop request, as a crash would; init starts it again as after\n"
    "         a crash. Any other program: ends it, as stop does.\n"
    "threads  the kernel log gets every thread that isn't running, its system call and where it waits.\n"
    "memory   the kernel log gets its memory census: each process's frames and what the kernel holds for it.\n"
    "reset    restarts the machine now, without waiting for the session to end: init finishes the disks, asks\n"
    "         powerd (at most 2 s), then the kernel resets. --power-off powers off instead.\n"
    "\n"
    "Root only. Exit status: 0 done, 1 refused or failed, 2 usage.\n";

static uint32_t u32le(const unsigned char *b) { return b[0] | b[1] << 8 | b[2] << 16 | (uint32_t)b[3] << 24; }
static uint64_t u64le(const unsigned char *b) { return u32le(b) | (uint64_t)u32le(b + 4) << 32; }
static void put32(unsigned char *b, uint32_t v) { for (int i = 0; i < 4; i++) b[i] = v >> (8 * i); }

static const char *status_text(int32_t status) {
    switch (status) {
    case 0: return "done";
    case -2: return "no such program";
    case -3: return "more than one program has that name; use its number";
    case -4: return "not a service";
    case -5: return "timed out";
    case -6: return "halted for the session's end";
    case -7: return "failed";
    default: return "refused";
    }
}

static const char *kind_text(unsigned k) {
    return k == 1 ? "service" : k == 2 ? "native" : k == 3 ? "start" : "?";
}

static const char *state_text(unsigned s) {
    static const char *names[] = {"?", "running", "stopped", "exited", "waiting", "stopping", "halted"};
    return s < sizeof names / sizeof *names ? names[s] : "?";
}

/* One missing, extra or mistyped byte. Never guess a program number. */
static int near_name(const char *a, const char *b) {
    while (*a && *a == *b) a++, b++;
    return (*a && !strcmp(a + 1, b)) || (*b && !strcmp(a, b + 1)) ||
           (*a && *b && !strcmp(a + 1, b + 1));
}

/* A miss may have been a typo. Ask init for the live list on a new open;
 * suggest only a unique match and never repeat the original operation. */
static void missing(const char *action, const char *name, uint32_t op) {
    char match[NAME_BYTES + 1] = {0};
    int unique = 0;
    if (strlen(name) >= 3 && name[strspn(name, "0123456789")]) {
        unsigned char request[REQUEST_BYTES] = "ICQ1";
        put32(request + 4, 1);
        int fd = open("/dev/initctl", O_RDWR);
        unsigned count = 0;
        if (fd >= 0 && write(fd, request, sizeof request) == (ssize_t)sizeof request) {
            unsigned char reply[REPLY_BYTES];
            while (read(fd, reply, sizeof reply) == (ssize_t)sizeof reply &&
                   !memcmp(reply, "ICP1", 4) && !u32le(reply + 4)) {
                if (reply[8] == 2) {
                    unique = count == 1;
                    break;
                }
                if ((op == 3 || op == 4) && reply[9] != 1) continue;
                char candidate[NAME_BYTES + 1] = {0};
                memcpy(candidate, reply + 40, NAME_BYTES);
                if (near_name(name, candidate)) {
                    memcpy(match, candidate, sizeof match);
                    count++;
                }
            }
        }
        if (fd >= 0) close(fd);
    }
    fprintf(stderr, "initctl: cannot %s '%s': no such %s. %s%s%s\n", action, name,
            op == 3 || op == 4 ? "service" : "program",
            unique ? "Did you mean '" : "Run 'initctl list' for names and numbers.",
            unique ? match : "", unique ? "'?" : "");
}

int main(int argc, char **argv) {
    uint32_t op, flags = 0;
    const char *name = "";
    if (argc == 2 && !strcmp(argv[1], "list")) op = 1;
    else if (argc == 3 && !strcmp(argv[1], "stop")) op = 2, name = argv[2];
    else if (argc == 3 && !strcmp(argv[1], "restart")) op = 3, name = argv[2];
    else if (argc == 3 && !strcmp(argv[1], "start")) op = 4, name = argv[2];
    else if (argc == 3 && !strcmp(argv[1], "kill")) op = 6, name = argv[2];
    else if (argc == 2 && !strcmp(argv[1], "threads")) op = 7;
    else if (argc == 2 && !strcmp(argv[1], "memory")) op = 8;
    else if (argc == 2 && !strcmp(argv[1], "reset")) op = 5;
    else if (argc == 3 && !strcmp(argv[1], "reset") && !strcmp(argv[2], "--power-off")) op = 5, flags = 1;
    else {
        fputs(usage, argc == 2 && (!strcmp(argv[1], "-h") || !strcmp(argv[1], "--help")) ? stdout : stderr);
        return 2;
    }
    size_t length = strlen(name);
    if (length > NAME_BYTES) {
        fprintf(stderr, "initctl: a name has at most %d bytes\n", NAME_BYTES);
        return 2;
    }
    unsigned char request[REQUEST_BYTES] = "ICQ1";
    put32(request + 4, op);
    put32(request + 8, flags);
    memcpy(request + 16, name, length);
    int fd = open("/dev/initctl", O_RDWR);
    if (fd < 0) {
        fprintf(stderr, "initctl: /dev/initctl: %s\n", strerror(errno));
        return 1;
    }
    if (write(fd, request, sizeof request) != (ssize_t)sizeof request) {
        fprintf(stderr, "initctl: write: %s\n", strerror(errno));
        return 1;
    }
    if (op == 1) printf("%3s  %-7s  %6s  %-8s  %6s  %5s  %s\n", "#", "KIND", "PID", "STATE", "STARTS", "LAST", "NAME");
    for (;;) {
        unsigned char reply[REPLY_BYTES];
        ssize_t n = read(fd, reply, sizeof reply);
        if (n != (ssize_t)sizeof reply || memcmp(reply, "ICP1", 4)) {
            fprintf(stderr, "initctl: %s\n", n < 0 ? strerror(errno) : "no answer from init");
            return 1;
        }
        int32_t status = (int32_t)u32le(reply + 4);
        if (reply[8] == 2) {
            close(fd);
            if (status == -2 && argc == 3 && op != 5) missing(argv[1], name, op);
            else if (status != 0 && argc == 3 && op != 5)
                fprintf(stderr, "initctl: cannot %s '%s': %s\n", argv[1], name, status_text(status));
            else if (op == 5 && status == 0) printf("initctl: %s now\n", flags ? "powering off" : "resetting");
            else if (op != 1 || status != 0) printf("initctl: %s\n", status_text(status));
            return status == 0 ? 0 : 1;
        }
        char program[NAME_BYTES + 1] = {0};
        memcpy(program, reply + 40, NAME_BYTES);
        int64_t last = (int64_t)u64le(reply + 32);
        char code[24] = "-";
        if (last != INT64_MIN) snprintf(code, sizeof code, "%lld", (long long)last);
        printf("%3u  %-7s  %6llu  %-8s  %6llu  %5s  %s%s\n", u32le(reply + 12), kind_text(reply[9]),
               (unsigned long long)u64le(reply + 16), state_text(reply[10]), (unsigned long long)u64le(reply + 24),
               code, program, reply[11] & 1 ? " (shipped)" : "");
    }
}
