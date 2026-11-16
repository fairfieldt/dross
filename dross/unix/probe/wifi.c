/* wifi: the machine's Wi-Fi from a shell (user/wifi-control/PROTOCOL.md), the same service Settings uses.
 *
 *   wifi                     the radio, the link and the network joined
 *   wifi scan                the networks in range
 *   wifi saved               the saved networks
 *   wifi save SSID           save a WPA2 network; its passphrase is read from the first line of standard input
 *   wifi save --open SSID    save an open network
 *   wifi join SSID           join a saved network
 *   wifi forget SSID         forget a saved network
 *   wifi disconnect          leave the network until the next join
 *   wifi on | wifi off       turn the radio on or off
 *   wifi wait SECONDS        wait until a network is joined; exit 1 if none is by then
 *
 * The passphrase goes to the Wi-Fi owner, which keeps it in its private store on the device; nothing prints it, and
 * no reply carries it. Opening /dev/wifi asks the user for permission; without it this fails. The messages are Wi-Fi
 * control v1 (WFCT) in the 32-byte OSCP frame: one message a write, one a read. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <fcntl.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>

enum {
    PROTOCOL = 0x54434657, MAJOR = 1, REQUEST = 1, REPLY = 2, HEADER = 32,
    DESCRIBE = 0, STATUS = 1, SCAN = 2, JOIN = 3, DISCONNECT = 4, SET_RADIO = 5, SAVE = 6, LIST = 7, FORGET = 8,
    STATUS_BYTES = 64, ENTRY = 48, MAX_SCAN = 256, NO_CURSOR = 0xffff,
    OPEN_NETWORK = 1, WPA2 = 2,
};

static uint16_t half(const unsigned char *b) { return b[0] | b[1] << 8; }
static uint32_t word(const unsigned char *b) { return b[0] | b[1] << 8 | b[2] << 16 | (uint32_t)b[3] << 24; }
static uint64_t dword(const unsigned char *b) { return word(b) | (uint64_t)word(b + 4) << 32; }
static void put16(unsigned char *b, uint16_t v) { b[0] = v; b[1] = v >> 8; }
static void put32(unsigned char *b, uint32_t v) { for (int i = 0; i < 4; i++) b[i] = v >> (8 * i); }
static void put64(unsigned char *b, uint64_t v) { for (int i = 0; i < 8; i++) b[i] = v >> (8 * i); }
static void erase(volatile unsigned char *b, size_t n) { while (n--) *b++ = 0; }

static unsigned char reply[HEADER + 4 + 16 + 32 * ENTRY];

static const char *refusal(int32_t status) {
    switch (status) {
    case -1: return "not supported by this radio";
    case -2: return "not allowed";
    case -3: return "the radio isn't available";
    case -4: return "too many saved networks";
    case -5: return "not a valid network";
    case -7: return "not now (is the radio on, and the network saved?)";
    case -8: return "no answer in time";
    default: return "refused";
    }
}

/* One request and its reply. Returns the reply body's length after the status (the body is at reply + HEADER + 4),
 * or -1 with a message printed. The request is erased once sent: it may hold a passphrase. */
static long call(int fd, uint32_t op, unsigned char *body, uint32_t length) {
    static uint64_t id;
    unsigned char request[HEADER + 164] = {0};
    id++;
    put32(request, PROTOCOL);
    put16(request + 4, MAJOR);
    put16(request + 6, REQUEST);
    put32(request + 8, op);
    put32(request + 12, length);
    put64(request + 16, id);
    memcpy(request + HEADER, body, length);
    long sent = write(fd, request, HEADER + length);
    erase(request, sizeof request);
    if (sent != (long)(HEADER + length)) {
        perror("wifi: request");
        return -1;
    }
    long n = read(fd, reply, sizeof reply);
    if (n < HEADER + 4 || word(reply) != PROTOCOL || half(reply + 6) != REPLY || word(reply + 8) != op ||
        dword(reply + 16) != id || word(reply + 12) != (uint32_t)(n - HEADER)) {
        fprintf(stderr, "wifi: unexpected reply (%ld bytes)\n", n);
        return -1;
    }
    int32_t status = (int32_t)word(reply + HEADER);
    if (status != 0) {
        fprintf(stderr, "wifi: %s\n", refusal(status));
        return -1;
    }
    return n - HEADER - 4;
}

static const unsigned char *body(void) { return reply + HEADER + 4; }

static void ssid_text(const unsigned char *bytes, unsigned length, char *out) {
    unsigned at = 0;
    for (unsigned i = 0; i < length && i < 32; i++)
        out[at++] = bytes[i] >= 0x20 && bytes[i] < 0x7f ? bytes[i] : '?';
    out[at] = 0;
}

