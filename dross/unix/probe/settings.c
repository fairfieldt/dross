/* settings: the desktop's settings from a shell (desktop/settings/DESIGN.md 11).
 *
 *   settings                 every key and its value
 *   settings KEY             one value
 *   settings KEY VALUE       change it
 *   settings reset KEY|all   back to the default
 *
 * Opening /dev/settings asks the user for permission; without it this fails. The messages are settingsd's
 * desktop/settings protocol (desktop/settingsd/PROTOCOL.md): a 16-byte header and a UTF-8 body, one message a write,
 * one a read. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <fcntl.h>
#include <unistd.h>

enum { HEADER = 16, MAX_BODY = 8192, DESCRIBE = 1, GET = 2, SET = 3, RESET = 4 };

static uint32_t word(const unsigned char *b) { return b[0] | b[1] << 8 | b[2] << 16 | (uint32_t)b[3] << 24; }
static void put32(unsigned char *b, uint32_t v) { for (int i = 0; i < 4; i++) b[i] = v >> (8 * i); }

static unsigned char reply[HEADER + MAX_BODY + 1];

/* One request and its reply. Returns the status, with the body in `reply + HEADER`, NUL-ended; -1000 if no reply. */
static int call(int fd, uint32_t op, const char *body) {
    static unsigned char request[HEADER + MAX_BODY];
    size_t length = strlen(body);
    if (length > MAX_BODY) {
        fprintf(stderr, "settings: too long\n");
        return -1000;
    }
    memcpy(request, "STQ1", 4);
    put32(request + 4, op);
    put32(request + 8, 1);
    put32(request + 12, 0);
    memcpy(request + HEADER, body, length);
    if (write(fd, request, HEADER + length) != (long)(HEADER + length)) {
        perror("settings");
        return -1000;
    }
    for (;;) {
        long n = read(fd, reply, HEADER + MAX_BODY);
        if (n < HEADER) {
            fprintf(stderr, "settings: no answer\n");
            return -1000;
        }
        /* Changes told to a watcher aren't this one's answer. */
        if (memcmp(reply, "STE1", 4) == 0)
            continue;
        if (memcmp(reply, "STA1", 4) != 0 || word(reply + 8) != 1) {
            fprintf(stderr, "settings: unexpected answer\n");
            return -1000;
        }
        reply[n] = 0;
        return (int32_t)word(reply + 4);
    }
}

static int refused(int status, const char *key) {
    switch (status) {
    case -1000: break;
    case -1: fprintf(stderr, "settings: not allowed\n"); break;
    case -2: fprintf(stderr, "settings: no setting %s here\n", key); break;
    case -5: fprintf(stderr, "settings: couldn't change %s\n", key); break;
    case -22: fprintf(stderr, "settings: not a value %s can have\n", key); break;
    default: fprintf(stderr, "settings: refused (%d)\n", status);
    }
    return 1;
}

int main(int argc, char **argv) {
    if (argc > 1 && (strcmp(argv[1], "-h") == 0 || strcmp(argv[1], "--help") == 0)) {
        printf("usage: settings [KEY [VALUE] | reset KEY|all]\n");
        return 0;
    }
    int fd = open("/dev/settings", O_RDWR);
    if (fd < 0) {
        perror("settings: /dev/settings");
        return 1;
    }
    char body[MAX_BODY];
    if (argc == 1) {
        int status = call(fd, DESCRIBE, "");
        if (status != 0)
            return refused(status, "");
        /* Each line: NAME, KIND, VALUE, DEFAULT, tab-separated. */
        for (char *line = strtok((char *)reply + HEADER, "\n"); line; line = strtok(NULL, "\n")) {
            char *field[4] = {0};
            int at = 0;
            for (char *p = line; at < 4 && p; at++) {
                field[at] = p;
                p = strchr(p, '\t');
                if (p)
                    *p++ = 0;
            }
            if (at == 4)
                printf("%-22s %s\n", field[0], field[2]);
        }
        return 0;
    }
    if (strcmp(argv[1], "reset") == 0) {
        if (argc != 3) {
            fprintf(stderr, "usage: settings reset KEY|all\n");
            return 2;
        }
        int status = call(fd, RESET, argv[2]);
        if (status != 0)
            return refused(status, argv[2]);
        if (reply[HEADER])
            printf("%s\n", reply + HEADER);
        return 0;
    }
    if (argc == 2) {
        int status = call(fd, GET, argv[1]);
        if (status != 0)
            return refused(status, argv[1]);
        printf("%s\n", reply + HEADER);
        return 0;
    }
    size_t used = snprintf(body, sizeof body, "%s", argv[1]);
    for (int i = 2; i < argc && used < sizeof body; i++)
        used += snprintf(body + used, sizeof body - used, " %s", argv[i]);
    if (used >= sizeof body) {
        fprintf(stderr, "settings: too long\n");
        return 2;
    }
    int status = call(fd, SET, body);
    if (status != 0)
        return refused(status, argv[1]);
    printf("%s\n", reply + HEADER);
    return 0;
}
