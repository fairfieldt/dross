/* Capability-only render descriptors; compiled through the shared GPU map. */
#include "native_agx.h"
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/ioctl.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <unistd.h>
#include <pwd.h>
#include <utime.h>
#include <xf86drm.h>

static int result(int status)
{
    if (status >= 0) return status;
    errno = -status;
    return -1;
}

static int token(const char *path)
{
    static const char prefix[] = "native-agx:";
    if (!path || strncmp(path, prefix, sizeof(prefix)-1)) return -ENOENT;
    const char *p = path + sizeof(prefix)-1;
    if (!*p) return -ENOENT;
    unsigned value = 0;
    for (; *p; ++p) {
        if (*p < '0' || *p > '9' || value > (INT_MAX - (unsigned)(*p-'0')) / 10)
            return -ENOENT;
        value = value * 10 + (unsigned)(*p-'0');
    }
    int status = dross_agx_fd_valid((int)value);
    return status < 0 ? status : (int)value;
}

int open(const char *path, int flags, ...)
{
    if ((flags & O_ACCMODE) != O_RDWR || flags & ~(O_ACCMODE | O_CLOEXEC | O_NOCTTY)) {
        errno = ENOTSUP; return -1;
    }
    int fd = token(path);
    return fd < 0 ? result(fd) : result(dross_agx_fd_open(fd));
}
int close(int fd) { return result(dross_agx_fd_close(fd)); }
int dup(int fd) { return result(dross_agx_fd_duplicate(fd, 0)); }
int fcntl(int fd, int command, ...)
{
    if (result(dross_agx_fd_valid(fd))) return -1;
    va_list ap; va_start(ap, command);
    int value = 0;
    if (command == F_DUPFD || command == F_DUPFD_CLOEXEC || command == F_SETFD || command == F_SETFL)
        value = va_arg(ap, int);
    va_end(ap);
    switch (command) {
    case F_DUPFD: case F_DUPFD_CLOEXEC: return result(dross_agx_fd_duplicate(fd, value));
    case F_GETFD: return FD_CLOEXEC;
    case F_GETFL: return O_RDWR;
    case F_SETFD: if (value == FD_CLOEXEC) return 0; break;
    case F_SETFL: if ((value & ~O_ACCMODE) == 0) return 0; break;
    default: errno = EINVAL; return -1;
    }
    errno = ENOTSUP; return -1;
}
int fstat(int fd, struct stat *out)
{
    uint64_t inode;
    if (!out) { errno = EFAULT; return -1; }
    if (result(dross_agx_identity_word(fd, 3, &inode))) return -1;
    memset(out, 0, sizeof(*out));
    out->st_mode = S_IFCHR | 0600;
    out->st_nlink = 1;
    out->st_ino = inode;
    out->st_rdev = makedev(0, inode);
    out->st_blksize = 4096;
    return 0;
}
int stat(const char *path, struct stat *out)
{
    int fd = token(path);
    return fd < 0 ? result(fd) : fstat(fd, out);
}
int access(const char *path, int mode)
{
    if (mode & ~7) { errno = EINVAL; return -1; }
    if (mode & X_OK) { errno = EACCES; return -1; }
    int fd = token(path);
    return fd < 0 ? result(fd) : 0;
}
off_t lseek(int fd, off_t offset, int whence)
{
    (void)offset; (void)whence;
    if (result(dross_agx_fd_valid(fd))) return -1;
    errno = ESPIPE; return -1;
}
int ioctl(int fd, int request, ...)
{
    va_list ap; va_start(ap, request); void *argument = va_arg(ap, void *); va_end(ap);
    return result(dross_agx_uapi_ioctl(fd, (uint32_t)request, argument));
}
void *mmap(void *hint, size_t bytes, int prot, int flags, int fd, off_t offset)
{
    (void)hint;
    void *address = MAP_FAILED;
    if (result(dross_agx_map(fd, offset, bytes, prot, flags, &address))) return MAP_FAILED;
    return address;
}
int munmap(void *address, size_t bytes) { return result(dross_agx_unmap((uintptr_t)address, bytes)); }

/* No ambient filesystem or auxiliary executable authority accompanies the GPU. */
int unlink(const char *path) { (void)path; errno = EACCES; return -1; }
FILE *fopen(const char *path, const char *mode) { (void)path; (void)mode; errno = EACCES; return NULL; }
DIR *opendir(const char *path) { (void)path; errno = EACCES; return NULL; }
int closedir(DIR *directory) { (void)directory; errno = EBADF; return -1; }

/* Mesa's shader cache is built for its get/put callbacks only (no cache directory),
 * so its file-cache code is linked but never runs. These fail if it ever does. */
