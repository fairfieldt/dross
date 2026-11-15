/* ufs-survey: prints the GPT of every UFS logical unit, as ufsd reads it (user/ufsd/src/gpt_survey.rs): each unit's
 * size and write protection, both GPT copies checked, every partition's extent, type and attributes, and the space no
 * partition covers. Root only; it reads nothing itself and nothing is written. Exit 0 when every unit was read, 1 when
 * some were not, 2 when ufsd could not use UFS or could not be reached. The messages: one request byte, then replies
 * of 'T' and text, ending with 'E' and ufsd's status as a little-endian 64-bit number (user/ufsd/src/phone.rs). */
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

int main(void) {
    int fd = open("/dev/storage-survey", O_RDWR);
    if (fd < 0) {
        fprintf(stderr, "ufs-survey: /dev/storage-survey: %s\n", strerror(errno));
        return 2;
    }
    unsigned char request = 0;
    if (write(fd, &request, 1) != 1) {
        fprintf(stderr, "ufs-survey: request: %s\n", strerror(errno));
        return 2;
    }
    static unsigned char reply[65536];
    for (;;) {
        ssize_t n = read(fd, reply, sizeof reply);
        if (n <= 0) {
            fprintf(stderr, "ufs-survey: ufsd went away before the end\n");
            return 2;
        }
        if (reply[0] == 'T') {
            fwrite(reply + 1, 1, (size_t)n - 1, stdout);
            continue;
        }
        if (reply[0] == 'E' && n == 9) {
            int64_t status = 0;
            for (int i = 0; i < 8; i++) status |= (int64_t)reply[1 + i] << (8 * i);
            fflush(stdout);
            return status == 0 ? 0 : status == 1 ? 1 : 2;
        }
        fprintf(stderr, "ufs-survey: a reply that isn't the survey's\n");
        return 2;
    }
}
