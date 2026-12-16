/* The POSIX calls the game's Win32 layer (Source/StormMac/Win32Posix) makes and the native runtime lacks. Files are in
   the folder the launcher grants, through src/files.rs; memory is the runtime's native VM. There is no network, no
   other process and no signal here, and each call for one says so. */
#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <netdb.h>
#include <poll.h>
#include <pwd.h>
#include <signal.h>
#include <spawn.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/statfs.h>
#include <sys/sysinfo.h>
#include <sys/utsname.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#include "dross/native_vm.h"

/* src/files.rs. A negative answer is an errno. */
struct od_stat {
	uint64_t size;
	int64_t seconds;
	uint32_t nanoseconds;
	int32_t directory;
};
enum { OD_READ = 1, OD_WRITE = 2, OD_CREATE = 4, OD_EXCLUSIVE = 8, OD_TRUNCATE = 16, OD_APPEND = 32 };
extern int od_open (const char *path, int flags);
extern int od_close (int fd);
extern int od_dup (int fd);
extern int64_t od_read (int fd, void *out, size_t size);
extern int64_t od_read_at (int fd, void *out, size_t size, uint64_t offset);
extern int64_t od_write (int fd, const void *data, size_t size);
extern int64_t od_write_at (int fd, const void *data, size_t size, uint64_t offset);
extern int64_t od_seek (int fd, int64_t offset, int whence);
extern int od_truncate (int fd, uint64_t size);
extern int od_sync (int fd);
extern int od_fstat (int fd, struct od_stat *out);
extern int od_stat (const char *path, struct od_stat *out);
extern int od_mkdir (const char *path);
extern int od_rmdir (const char *path);
extern int od_unlink (const char *path);
extern int od_modified (int fd, int64_t seconds, uint32_t nanoseconds);
extern int od_space (uint64_t *total, uint64_t *available);
extern int od_list (const char *path, void *context, void (*emit) (void *context, const char *name, size_t length, int directory));

static int64_t result (int64_t value)
{
	if (value >= 0)
		return value;
	errno = (int)-value;
	return -1;
}

static int fail (int error)
{
	errno = error;
	return -1;
}

/* Files */

int open (const char *path, int flags, ...)
{
	int access = flags & O_ACCMODE;
	int wanted = access == O_RDONLY ? OD_READ : access == O_WRONLY ? OD_WRITE : OD_READ | OD_WRITE;
	if (flags & O_CREAT)
		wanted |= flags & O_EXCL ? OD_CREATE | OD_EXCLUSIVE : OD_CREATE;
	if (flags & O_TRUNC)
		wanted |= OD_TRUNCATE;
	if (flags & O_APPEND)
		wanted |= OD_APPEND;
	return (int)result (od_open (path, wanted));
}
int close (int fd) { return (int)result (od_close (fd)); }
int dup (int fd) { return (int)result (od_dup (fd)); }
ssize_t read (int fd, void *out, size_t size) { return result (od_read (fd, out, size)); }
ssize_t pread (int fd, void *out, size_t size, off_t offset) { return result (od_read_at (fd, out, size, (uint64_t)offset)); }
ssize_t write (int fd, const void *data, size_t size)
{
	if (fd == 1 || fd == 2)
		return (ssize_t)fwrite (data, 1, size, stderr);
	return result (od_write (fd, data, size));
}
ssize_t pwrite (int fd, const void *data, size_t size, off_t offset)
{
	return result (od_write_at (fd, data, size, (uint64_t)offset));
}
off_t lseek (int fd, off_t offset, int whence) { return result (od_seek (fd, offset, whence)); }
int ftruncate (int fd, off_t size) { return (int)result (od_truncate (fd, (uint64_t)size)); }
int fsync (int fd) { return (int)result (od_sync (fd)); }