/* Status: 0 if read, with joined set when a network is joined (link Authorized). */
static int status(int fd, int print, int *joined) {
    long n = call(fd, STATUS, NULL, 0);
    if (n != STATUS_BYTES) {
        if (n >= 0)
            fprintf(stderr, "wifi: malformed status\n");
        return -1;
    }
    const unsigned char *s = body();
    static const char *radio[] = {"unknown", "off", "on"}, *link[] = {"down", "associating", "authenticating", "connected", "unknown"};
    *joined = s[1] == 3;
    if (!print)
        return 0;
    printf("radio %s, %s", s[0] < 3 ? radio[s[0]] : "?", s[1] < 5 ? link[s[1]] : "?");
    if (s[30]) {
        char name[33];
        ssid_text(s + 32, s[30], name);
        printf(" to %s", name);
    }
    if (s[3] & 8)
        printf(", signal %d dBm", (int16_t)half(s + 28));
    if (s[3] & 4)
        printf(", %u MHz", half(s + 26));
    printf("\n");
    return 0;
}

/* The saved network named ssid: its profile ID, or 0 (with a message) if there is none. */
static uint64_t saved(int fd, const char *ssid, int print) {
    long n = call(fd, LIST, NULL, 0);
    if (n < 8)
        return 0;
    unsigned count = half(body());
    if (n != 8 + (long)count * ENTRY) {
        fprintf(stderr, "wifi: malformed list\n");
        return 0;
    }
    for (unsigned i = 0; i < count; i++) {
        const unsigned char *e = body() + 8 + i * ENTRY;
        unsigned length = e[9];
        if (print) {
            char name[33];
            ssid_text(e + 16, length, name);
            printf("%-32s %s\n", name, e[8] == OPEN_NETWORK ? "open" : "WPA2");
        } else if (length == strlen(ssid) && memcmp(e + 16, ssid, length) == 0) {
            return dword(e);
        }
    }
    if (!print)
        fprintf(stderr, "wifi: %s isn't saved\n", ssid);
    return print;
}

/* One page of a scan snapshot (generation 0 starts a scan): the reply's body length, or -1. */
static long page(int fd, uint64_t generation, uint16_t cursor) {
    unsigned char ask[16] = {0};
    put64(ask, generation);
    put16(ask + 8, cursor);
    long n = call(fd, SCAN, ask, sizeof ask);
    if (n >= 16 && n != 16 + (long)half(body() + 12) * ENTRY) {
        fprintf(stderr, "wifi: malformed scan page\n");
        return -1;
    }
    return n < 16 ? -1 : n;
}

static int scan(int fd) {
    if (page(fd, 0, 0) < 0)
        return 1;
    uint64_t generation = dword(body());
    /* A running scan: read its first page again until it has finished (at most 15 s). */
    for (int tries = 0; body()[8] == 1 && tries < 30; tries++) {
        usleep(500000);
        if (page(fd, generation, 0) < 0)
            return 1;
    }
    unsigned shown = 0;
    for (;;) {
        unsigned count = half(body() + 12), next = half(body() + 10);
        for (unsigned i = 0; i < count; i++) {
            const unsigned char *e = body() + 16 + i * ENTRY;
            static const char *security[] = {"?", "open", "WPA2", "other"};
            char name[33];
            ssid_text(e + 16, e[6], name);
            printf("%-32s %4d dBm %5u MHz %s\n", e[6] ? name : "(hidden)", (int16_t)half(e + 10), half(e + 8),
                   e[7] < 4 ? security[e[7]] : "?");
            shown++;
        }
        if (next == NO_CURSOR || shown >= MAX_SCAN)
            break;
        if (page(fd, generation, next) < 0)
            return 1;
    }
    if (shown == 0)
        printf("no networks\n");
    return 0;
}

/* The passphrase: the first line of standard input, without echo when it is a terminal. */
static int passphrase(unsigned char *out, unsigned *length) {
    struct termios before, quiet;
    int terminal = isatty(0) && tcgetattr(0, &before) == 0;
    if (terminal) {
        fprintf(stderr, "Passphrase: ");
        quiet = before;
        quiet.c_lflag &= ~ECHO;
        tcsetattr(0, TCSANOW, &quiet);
    }
    char line[130];
    int got = fgets(line, sizeof line, stdin) != NULL;
    if (terminal) {
        tcsetattr(0, TCSANOW, &before);
        fprintf(stderr, "\n");
    }
    size_t n = got ? strcspn(line, "\r\n") : 0;
    int fits = n >= 8 && n <= 63;
    if (fits)
        memcpy(out, line, n);
    *length = fits ? n : 0;
    erase((unsigned char *)line, sizeof line);
    if (!fits)
        fprintf(stderr, "wifi: a WPA2 passphrase is 8 to 63 characters\n");
    return fits;
}

