/* bluetooth-scan [SECONDS]: runs one Bluetooth discovery (at most SECONDS, default 15, at most 60) and prints how
 * many devices it found by transport, how many gave a name, and the strongest signal. It never prints an address or a
 * name: those are other people's (user/bluetooth-control/PROTOCOL.md). It connects to nothing. Opening /dev/bluetooth
 * asks the user for permission; without it this fails. The messages are Bluetooth control v1 (BTCT) in the 32-byte
 * OSCP frame: one message a write, one a read. */
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

enum {
    PROTOCOL = 0x54435442, MAJOR = 1, REQUEST = 1, REPLY = 2, HEADER = 32,
    DESCRIBE = 0, DISCOVER = 2,
    PAGE = 16, DEVICE = 64, MAX_DEVICES = 256,
    RUNNING = 1, COMPLETE = 2, FAILED = 3, NOTHING_FURTHER = 0xffff,
};

static uint16_t half(const unsigned char *b) { return b[0] | b[1] << 8; }
static uint32_t word(const unsigned char *b) { return b[0] | b[1] << 8 | b[2] << 16 | (uint32_t)b[3] << 24; }
static uint64_t dword(const unsigned char *b) { return word(b) | (uint64_t)word(b + 4) << 32; }
static void put16(unsigned char *b, uint16_t v) { b[0] = v; b[1] = v >> 8; }
static void put32(unsigned char *b, uint32_t v) { for (int i = 0; i < 4; i++) b[i] = v >> (8 * i); }
static void put64(unsigned char *b, uint64_t v) { for (int i = 0; i < 8; i++) b[i] = v >> (8 * i); }
static uint64_t now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * 1000000000u + (uint64_t)t.tv_nsec;
}

/* One request and its reply. Returns the reply body's length after the status (the body is at reply + HEADER + 4),
 * or -1 with a message printed. */
static long call(int fd, uint32_t op, const unsigned char *body, uint32_t length, unsigned char *reply, size_t room) {
    static uint64_t id;
    unsigned char request[HEADER + 16] = {0};
    id++;
    put32(request, PROTOCOL);
    put16(request + 4, MAJOR);
    put16(request + 6, REQUEST);
    put32(request + 8, op);
    put32(request + 12, length);
    put64(request + 16, id);
    memcpy(request + HEADER, body, length);
    if (write(fd, request, HEADER + length) != (long)(HEADER + length)) {
        perror("bluetooth-scan: request");
        return -1;
    }
    long n = read(fd, reply, room);
    if (n < HEADER + 4 || word(reply) != PROTOCOL || half(reply + 6) != REPLY || word(reply + 8) != op ||
        dword(reply + 16) != id || word(reply + 12) != (uint32_t)(n - HEADER)) {
        fprintf(stderr, "bluetooth-scan: unexpected reply (%ld bytes)\n", n);
        return -1;
    }
    int32_t status = (int32_t)word(reply + HEADER);
    if (status != 0) {
        fprintf(stderr, "bluetooth-scan: the service refused (status %d)\n", status);
        return -1;
    }
    return n - HEADER - 4;
}

/* One page of a discovery; 0 with a message printed if the reply isn't one. */
static int page(int fd, uint64_t generation, uint16_t cursor, unsigned char *reply, size_t room) {
    unsigned char ask[16] = {0};
    put64(ask, generation);
    put16(ask + 8, cursor);
    long n = call(fd, DISCOVER, ask, 16, reply, room);
    if (n < 0)
        return 0;
    const unsigned char *body = reply + HEADER + 4;
    uint16_t count = n >= PAGE ? half(body + 12) : 0;
    if (n < PAGE || count > 16 || n != PAGE + (long)count * DEVICE || dword(body) == 0) {
        fprintf(stderr, "bluetooth-scan: malformed page\n");
        return 0;
    }
    return 1;
}

int main(int argc, char **argv) {
    int seconds = argc > 1 ? atoi(argv[1]) : 15;
    if (seconds < 1 || seconds > 60) {
        fprintf(stderr, "usage: bluetooth-scan [SECONDS, 1 to 60]\n");
        return 2;
    }
    int fd = open("/dev/bluetooth", O_RDWR);
    if (fd < 0) {
        fprintf(stderr, "bluetooth-scan: no Bluetooth (%s)\n", strerror(errno));
        return 1;
    }
    static unsigned char reply[4096];
    const unsigned char *body = reply + HEADER + 4;
    long n = call(fd, DESCRIBE, NULL, 0, reply, sizeof reply);
    if (n < 12)
        return 1;
    if (body[1] != 1) {
        fprintf(stderr, "bluetooth-scan: the controller isn't ready\n");
        return 1;
    }
    if (!(word(body + 4) & 1)) {
        fprintf(stderr, "bluetooth-scan: this controller can't search\n");
        return 1;
    }
    /* Start (generation 0) and wait for the discovery to end; then read it whole, since a device's name and signal
     * can arrive after it is first listed. A cursor is the index of the page's first device. */
    uint64_t generation = 0, deadline = now() + (uint64_t)seconds * 1000000000u;
    int state;
    for (;;) {
        if (!page(fd, generation, 0, reply, sizeof reply))
            return 1;
        generation = dword(body);
        state = body[8];
        if (state != RUNNING || now() >= deadline)
            break;
        struct timespec pause = {0, 500000000};
        nanosleep(&pause, NULL);
    }
    unsigned le = 0, classic = 0, named = 0, total = 0;
    int strongest = -128;
    for (uint16_t cursor = 0;;) {
        if (!page(fd, generation, cursor, reply, sizeof reply))
            return 1;
        uint16_t count = half(body + 12);
        for (unsigned i = 0; i < count; i++, total++) {
            const unsigned char *d = body + PAGE + i * DEVICE;
            if (d[7] == 2)
                classic++;
            else
                le++;
            if (d[16])
                named++;
            int signal = (int8_t)d[9];
            if (signal != 127 && signal > strongest)
                strongest = signal;
        }
        uint16_t next = half(body + 10);
        if (next == NOTHING_FURTHER || next <= cursor || total >= MAX_DEVICES)
            break;
        cursor = next;
    }
    printf("bluetooth-scan: %s; %u devices (%u LE, %u BR/EDR), %u named", state == COMPLETE ? "complete" :
           state == FAILED ? "failed" : state == RUNNING ? "still running at the time limit" : "ended", total, le, classic, named);
    if (strongest > -128)
        printf(", strongest %d dBm", strongest);
    printf("\n");
    close(fd);
    return state == FAILED;
}
