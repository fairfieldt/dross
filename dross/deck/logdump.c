/* SPDX-License-Identifier: MIT */
/* Drain the kernel log without waiting for future records. */
#include <errno.h>
#include <fcntl.h>
#include <unistd.h>
int main(void)
{
    int fd = open("/dev/kmsg", O_RDONLY | O_NONBLOCK);
    if (fd < 0) return 1;
    char bytes[8192];
    ssize_t n;
    while ((n = read(fd, bytes, sizeof(bytes))) > 0) {
        ssize_t at = 0;
        while (at < n) {
            ssize_t written = write(1, bytes + at, n - at);
            if (written <= 0) return 2;
            at += written;
        }
    }
    return n < 0 && errno != EAGAIN ? 3 : 0;
}
