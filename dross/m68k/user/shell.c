// The m68k boot profile's first task. All I/O crosses the TRAP #0 boundary.
#include "q800-abi.h"
extern long call(unsigned long nr, unsigned long arg1, unsigned long arg2);

static long write(const char *text, unsigned long len)
{
    return call(DROSS_LOG, (unsigned long)text, len);
}

static void print(const char *text)
{
    unsigned long len = 0;
    while (text[len]) ++len;
    write(text, len);
}

static int equals(const char *a, const char *b)
{
    while (*a && *a == *b) { ++a; ++b; }
    return *a == *b;
}

static void execute(char *line)
{
    char *cmd = line;
    while (*cmd == ' ') ++cmd;
    char *arg = cmd;
    while (*arg && *arg != ' ') ++arg;
    if (*arg) *arg++ = '\0';

    if (!*cmd) return;
    if (equals(cmd, "help")) {
        print("Commands: help, uname, echo TEXT, check\n");
    } else if (equals(cmd, "uname")) {
        print("Dross m68k 68040 QEMU Quadra 800\n");
    } else if (equals(cmd, "echo")) {
        print(arg);
        print("\n");
    } else if (equals(cmd, "check")) {
        long kernel = write((const char *)0x10000, 4);
        long device = write((const char *)0x5000c020, 1);
        long guard = write((const char *)0x10ffbfff, 2);
        long unknown = call(0xffff, 0, 0);
        print(kernel == DROSS_ACCESS_DENIED && device == DROSS_ACCESS_DENIED
              && guard == DROSS_ACCESS_DENIED && unknown == DROSS_BAD_SYSCALL
              ? "copyin rejected kernel, SCC and stack-guard addresses; unknown syscall rejected\n"
              : "check FAILED\n");
    } else {
        print("unknown command: ");
        print(cmd);
        print("\n");
    }
}

void shell(void)
{
    static char line[128]; // data/BSS, distinct from the read-only code mapping
    int eat_lf = 0;
    print("q800-init: serial shell ready (type help)\n");
    for (;;) {
        unsigned long len = 0;
        print("dross-q800> ");
        for (;;) {
            unsigned char byte = call(Q800_CONSOLE_GETC, 0, 0);
            if (eat_lf && byte == '\n') { eat_lf = 0; continue; }
            eat_lf = byte == '\r';
            if (byte == '\r' || byte == '\n') {
                print("\n");
                break;
            }
            if (byte == '\b' || byte == 127) {
                if (len) { --len; print("\b \b"); }
            } else if (byte >= 32 && byte < 127) {
                if (len + 1 == sizeof line) { print("\a"); continue; }
                line[len++] = byte;
                write(&line[len - 1], 1);
            }
        }
        line[len] = '\0';
        execute(line);
    }
}
