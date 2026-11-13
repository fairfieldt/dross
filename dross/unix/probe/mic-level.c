/* mic-level [SECONDS]: measures the microphones for a few seconds (default 2, at most 5) and prints each one's
 * level. Opening /dev/microphone asks the user for permission; without it this fails. The samples are measured
 * as they arrive and never stored. The messages are audiod's version-2 capture protocol
 * (user/audiod/src/capture.rs): one message a write, one a read. */
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

enum { VERSION = 2, START = 8, READ = 9, STOP = 10, HEADER = 32, MAX_FRAMES = 2048, MAX_CHANNELS = 8 };

static uint64_t now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * 1000000000u + (uint64_t)t.tv_nsec;
}
static uint32_t word(const unsigned char *b) { return b[0] | b[1] << 8 | b[2] << 16 | (uint32_t)b[3] << 24; }

/* One request and its reply. Returns the reply's length, or -1 with a message printed. */
static long call(int fd, uint32_t op, uint32_t value, unsigned char *reply, size_t room) {
    static uint64_t id;
    unsigned char request[HEADER] = {0};
    uint64_t deadline = now() + 1000000000u;
    uint32_t head[2] = {VERSION, op};
    id++;
    memcpy(request, head, 8);
    memcpy(request + 8, &id, 8);
    memcpy(request + 16, &deadline, 8);
    memcpy(request + 24, &value, 4);
    if (write(fd, request, HEADER) != HEADER) {
        perror("mic-level: request");
        return -1;
    }
    long n = read(fd, reply, room);
    if (n < HEADER || word(reply) != VERSION || memcmp(reply + 8, &id, 8) != 0) {
        fprintf(stderr, "mic-level: the microphone service stopped answering\n");
        return -1;
    }
    if ((int32_t)word(reply + 4) != 0) {
        fprintf(stderr, "mic-level: the microphone service refused (%d)\n", (int32_t)word(reply + 4));
        return -1;
    }
    return n;
}

int main(int argc, char **argv) {
    double seconds = argc > 1 ? atof(argv[1]) : 2;
    if (!(seconds >= 0.1 && seconds <= 5)) {
        fprintf(stderr, "usage: mic-level [SECONDS]  (0.1 to 5)\n");
        return 2;
    }
    int fd = open("/dev/microphone", O_RDWR);
    if (fd < 0) {
        fprintf(stderr, errno == EACCES ? "mic-level: not allowed to use the microphone\n" : "mic-level: no microphone: %s\n", strerror(errno));
        return 1;
    }
    static unsigned char reply[HEADER + MAX_FRAMES * MAX_CHANNELS * 2];
    if (call(fd, START, 0, reply, sizeof reply) < 0)
        return 1;
    double squares[MAX_CHANNELS] = {0};
    int peak[MAX_CHANNELS] = {0};
    uint32_t channels = 0, rate = 0;
    uint64_t frames = 0, wanted = 0, until = now() + (uint64_t)((seconds + 2) * 1e9);
    int failed = 0;
    do {
        long n = call(fd, READ, MAX_FRAMES, reply, sizeof reply);
        if (n < 0) {
            failed = 1;
            break;
        }
        uint32_t got = word(reply + 16);
        channels = word(reply + 20);
        rate = word(reply + 28);
        if (channels == 0 || channels > MAX_CHANNELS || rate == 0 || (size_t)n != HEADER + (size_t)got * channels * 2) {
            fprintf(stderr, "mic-level: unexpected reply\n");
            failed = 1;
            break;
        }
        wanted = (uint64_t)(seconds * rate);
        for (uint32_t f = 0; f < got && frames < wanted; f++, frames++)
            for (uint32_t c = 0; c < channels; c++) {
                const unsigned char *s = reply + HEADER + (f * channels + c) * 2;
                int v = (int16_t)(s[0] | s[1] << 8);
                squares[c] += (double)v * v;
                if (abs(v) > peak[c])
                    peak[c] = abs(v);
            }
        memset(reply, 0, sizeof reply);
        if (got == 0)
            usleep(10000);
    } while (frames < wanted && now() < until);
    call(fd, STOP, 0, reply, sizeof reply);
    close(fd);
    if (failed || frames == 0) {
        fprintf(stderr, "mic-level: nothing was captured\n");
        return 1;
    }
    printf("%llu frames at %u Hz, %u microphones\n", (unsigned long long)frames, rate, channels);
    for (uint32_t c = 0; c < channels; c++) {
        double rms = sqrt(squares[c] / frames) / 32768.0;
        printf("microphone %u: rms %.1f dBFS, peak %.1f dBFS\n", c, rms > 0 ? 20 * log10(rms) : -200.0,
               peak[c] > 0 ? 20 * log10(peak[c] / 32768.0) : -200.0);
    }
    return 0;
}
