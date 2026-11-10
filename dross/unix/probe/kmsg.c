/* Read one bounded snapshot of /dev/kmsg without waiting for another record. */
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <unistd.h>

int main(int argc, char **argv) {
    int input = open("/dev/kmsg", O_RDONLY | O_NONBLOCK);
    if (input < 0) { perror("kmsg"); return 1; }
    int output = argc > 1 ? open(argv[1], O_WRONLY | O_CREAT | O_TRUNC, 0600) : STDOUT_FILENO;
    if (output < 0) { perror("kmsg output"); close(input); return 1; }
    size_t total = 0;
    char buffer[16384];
    int result = 0;
    while (total < 1024 * 1024) {
        ssize_t n = read(input, buffer, sizeof(buffer));
        if (n < 0) {
            if (errno == EINTR) continue;
            if (errno != EAGAIN) { perror("kmsg read"); result = 1; }
            break;
        }
        if (n == 0) break;
        for (ssize_t at = 0; at < n;) {
            ssize_t written = write(output, buffer + at, n - at);
            if (written < 0 && errno == EINTR) continue;
            if (written <= 0) { perror("kmsg write"); result = 1; goto done; }
            at += written;
        }
        total += n;
    }
done:
    close(input);
    if (output != STDOUT_FILENO && close(output) < 0) { perror("kmsg close"); result = 1; }
    return result;
}
