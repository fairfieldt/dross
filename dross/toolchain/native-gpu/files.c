/* Mesa's file functions in a native GPU program or driver module, which has no
 * filesystem of its own (native-agx, native-gl). Compiled with symbols.map, so
 * the names Mesa's archives use for its private namespace are the ones defined. */
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <pwd.h>
#include <stdio.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <unistd.h>
#include <utime.h>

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
/* Weak: the native C runtime defines rename (f1ad88aa4), and a program linking both keeps that one. */
__attribute__((weak)) int rename(const char *from, const char *to) { (void)from; (void)to; errno = EACCES; return -1; }
void rewind(FILE *stream) { (void)stream; }
void rewinddir(DIR *directory) { (void)directory; }
int rmdir(const char *path) { (void)path; errno = EACCES; return -1; }
int utime(const char *path, const struct utimbuf *times) { (void)path; (void)times; errno = EACCES; return -1; }