FILE *fdopen(int fd, const char *mode) { (void)fd; (void)mode; errno = ENOSYS; return NULL; }
int ftruncate(int fd, off_t length) { (void)fd; (void)length; errno = ENOSYS; return -1; }
int mkdir(const char *path, mode_t mode) { (void)path; (void)mode; errno = EACCES; return -1; }
ssize_t read(int fd, void *buffer, size_t bytes) { (void)fd; (void)buffer; (void)bytes; errno = ENOSYS; return -1; }
ssize_t write(int fd, const void *buffer, size_t bytes) { (void)fd; (void)buffer; (void)bytes; errno = ENOSYS; return -1; }
int dirfd(DIR *directory) { (void)directory; errno = EBADF; return -1; }
int fileno(FILE *stream) { (void)stream; errno = EBADF; return -1; }
int flock(int fd, int operation) { (void)fd; (void)operation; errno = ENOSYS; return -1; }
int fstatat(int fd, const char *path, struct stat *out, int flags)
{ (void)fd; (void)path; (void)out; (void)flags; errno = ENOSYS; return -1; }
int getpwuid_r(uid_t uid, struct passwd *entry, char *buffer, size_t bytes, struct passwd **out)
{ (void)uid; (void)entry; (void)buffer; (void)bytes; *out = NULL; return ENOENT; }
uid_t getuid(void) { return 0; }
struct dirent *readdir(DIR *directory) { (void)directory; errno = EBADF; return NULL; }
int rename(const char *from, const char *to) { (void)from; (void)to; errno = EACCES; return -1; }
void rewind(FILE *stream) { (void)stream; }
void rewinddir(DIR *directory) { (void)directory; }
int rmdir(const char *path) { (void)path; errno = EACCES; return -1; }
int utime(const char *path, const struct utimbuf *times) { (void)path; (void)times; errno = EACCES; return -1; }

static char *render_name(int fd)
{
    if (result(dross_agx_fd_valid(fd))) return NULL;
    char name[48];
    int count = snprintf(name, sizeof(name), "native-agx:%d", fd);
    if (count < 0 || (size_t)count >= sizeof(name)) { errno = EOVERFLOW; return NULL; }
    return strdup(name);
}

void drmFreeDevice(drmDevicePtr *pointer)
{
    if (!pointer || !*pointer) return;
    drmDevicePtr device = *pointer;
    if (device->nodes) for (int i=0; i<DRM_NODE_MAX; ++i) free(device->nodes[i]);
    free(device->nodes);
    if (device->deviceinfo.platform) {
        if (device->deviceinfo.platform->compatible) {
            free(device->deviceinfo.platform->compatible[0]);
            free(device->deviceinfo.platform->compatible);
        }
        free(device->deviceinfo.platform);
    }
    free(device->businfo.platform);
    free(device); *pointer = NULL;
}
void drmFreeDevices(drmDevicePtr devices[], int count)
{
    if (!devices || count <= 0) return;
    for (int i=0; i<count; ++i) drmFreeDevice(&devices[i]);
}
int drmGetDevice2(int fd, uint32_t flags, drmDevicePtr *out)
{
    if (!out || flags) return -EINVAL;
    int status = dross_agx_fd_valid(fd);
    if (status < 0) return status;
    *out = NULL;
    drmDevicePtr device = calloc(1, sizeof(*device));
    if (!device) return -ENOMEM;
    device->bustype = DRM_BUS_PLATFORM;
    device->nodes = calloc(DRM_NODE_MAX, sizeof(char *));
    device->businfo.platform = calloc(1, sizeof(drmPlatformBusInfo));
    device->deviceinfo.platform = calloc(1, sizeof(drmPlatformDeviceInfo));
    if (!device->nodes || !device->businfo.platform || !device->deviceinfo.platform) goto memory;
    device->nodes[DRM_NODE_RENDER] = render_name(fd);
    device->deviceinfo.platform->compatible = calloc(2, sizeof(char *));
    if (!device->nodes[DRM_NODE_RENDER] || !device->deviceinfo.platform->compatible) goto memory;
    char compatible[257] = {0}; size_t length = 0;
    status = dross_agx_identity_text(fd, 3, (uint8_t *)compatible, 256, &length);
    if (status < 0 || length == 0 || length > 256) { drmFreeDevice(&device); return status < 0 ? status : -EPROTO; }
    device->deviceinfo.platform->compatible[0] = strdup(compatible);
    if (!device->deviceinfo.platform->compatible[0]) goto memory;
    memcpy(device->businfo.platform->fullname, compatible, length+1);
    device->available_nodes = 1 << DRM_NODE_RENDER;
    *out = device;
    return 0;
memory:
    drmFreeDevice(&device); return -ENOMEM;
}
int drmGetDevice(int fd, drmDevicePtr *out) { return drmGetDevice2(fd, 0, out); }
int drmGetDeviceFromDevId(dev_t identity, uint32_t flags, drmDevicePtr *out)
{
    if (!out || flags) return -EINVAL;
    *out = NULL;
    int fd = dross_agx_default_fd();
    if (fd < 0) return fd;
    struct stat current;
    if (fstat(fd, &current)) return -errno;
    /* A dev_t is a lookup key, never authority to discover another device. */
    if (identity != current.st_rdev) return -ENODEV;
    return drmGetDevice2(fd, 0, out);
}
int drmGetDevices2(uint32_t flags, drmDevicePtr devices[], int capacity)
{
    if (flags || capacity < 0 || (capacity > 0 && !devices)) return -EINVAL;
    int fd = dross_agx_default_fd();
    if (fd < 0) return fd;
    if (capacity == 0) return 1;
    int status = drmGetDevice2(fd, 0, &devices[0]);
    return status < 0 ? status : 1;
}
int drmGetDevices(drmDevicePtr devices[], int capacity) { return drmGetDevices2(0, devices, capacity); }
int drmGetNodeTypeFromFd(int fd)
{
    int status = dross_agx_fd_valid(fd);
    return status < 0 ? status : DRM_NODE_RENDER;
}
char *drmGetRenderDeviceNameFromFd(int fd) { return render_name(fd); }
char *drmGetDeviceNameFromFd2(int fd) { return render_name(fd); }
char *drmGetPrimaryDeviceNameFromFd(int fd)
{
    if (dross_agx_fd_valid(fd) < 0) errno = EBADF;
    else errno = ENOENT;
    return NULL;
}
