/* The device-file functions Mesa's GL, Gallium and Zink archives name in a native
 * GL program. The program reaches its GPU only through Vulkan, in the driver
 * module it was granted (toolchain/driver-module), so it has no device files:
 * opening one fails, and mmap gives only anonymous memory. Compiled with
 * ../native-gpu/symbols.map, as Mesa's archives use those names. */
#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/utsname.h>
#include <unistd.h>

int open(const char *path, int flags, ...) { (void)path; (void)flags; errno = ENOENT; return -1; }
int close(int fd) { (void)fd; errno = EBADF; return -1; }
int dup(int fd) { (void)fd; errno = EBADF; return -1; }
int fcntl(int fd, int command, ...) { (void)fd; (void)command; errno = EBADF; return -1; }
int fstat(int fd, struct stat *out) { (void)fd; (void)out; errno = EBADF; return -1; }
int stat(const char *path, struct stat *out) { (void)path; (void)out; errno = ENOENT; return -1; }
int access(const char *path, int mode) { (void)path; (void)mode; errno = ENOENT; return -1; }
off_t lseek(int fd, off_t offset, int whence) { (void)fd; (void)offset; (void)whence; errno = EBADF; return -1; }
int ioctl(int fd, int request, ...) { (void)fd; (void)request; errno = EBADF; return -1; }
ssize_t pread(int fd, void *buffer, size_t bytes, off_t offset)
{ (void)fd; (void)buffer; (void)bytes; (void)offset; errno = EBADF; return -1; }
ssize_t pwrite(int fd, const void *buffer, size_t bytes, off_t offset)
{ (void)fd; (void)buffer; (void)bytes; (void)offset; errno = EBADF; return -1; }
int memfd_create(const char *name, unsigned flags) { (void)name; (void)flags; errno = ENOSYS; return -1; }
ssize_t readlink(const char *path, char *buffer, size_t bytes)
{ (void)path; (void)buffer; (void)bytes; errno = ENOENT; return -1; }

/* Anonymous private memory only: whole mappings, freed whole. */
void *mmap(void *hint, size_t bytes, int prot, int flags, int fd, off_t offset)
{
    (void)hint; (void)prot;
    if (fd != -1 || offset || !(flags & MAP_ANONYMOUS) || !(flags & MAP_PRIVATE) || !bytes) {
        errno = ENODEV;
        return MAP_FAILED;
    }
    size_t size = (bytes + 4095) & ~(size_t)4095;
    void *address = aligned_alloc(4096, size);
    if (!address) { errno = ENOMEM; return MAP_FAILED; }
    memset(address, 0, size);
    return address;
}
int munmap(void *address, size_t bytes) { (void)bytes; free(address); return 0; }

int uname(struct utsname *out)
{
    if (!out) { errno = EFAULT; return -1; }
    memset(out, 0, sizeof(*out));
    strcpy(out->sysname, "Dross");
#if defined(__aarch64__)
    strcpy(out->machine, "aarch64");
#elif defined(__x86_64__)
    strcpy(out->machine, "x86_64");
#elif defined(__riscv) && __riscv_xlen == 64
    strcpy(out->machine, "riscv64");
#else
#error "native GL: unknown architecture"
#endif
    return 0;
}