static int fill (int error, const struct od_stat *from, struct stat *out)
{
	if (error < 0)
		return fail (-error);
	memset (out, 0, sizeof (*out));
	out->st_mode = from->directory ? S_IFDIR | 0755 : S_IFREG | 0644;
	out->st_nlink = 1;
	out->st_size = (off_t)from->size;
	out->st_blksize = 4096;
	out->st_blocks = (blkcnt_t)((from->size + 511) / 512);
	out->st_mtim.tv_sec = from->seconds;
	out->st_mtim.tv_nsec = from->nanoseconds;
	out->st_atim = out->st_ctim = out->st_mtim;
	return 0;
}
int stat (const char *path, struct stat *out)
{
	struct od_stat found;
	return fill (od_stat (path, &found), &found, out);
}
int lstat (const char *path, struct stat *out) { return stat (path, out); }
int fstat (int fd, struct stat *out)
{
	struct od_stat found;
	return fill (od_fstat (fd, &found), &found, out);
}
int access (const char *path, int mode)
{
	struct od_stat found;
	return (int)result (od_stat (path, &found));
}
int mkdir (const char *path, mode_t mode) { return (int)result (od_mkdir (path)); }
int rmdir (const char *path) { return (int)result (od_rmdir (path)); }
int unlink (const char *path) { return (int)result (od_unlink (path)); }
/* The folder's files have no modes of their own. */
int chmod (const char *path, mode_t mode) { return access (path, F_OK); }
int futimens (int fd, const struct timespec times[2])
{
	struct timespec now;
	if (times && times[1].tv_nsec == UTIME_OMIT)
		return 0;
	if (!times || times[1].tv_nsec == UTIME_NOW)
	{
		clock_gettime (CLOCK_REALTIME, &now);
		return (int)result (od_modified (fd, now.tv_sec, (uint32_t)now.tv_nsec));
	}
	return (int)result (od_modified (fd, times[1].tv_sec, (uint32_t)times[1].tv_nsec));
}
/* There are no links in the folder, so a path that's there is its own. */
ssize_t readlink (const char *path, char *out, size_t size) { return fail (EINVAL); }
char *realpath (const char *path, char *out)
{
	if (access (path, F_OK) != 0)
		return NULL;
	if (!out && !(out = malloc (PATH_MAX)))
		return NULL;
	if (strlen (path) >= PATH_MAX)
	{
		errno = ENAMETOOLONG;
		return NULL;
	}
	return strcpy (out, path);
}
/* The file service doesn't say how much room there is; a write to a full disk fails with ENOSPC. 8 GiB of 16. */
int statfs (const char *path, struct statfs *out)
{
	if (access (path, F_OK) != 0)
		return -1;
	uint64_t total, available;
	int status = od_space (&total, &available);
	if (status < 0)
		return fail (-status);
	memset (out, 0, sizeof (*out));
	out->f_bsize = out->f_frsize = 4096;
	out->f_blocks = total / 4096;
	out->f_bfree = out->f_bavail = available / 4096;
	out->f_namelen = NAME_MAX;
	return 0;
}

struct __dirstream {
	struct dirent *entries;
	size_t count, capacity, next;
	int failed;
};
static void listed (void *context, const char *name, size_t length, int directory)
{
	DIR *d = context;
	struct dirent *entry;
	if (d->failed || length >= sizeof (entry->d_name))
		return;
	if (d->count == d->capacity)
	{
		size_t capacity = d->capacity ? d->capacity * 2 : 32;
		struct dirent *grown = realloc (d->entries, capacity * sizeof (*grown));
		if (!grown)
		{
			d->failed = 1;
			return;
		}
		d->entries = grown;
		d->capacity = capacity;
	}
	entry = &d->entries[d->count++];
	memset (entry, 0, sizeof (*entry));
	entry->d_type = directory ? DT_DIR : DT_REG;
	memcpy (entry->d_name, name, length);
}
DIR *opendir (const char *path)
{
	DIR *d = calloc (1, sizeof (*d));
	int error;
	if (!d)
		return NULL;
	error = od_list (path, d, listed);
	if (error < 0 || d->failed)
	{
		closedir (d);
		errno = error < 0 ? -error : ENOMEM;
		return NULL;
	}
	return d;
}
struct dirent *readdir (DIR *d) { return d->next < d->count ? &d->entries[d->next++] : NULL; }
int closedir (DIR *d)
{
	free (d->entries);
	free (d);
	return 0;
}

