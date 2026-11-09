/* Private C ABI adapter for Mesa/libdrm's native Memory descriptors. */
#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <unistd.h>
extern int dross_mesa_fd_close(int);
extern int dross_mesa_fd_dup(int, int);
extern int dross_mesa_fd_info(int, uint64_t *, uint64_t *);
extern int dross_mesa_fd_truncate(int, int64_t);
extern int64_t dross_mesa_fd_seek(int, int64_t, int);
extern ssize_t dross_mesa_fd_transfer(int, void *, size_t, int64_t, int);
extern int dross_mesa_memfd(void);
int close(int fd) { return dross_mesa_fd_close(fd); }
int dup(int fd) { return dross_mesa_fd_dup(fd, 0); }
int fcntl(int fd, int command, ...) {
  va_list ap;
  va_start(ap, command);
  int arg = 0;
  if (command == F_DUPFD || command == F_DUPFD_CLOEXEC || command == F_SETFD ||
      command == F_SETFL)
    arg = va_arg(ap, int);
  va_end(ap);
  uint64_t inode, size;
  if (dross_mesa_fd_info(fd, &inode, &size))
    return -1;
  switch (command) {
  case F_DUPFD:
  case F_DUPFD_CLOEXEC:
    return dross_mesa_fd_dup(fd, arg);
  case F_GETFD:
    return FD_CLOEXEC;
  case F_GETFL:
    return O_RDWR;
  case F_SETFD:
    if (arg == FD_CLOEXEC)
      return 0;
    errno = ENOTSUP;
    return -1;
  case F_SETFL:
    if ((arg & ~O_ACCMODE) == 0)
      return 0;
    errno = ENOTSUP;
    return -1;
  default:
    errno = EINVAL;
    return -1;
  }
}
int open(const char *path, int flags, ...) {
  (void)flags;
  if (!strncmp(path, "native-gpu:", 11))
    return dross_mesa_fd_dup(atoi(path + 11), 0);
  errno = ENOENT;
  return -1;
}
int fstat(int fd, struct stat *out) {
  uint64_t inode, size;
  if (dross_mesa_fd_info(fd, &inode, &size))
    return -1;
  memset(out, 0, sizeof(*out));
  out->st_dev = 0xd055;
  out->st_ino = inode;
  out->st_size = size;
  out->st_mode = S_IFREG | 0600;
  out->st_nlink = 1;
  out->st_blksize = 4096;
  out->st_blocks = (size + 511) / 512;
  return 0;
}
int stat(const char *path, struct stat *out) {
  int fd = open(path, O_RDONLY);
  if (fd < 0)
    return -1;
  int r = fstat(fd, out);
  close(fd);
  return r;
}
int memfd_create(const char *name, unsigned flags) {
  (void)name;
  (void)flags;
  return dross_mesa_memfd();
}
int ftruncate(int fd, off_t size) { return dross_mesa_fd_truncate(fd, size); }
off_t lseek(int fd, off_t off, int whence) {
  return dross_mesa_fd_seek(fd, off, whence);
}
ssize_t pread(int fd, void *p, size_t n, off_t off) {
  if (off < 0) {
    errno = EINVAL;
    return -1;
  }
  return dross_mesa_fd_transfer(fd, p, n, off, 0);
}
ssize_t pwrite(int fd, const void *p, size_t n, off_t off) {
  if (off < 0) {
    errno = EINVAL;
    return -1;
  }
  return dross_mesa_fd_transfer(fd, (void *)p, n, off, 1);
}
ssize_t read(int fd, void *p, size_t n) {
  return dross_mesa_fd_transfer(fd, p, n, -1, 0);
}
ssize_t write(int fd, const void *p, size_t n) {
  return dross_mesa_fd_transfer(fd, (void *)p, n, -1, 1);
}

/* This renderer is delegated a GPU connection and Memory, no filesystem or
 * auxiliary executable directory. Optional dump/capture file operations fail
 * with a permission error rather than reaching an ambient Unix namespace. */
#include <dirent.h>
#include <stdio.h>
#include <sys/utsname.h>
#include <time.h>
int access(const char *path, int mode) {
  if ((mode & ~7) != 0) {
    errno = EINVAL;
    return -1;
  }
  int fd = open(path, O_RDWR);
  if (fd < 0) {
    errno = EACCES;
    return -1;
  }
  close(fd);
  if (mode & X_OK) {
    errno = EACCES;
    return -1;
  }
  return 0;
}
int mkdir(const char *path, mode_t mode) {
  (void)path;
  (void)mode;
  errno = EACCES;
  return -1;
}
int unlink(const char *path) {
  (void)path;
  errno = EACCES;
  return -1;
}
ssize_t readlink(const char *path, char *out, size_t size) {
  (void)path;
  (void)out;
  (void)size;
  errno = EACCES;
  return -1;
}
DIR *opendir(const char *path) {
  (void)path;
  errno = EACCES;
  return NULL;
}
int closedir(DIR *dir) {
  (void)dir;
  errno = EBADF;
  return -1;
}
int mkstemps(char *path, int suffix) {
  (void)path;
  (void)suffix;
  errno = EACCES;
  return -1;
}
FILE *fdopen(int fd, const char *mode) {
  (void)fd;
  (void)mode;
  errno = ENOTSUP;
  return NULL;
}
FILE *popen(const char *command, const char *mode) {
  (void)command;
  (void)mode;
  errno = EACCES;
  return NULL;
}
int pclose(FILE *file) {
  (void)file;
  errno = EBADF;
  return -1;
}
int uname(struct utsname *out) {
  (void)out;
  errno = ENOSYS;
  return -1;
}
void openlog(const char *identity, int flags, int facility) {
  (void)identity;
  (void)flags;
  (void)facility;
}
void syslog(int priority, const char *fmt, ...) {
  (void)priority;
  va_list ap;
  va_start(ap, fmt);
  vfprintf(stderr, fmt, ap);
  va_end(ap);
  fputc('\n', stderr);
}
char *fgets(char *out, int count, FILE *file) {
  if (count <= 0)
    return NULL;
  int n = 0;
  while (n < count - 1) {
    int ch = fgetc(file);
    if (ch == EOF)
      break;
    out[n++] = ch;
    if (ch == '\n')
      break;
  }
  if (n == 0)
    return NULL;
  out[n] = 0;
  return out;
}
ssize_t getline(char **line, size_t *capacity, FILE *file) {
  size_t n = 0;
  for (;;) {
    int ch = fgetc(file);
    if (ch == EOF) {
      if (!n)
        return -1;
      break;
    }
    if (n + 1 >= *capacity) {
      size_t size = *capacity ? *capacity * 2 : 128;
      char *p = realloc(*line, size);
      if (!p)
        return -1;
      *line = p;
      *capacity = size;
    }
    (*line)[n++] = ch;
    if (ch == '\n')
      break;
  }
  (*line)[n] = 0;
  return n;
}
