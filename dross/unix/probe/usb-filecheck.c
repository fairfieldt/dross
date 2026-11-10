/* Test only inside a directory this invocation creates; never replace existing data. */
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    if (mkdir(argv[1], 0700) != 0) { perror("new test directory"); return 1; }
    int directory = open(argv[1], O_RDONLY | O_DIRECTORY | O_NOFOLLOW);
    int file = -1, result = 1;
    int temporary = 0, committed = 0;
    unsigned char expected[16384], actual[16384];
    for (size_t i = 0; i < sizeof(expected); i++) expected[i] = (unsigned char)(i * 37 + 11);
    if (directory < 0) { perror("test directory"); goto done; }
    file = openat(directory, "probe.tmp", O_RDWR | O_CREAT | O_EXCL | O_NOFOLLOW, 0600);
    if (file < 0) { perror("new test file"); goto done; }
    temporary = 1;
    size_t at = 0;
    while (at < sizeof(expected)) {
        ssize_t n = write(file, expected + at, sizeof(expected) - at);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) { perror("test write"); goto done; }
        at += n;
    }
    if (fsync(file) != 0) { perror("test fsync"); goto done; }
    if (close(file) != 0) { perror("test close"); file = -1; goto done; }
    file = -1;
    if (renameat(directory, "probe.tmp", directory, "probe.checked") != 0) { perror("test rename"); goto done; }
    temporary = 0; committed = 1;
    if (fsync(directory) != 0) { perror("test directory fsync"); goto done; }
    file = openat(directory, "probe.checked", O_RDONLY | O_NOFOLLOW);
    if (file < 0) { perror("test reopen"); goto done; }
    at = 0;
    while (at < sizeof(actual)) {
        ssize_t n = read(file, actual + at, sizeof(actual) - at);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) { perror("test read"); goto done; }
        at += n;
    }
    struct stat status;
    if (memcmp(actual, expected, sizeof(actual)) || fstat(file, &status) != 0 ||
        status.st_size != sizeof(actual) || (status.st_mode & 0777) != 0600) {
        fprintf(stderr, "test data or metadata mismatch\n"); goto done;
    }
    if (close(file) != 0) { perror("test close"); file = -1; goto done; }
    file = -1;
    if (unlinkat(directory, "probe.checked", 0) != 0) { perror("remove test file"); goto done; }
    committed = 0;
    if (fsync(directory) != 0) { perror("test removal fsync"); goto done; }
    result = 0;
done:
    if (file >= 0) close(file);
    if (directory >= 0) {
        if (temporary) unlinkat(directory, "probe.tmp", 0);
        if (committed) unlinkat(directory, "probe.checked", 0);
        close(directory);
    }
    if (rmdir(argv[1]) != 0) { perror("remove test directory"); result = 1; }
    if (!result) puts("usb-filecheck: 16384-byte write, readback, rename, fsync and removal PASS");
    return result;
}