/* Memory. A mapped file is a copy of it: the game only maps files to read them. */

static unsigned rights (int protection)
{
	return (protection & PROT_READ ? DROSS_VM_READ : 0) | (protection & PROT_WRITE ? DROSS_VM_READ | DROSS_VM_WRITE : 0);
}
static size_t pages (size_t length) { return (length + DROSS_VM_PAGE_SIZE - 1) & ~(size_t)(DROSS_VM_PAGE_SIZE - 1); }

void *mmap (void *at, size_t length, int protection, int flags, int fd, off_t offset)
{
	char *memory;
	int anonymous = (flags & MAP_ANON) != 0;
	length = pages (length);
	if (length == 0 || protection & PROT_EXEC || (!anonymous && flags & MAP_SHARED && protection & PROT_WRITE))
	{
		errno = length ? ENOTSUP : EINVAL;
		return MAP_FAILED;
	}
	if (flags & MAP_FIXED)
	{
		/* Only to give pages back: zeroes again, and no access until they're committed. */
		if (!anonymous || dross_vm_decommit (at, length) != 0 || (protection && dross_vm_commit (at, length, rights (protection)) != 0))
			return MAP_FAILED;
		return at;
	}
	memory = dross_vm_reserve (at, length);
	if (!memory)
		return MAP_FAILED;
	if (anonymous ? protection && dross_vm_commit (memory, length, rights (protection)) != 0
				  : dross_vm_commit (memory, length, DROSS_VM_READ | DROSS_VM_WRITE) != 0)
		goto failed;
	if (!anonymous)
	{
		size_t done = 0;
		while (done < length)
		{
			int64_t n = od_read_at (fd, memory + done, length - done, (uint64_t)offset + done);
			if (n < 0)
			{
				errno = (int)-n;
				goto failed;
			}
			if (n == 0)
				break;
			done += (size_t)n;
		}
		if (!(protection & PROT_WRITE) && dross_vm_protect (memory, length, DROSS_VM_READ) != 0)
			goto failed;
	}
	return memory;
failed:;
	int error = errno;
	dross_vm_release (memory, length);
	errno = error;
	return MAP_FAILED;
}
int munmap (void *at, size_t length) { return dross_vm_release (at, pages (length)); }
int mprotect (void *at, size_t length, int protection)
{
	if (protection & PROT_EXEC)
		return fail (ENOTSUP);
	return dross_vm_commit (at, pages (length), rights (protection));
}

/* The machine and its user */

static char *no_environment[] = {NULL};
char **environ = no_environment;
long timezone;
int daylight;
void tzset (void) {}
int gethostname (char *out, size_t size)
{
	if (size < sizeof ("dross"))
		return fail (ENAMETOOLONG);
	strcpy (out, "dross");
	return 0;
}
int uname (struct utsname *out)
{
	memset (out, 0, sizeof (*out));
	strcpy (out->sysname, "Dross");
	strcpy (out->nodename, "dross");
	strcpy (out->release, "1");
	return 0;
}
uid_t getuid (void) { return 0; }
struct passwd *getpwuid (uid_t uid) { return NULL; }
/* What the game needs to hear to use its ordinary caches; it caps what it's told at 4 GiB. */
int sysinfo (struct sysinfo *out)
{
	memset (out, 0, sizeof (*out));
	out->totalram = 1ul << 30;
	out->freeram = 512ul << 20;
	out->mem_unit = 1;
	return 0;
}
int (isalpha) (int c) { return (unsigned)(c | 32) - 'a' < 26; }
void _Exit (int status) { _exit (status); }

/* No other programs, libraries or signals */