static int save(int fd, const char *ssid, int open_network) {
    size_t length = strlen(ssid);
    if (length == 0 || length > 32) {
        fprintf(stderr, "wifi: a network name is 1 to 32 bytes\n");
        return 2;
    }
    unsigned char request[164] = {0};
    unsigned secret = 0;
    if (!open_network && !passphrase(request + 36, &secret))
        return 2;
    request[0] = open_network ? OPEN_NETWORK : WPA2;
    request[1] = length;
    request[2] = secret;
    memcpy(request + 4, ssid, length);
    long n = call(fd, SAVE, request, sizeof request);
    erase(request, sizeof request);
    if (n != 8)
        return 1;
    printf("saved %s\n", ssid);
    return 0;
}

static int by_name(int fd, uint32_t op, const char *ssid) {
    uint64_t id = saved(fd, ssid, 0);
    if (!id)
        return 1;
    unsigned char ask[8];
    put64(ask, id);
    long n = call(fd, op, ask, sizeof ask);
    if (n < 0)
        return 1;
    if (op == JOIN) {
        int joined = 0;
        return status(fd, 1, &joined) != 0;
    }
    printf("forgot %s\n", ssid);
    return 0;
}

static int radio(int fd, int on) {
    unsigned char ask[4] = {on, 0, 0, 0};
    if (call(fd, SET_RADIO, ask, sizeof ask) != STATUS_BYTES)
        return 1;
    int joined = 0;
    return status(fd, 1, &joined) != 0;
}

static int wait_joined(int fd, const char *seconds) {
    long limit = atol(seconds);
    if (limit <= 0 || limit > 600) {
        fprintf(stderr, "wifi: wait 1 to 600 seconds\n");
        return 2;
    }
    struct timespec start, now;
    clock_gettime(CLOCK_MONOTONIC, &start);
    for (;;) {
        int joined = 0;
        if (status(fd, 0, &joined) != 0)
            return 1;
        clock_gettime(CLOCK_MONOTONIC, &now);
        long waited = now.tv_sec - start.tv_sec;
        if (joined) {
            status(fd, 1, &joined);
            return 0;
        }
        if (waited >= limit) {
            status(fd, 1, &joined);
            fprintf(stderr, "wifi: no network joined in %ld s\n", limit);
            return 1;
        }
        usleep(500000);
    }
}

static int usage(void) {
    fprintf(stderr, "usage: wifi [scan | saved | save [--open] SSID | join SSID | forget SSID | disconnect | on | off | wait SECONDS]\n");
    return 2;
}

int main(int argc, char **argv) {
    if (argc > 1 && (strcmp(argv[1], "-h") == 0 || strcmp(argv[1], "--help") == 0)) {
        usage();
        return 0;
    }
    int fd = open("/dev/wifi", O_RDWR);
    if (fd < 0) {
        perror("wifi: /dev/wifi");
        return 1;
    }
    const char *command = argc > 1 ? argv[1] : "status";
    int joined = 0;
    if (strcmp(command, "status") == 0 && argc <= 2)
        return status(fd, 1, &joined) != 0;
    if (strcmp(command, "scan") == 0 && argc == 2)
        return scan(fd);
    if (strcmp(command, "saved") == 0 && argc == 2)
        return saved(fd, "", 1) ? 0 : 1;
    if (strcmp(command, "save") == 0 && argc == 3)
        return save(fd, argv[2], 0);
    if (strcmp(command, "save") == 0 && argc == 4 && strcmp(argv[2], "--open") == 0)
        return save(fd, argv[3], 1);
    if (strcmp(command, "join") == 0 && argc == 3)
        return by_name(fd, JOIN, argv[2]);
    if (strcmp(command, "forget") == 0 && argc == 3)
        return by_name(fd, FORGET, argv[2]);
    if (strcmp(command, "disconnect") == 0 && argc == 2)
        return call(fd, DISCONNECT, NULL, 0) == STATUS_BYTES ? status(fd, 1, &joined) != 0 : 1;
    if ((strcmp(command, "on") == 0 || strcmp(command, "off") == 0) && argc == 2)
        return radio(fd, strcmp(command, "on") == 0);
    if (strcmp(command, "wait") == 0 && argc == 3)
        return wait_joined(fd, argv[2]);
    return usage();
}
