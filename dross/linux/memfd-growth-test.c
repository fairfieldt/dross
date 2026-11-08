/* Growing a shared memfd must preserve aliases without retaining copied prefixes. */
#define _GNU_SOURCE
#include <fcntl.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/sysinfo.h>
#include <unistd.h>

int main(void) {
    enum { PAGE = 4096, COUNT = 512 };
    unsigned char *tails[COUNT];
    struct sysinfo before, after;
    struct stat st;
    int fd = memfd_create("shared-growth", 0), aliases = 0;
    if (fd < 0 || sysinfo(&before)) return 1;
    for (int i = 0; i < COUNT; ++i) {
        if (ftruncate(fd, (i + 1) * PAGE)) return 2;
        tails[i] = mmap(0, PAGE, PROT_READ | PROT_WRITE, MAP_SHARED, fd, i * PAGE);
        if (tails[i] == MAP_FAILED) return 3;
        tails[i][PAGE - 1] = (unsigned char)i;
        unsigned char *first = mmap(0, PAGE, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
        if (first == MAP_FAILED) return 4;
        tails[0][0] = (unsigned char)i;
        if (first[0] != (unsigned char)i) ++aliases;
        first[1] = (unsigned char)(i ^ 0x5a);
        if (tails[0][1] != (unsigned char)(i ^ 0x5a)) ++aliases;
        if (munmap(first, PAGE)) return 5;
    }
    if (fstat(fd, &st) || st.st_size != COUNT * PAGE || sysinfo(&after)) return 6;
    int contents = 0;
    for (int i = 0; i < COUNT; ++i) {
        if (tails[i][PAGE - 1] != (unsigned char)i) ++contents;
        if (munmap(tails[i], PAGE)) return 7;
    }
    printf("memfd-growth: pages=%d bytes=%lld alias-errors=%d content-errors=%d free-before=%llu free-after=%llu\n",
           COUNT, (long long)st.st_size, aliases, contents,
           (unsigned long long)before.freeram * before.mem_unit,
           (unsigned long long)after.freeram * after.mem_unit);
    if (close(fd) || aliases || contents) return 8;
    puts("memfd-growth: all checks passed");
    return 0;
}