void *dlopen (const char *name, int flags)
{
	static char self;
	return name ? NULL : &self;
}
int dlclose (void *library) { return 0; }
void *dlsym (void *restrict library, const char *restrict name) { return NULL; }
int backtrace (void **frames, int size) { return 0; }
char **backtrace_symbols (void *const *frames, int size) { return NULL; }
int posix_spawn_file_actions_init (posix_spawn_file_actions_t *actions) { return 0; }
int posix_spawn_file_actions_destroy (posix_spawn_file_actions_t *actions) { return 0; }
int posix_spawn_file_actions_addchdir_np (posix_spawn_file_actions_t *restrict actions, const char *restrict path) { return 0; }
int posix_spawnp (pid_t *restrict pid, const char *restrict file, const posix_spawn_file_actions_t *actions,
				  const posix_spawnattr_t *restrict attributes, char *const *restrict argv, char *const *restrict envp)
{
	return ENOSYS;
}
pid_t waitpid (pid_t pid, int *status, int options) { return fail (ECHILD); }
int sigemptyset (sigset_t *set)
{
	memset (set, 0, sizeof (*set));
	return 0;
}
int sigaction (int signal, const struct sigaction *restrict action, struct sigaction *restrict old) { return 0; }
int sigaltstack (const stack_t *restrict stack, stack_t *restrict old) { return 0; }
void (*signal (int number, void (*handler) (int))) (int) { return SIG_DFL; }
int raise (int number)
{
	fprintf (stderr, "oscar-diablo2: raise %d\n", number);
	abort ();
}

/* No network: single player keeps its client and server in the one process. */

int socket (int domain, int type, int protocol) { return fail (EAFNOSUPPORT); }
int accept (int fd, struct sockaddr *restrict address, socklen_t *restrict length) { return fail (EBADF); }
int bind (int fd, const struct sockaddr *address, socklen_t length) { return fail (EBADF); }
int connect (int fd, const struct sockaddr *address, socklen_t length) { return fail (EBADF); }
int listen (int fd, int backlog) { return fail (EBADF); }
int shutdown (int fd, int how) { return fail (EBADF); }
int getpeername (int fd, struct sockaddr *restrict address, socklen_t *restrict length) { return fail (EBADF); }
int getsockname (int fd, struct sockaddr *restrict address, socklen_t *restrict length) { return fail (EBADF); }
int getsockopt (int fd, int level, int name, void *restrict value, socklen_t *restrict length) { return fail (EBADF); }
int setsockopt (int fd, int level, int name, const void *value, socklen_t length) { return fail (EBADF); }
ssize_t recvmsg (int fd, struct msghdr *message, int flags) { return fail (EBADF); }
ssize_t send (int fd, const void *data, size_t size, int flags) { return fail (EBADF); }
ssize_t sendto (int fd, const void *data, size_t size, int flags, const struct sockaddr *to, socklen_t length) { return fail (EBADF); }
int poll (struct pollfd *files, nfds_t count, int timeout) { return fail (ENOSYS); }
int fcntl (int fd, int command, ...) { return fail (EBADF); }
int ioctl (int fd, int request, ...) { return fail (EBADF); }
int getaddrinfo (const char *restrict node, const char *restrict service, const struct addrinfo *restrict hints,
				 struct addrinfo **restrict out)
{
	return EAI_FAIL;
}
void freeaddrinfo (struct addrinfo *list) {}
in_addr_t inet_addr (const char *text)
{
	unsigned a, b, c, d;
	if (sscanf (text, "%u.%u.%u.%u", &a, &b, &c, &d) != 4 || (a | b | c | d) > 255)
		return INADDR_NONE;
	return htonl (a << 24 | b << 16 | c << 8 | d);
}

/* Experiment: log each array index out of its declared bounds once, and go on. */
struct oob_location { const char *file; unsigned line, column; };
struct oob_type { unsigned short kind, info; char name[]; };
struct oob_data { struct oob_location location; const struct oob_type *array, *index; };
static void oob_report (struct oob_data *data, unsigned long index)
{
	if (data->location.column == 0xffffffffu)
		return;
	unsigned column = data->location.column;
	data->location.column = 0xffffffffu;
	const char *file = data->location.file, *source = strstr (file, "Source/");
	fprintf (stderr, "oscar-diablo2: bounds: %s:%u:%u index %ld into %s\n", source ? source : file,
			 data->location.line, column, (long)index, data->array->name);
}
void __ubsan_handle_out_of_bounds (struct oob_data *data, unsigned long index) { oob_report (data, index); }
void __ubsan_handle_out_of_bounds_abort (struct oob_data *data, unsigned long index) { oob_report (data, index); }
