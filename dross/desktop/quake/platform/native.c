/*
 * What vkQuake needs of a C library that the native runtime doesn't give, for the native build (__dross__).
 *
 * - Files: the player's data comes as read-only Memory the launcher grants (main.rs registers each with oq_vfs_add under
 *   the data directory). Reads of those are served from the mapping here, with as many streams open at once as the
 *   engine wants: it opens the pak again for every file it reads from it. Every other stream is the runtime's. Writing
 *   (config.cfg, saves) fails as it would on a read-only disk.
 * - Directories and stat over the granted files, so the engine finds id1 and lists demos and maps.
 * - Semaphores, which sdl.c's SDL_sem is made of.
 * - Network, processes and users: there are none here. The engine runs with -noudp; these fail as on a machine without.
 * - Vulkan: the engine calls vk* functions directly, as against a loader. There's no loader: each is a jump through a
 *   pointer that vkCreateInstance fills in from Honeykrisp's vkGetInstanceProcAddr, which also hands out device functions.
 */
#undef fopen
#undef freopen
#undef fclose
#undef fread
#undef fseek
#undef fseeko
#undef ftell
#undef ftello
#undef fgetc
#undef getc
#undef fgets
#undef getline
#undef ungetc
#undef feof
#undef ferror
#undef clearerr
#undef fileno
#undef fscanf
#undef setvbuf

#include <dirent.h>
#include <errno.h>
#include <ifaddrs.h>
#include <netdb.h>
#include <pthread.h>
#include <pwd.h>
#include <semaphore.h>
#include <signal.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/select.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#define VK_NO_PROTOTYPES
#include <vulkan/vulkan.h>

/* ---- The granted files ---- */

#define ENTRIES 32
#define PATH_BYTES 256
struct entry {
	char path[PATH_BYTES];
	const unsigned char *data;
	size_t size;
};
static struct entry entries[ENTRIES];
static int entry_count;

/* `path` without repeated or trailing slashes, in `out`. Zero if it doesn't fit. */
static int normalize (const char *path, char *out)
{
	size_t n = 0;
	for (const char *p = path; *p; ++p)
	{
		if (*p == '/' && n && out[n - 1] == '/')
			continue;
		if (*p == '.' && n && out[n - 1] == '/' && (p[1] == '/' || !p[1]))
		{
			if (p[1])
				++p;
			continue;
		}
		if (n + 1 >= PATH_BYTES)
			return 0;
		out[n++] = *p;
	}
	while (n > 1 && out[n - 1] == '/')
		--n;
	out[n] = 0;
	return 1;
}

/* From main.rs, before the engine starts: the file at `path` is these bytes, for the life of the process. */
int oq_vfs_add (const char *path, const unsigned char *data, size_t size)
{
	if (entry_count == ENTRIES || !normalize (path, entries[entry_count].path))
		return -1;
	entries[entry_count].data = data;
	entries[entry_count].size = size;
	++entry_count;
	return 0;
}

static const struct entry *find (const char *path)
{
	char wanted[PATH_BYTES];
	if (!normalize (path, wanted))
		return NULL;
	for (int i = 0; i < entry_count; ++i)
		if (!strcmp (entries[i].path, wanted))
			return &entries[i];
	return NULL;
}

/* Whether some granted file is below `path`, which is then a directory. */
static int directory (const char *path)
{
	char wanted[PATH_BYTES];
	if (!normalize (path, wanted))
		return 0;
	size_t n = strlen (wanted);
	for (int i = 0; i < entry_count; ++i)
		if (!strncmp (entries[i].path, wanted, n) && (entries[i].path[n] == '/' || (n == 1 && wanted[0] == '/')))
			return 1;
	return 0;
}

/* ---- Streams over them ---- */

#define STREAMS 64
struct stream {
	const struct entry *file; /* null: free */
	size_t at;
	int pushed; /* ungetc's byte, or -1 */
	int eof;
};
static struct stream streams[STREAMS];
static pthread_mutex_t streams_lock = PTHREAD_MUTEX_INITIALIZER;

static struct stream *ours (FILE *f)
{
	struct stream *s = (struct stream *)(void *)f;
	return s >= streams && s < streams + STREAMS ? s : NULL;
}

FILE *oq_fopen (const char *path, const char *mode)
{
	const struct entry *file = find (path);
	if (!file)
	{
		if (directory (path) || (strchr (mode, 'w') || strchr (mode, 'a') || strchr (mode, '+')))
		{
			/* Nothing here is writable; a write would otherwise go to the runtime's absent `files`. */
			if (strchr (mode, 'r') && !strchr (mode, '+'))
				errno = EISDIR;
			else
				errno = EROFS;
			return NULL;
		}
		errno = ENOENT;
		return NULL;
	}
	if (strchr (mode, 'w') || strchr (mode, 'a') || strchr (mode, '+'))
	{
		errno = EROFS;
		return NULL;
	}
	pthread_mutex_lock (&streams_lock);
	for (int i = 0; i < STREAMS; ++i)
		if (!streams[i].file)
		{
			streams[i] = (struct stream){file, 0, -1, 0};
			pthread_mutex_unlock (&streams_lock);
			return (FILE *)(void *)&streams[i];
		}
	pthread_mutex_unlock (&streams_lock);
	errno = EMFILE;
	return NULL;
}

FILE *oq_freopen (const char *path, const char *mode, FILE *stream)
{
	(void)path;
	(void)mode;
	(void)stream;
	errno = ENOSYS;
	return NULL;
}

int oq_fclose (FILE *f)
{
	struct stream *s = ours (f);
	if (!s)
		return fclose (f);
	pthread_mutex_lock (&streams_lock);
	s->file = NULL;
	pthread_mutex_unlock (&streams_lock);
	return 0;
}

size_t oq_fread (void *out, size_t size, size_t count, FILE *f)
{
	struct stream *s = ours (f);
	if (!s)
		return fread (out, size, count, f);
	if (!size || !count)
		return 0;
	unsigned char *to = out;
	size_t wanted = size * count, got = 0;
	if (s->pushed >= 0 && wanted)
	{
		to[got++] = (unsigned char)s->pushed;
		s->pushed = -1;
	}
	size_t left = s->file->size - s->at;
	size_t n = wanted - got < left ? wanted - got : left;
	memcpy (to + got, s->file->data + s->at, n);
	s->at += n;
	got += n;
	if (got < wanted)
		s->eof = 1;
	return got / size;
}

static int seek (struct stream *s, long long offset, int whence)
{
	long long base = whence == SEEK_SET ? 0 : whence == SEEK_CUR ? (long long)s->at - (s->pushed >= 0) : (long long)s->file->size;
	if ((whence != SEEK_SET && whence != SEEK_CUR && whence != SEEK_END) || base + offset < 0)
	{
		errno = EINVAL;
		return -1;
	}
	s->at = (size_t)(base + offset) > s->file->size ? s->file->size : (size_t)(base + offset);
	s->pushed = -1;
	s->eof = 0;
	return 0;
}

int oq_fseek (FILE *f, long offset, int whence)
{
	struct stream *s = ours (f);
	return s ? seek (s, offset, whence) : fseek (f, offset, whence);
}

int oq_fseeko (FILE *f, off_t offset, int whence)
{
	struct stream *s = ours (f);
	return s ? seek (s, offset, whence) : fseeko (f, offset, whence);
}

long oq_ftell (FILE *f)
{
	struct stream *s = ours (f);
	return s ? (long)s->at - (s->pushed >= 0) : ftell (f);
}

off_t oq_ftello (FILE *f)
{
	struct stream *s = ours (f);
	return s ? (off_t)s->at - (s->pushed >= 0) : ftello (f);
}

int oq_fgetc (FILE *f)
{
	struct stream *s = ours (f);
	if (!s)
		return fgetc (f);
	if (s->pushed >= 0)
	{
		int c = s->pushed;
		s->pushed = -1;
		return c;
	}
	if (s->at >= s->file->size)
	{
		s->eof = 1;
		return EOF;
	}
	return s->file->data[s->at++];
}

char *oq_fgets (char *out, int size, FILE *f)
{
	if (size <= 0)
		return NULL;
	int n = 0;
	while (n < size - 1)
	{
		int c = oq_fgetc (f);
		if (c == EOF)
			break;
		out[n++] = (char)c;
		if (c == '\n')
			break;
	}
	if (!n)
		return NULL;
	out[n] = 0;
	return out;
}

ssize_t oq_getline (char **line, size_t *capacity, FILE *f)
{
	size_t n = 0;
	for (;;)
	{
		int c = oq_fgetc (f);
		if (c == EOF && !n)
			return -1;
		if (n + 2 > *capacity || !*line)
		{
			size_t grown = *capacity < 64 ? 128 : *capacity * 2;
			char *bigger = realloc (*line, grown);
			if (!bigger)
			{
				errno = ENOMEM;
				return -1;
			}
			*line = bigger;
			*capacity = grown;
		}
		if (c == EOF)
			break;
		(*line)[n++] = (char)c;
		if (c == '\n')
			break;
	}
	(*line)[n] = 0;
	return (ssize_t)n;
}

int oq_ungetc (int c, FILE *f)
{
	struct stream *s = ours (f);
	if (!s)
		return ungetc (c, f);
	if (c == EOF || s->pushed >= 0)
		return EOF;
	s->pushed = (unsigned char)c;
	s->eof = 0;
	return (unsigned char)c;
}

int oq_feof (FILE *f)
{
	struct stream *s = ours (f);
	return s ? s->eof : feof (f);
}

int oq_ferror (FILE *f)
{
	return ours (f) ? 0 : ferror (f);
}

void oq_clearerr (FILE *f)
{
	struct stream *s = ours (f);
	if (s)
		s->eof = 0;
	else
		clearerr (f);
}

/* Descriptors 100 and up stand for the granted streams, for fstat. */
#define STREAM_FD 100
int oq_fileno (FILE *f)
{
	struct stream *s = ours (f);
	if (s)
		return STREAM_FD + (int)(s - streams);
	if (f == stdin)
		return 0;
	if (f == stdout)
		return 1;
	if (f == stderr)
		return 2;
	errno = EBADF;
	return -1;
}

/* Only what reading a demo asks of a granted stream: one "%i" (cl_demo.c). Writable files, the other use, aren't here. */
int oq_fscanf (FILE *f, const char *format, ...)
{
	struct stream *s = ours (f);
	if (!s || strcmp (format, "%i"))
		return EOF;
	char digits[32];
	int c, n = 0;
	while ((c = oq_fgetc (f)) != EOF && (c == ' ' || c == '\t' || c == '\n' || c == '\r'))
		;
	while (c != EOF && n < (int)sizeof digits - 1 &&
		   ((c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F') || c == 'x' || c == 'X' ||
			((c == '-' || c == '+') && !n)))
	{
		digits[n++] = (char)c;
		c = oq_fgetc (f);
	}
	if (c != EOF)
		oq_ungetc (c, f);
	digits[n] = 0;
	if (!n)
		return c == EOF ? EOF : 0;
	char *end;
	long value = strtol (digits, &end, 0);
	if (end == digits)
		return 0;
	/* Give back what strtol didn't take, as fscanf would leave it unread. */
	seek (s, -(long long)strlen (end), SEEK_CUR);
	va_list ap;
	va_start (ap, format);
	*va_arg (ap, int *) = (int)value;
	va_end (ap);
	return 1;
}

int oq_setvbuf (FILE *f, char *buffer, int mode, size_t size)
{
	return ours (f) ? 0 : setvbuf (f, buffer, mode, size);
}

/* ---- Directories and file status ---- */

int stat (const char *path, struct stat *out)
{
	const struct entry *file = find (path);
	if (!file && !directory (path))
	{
		errno = ENOENT;
		return -1;
	}
	memset (out, 0, sizeof *out);
	out->st_mode = file ? S_IFREG | 0444 : S_IFDIR | 0555;
	out->st_nlink = 1;
	out->st_size = file ? (off_t)file->size : 0;
	out->st_ino = file ? (ino_t)(file - entries) + 1 : 0;
	out->st_blksize = 4096;
	return 0;
}

int fstat (int fd, struct stat *out)
{
	if (fd < STREAM_FD || fd >= STREAM_FD + STREAMS || !streams[fd - STREAM_FD].file)
	{
		errno = EBADF;
		return -1;
	}
	const struct entry *file = streams[fd - STREAM_FD].file;
	memset (out, 0, sizeof *out);
	out->st_mode = S_IFREG | 0444;
	out->st_nlink = 1;
	out->st_size = (off_t)file->size;
	out->st_ino = (ino_t)(file - entries) + 1;
	out->st_blksize = 4096;
	return 0;
}

struct __dirstream {
	int count, next;
	struct dirent names[ENTRIES];
};

DIR *opendir (const char *path)
{
	char base[PATH_BYTES];
	if (!normalize (path, base) || !directory (base))
	{
		errno = ENOENT;
		return NULL;
	}
	DIR *d = calloc (1, sizeof *d);
	if (!d)
		return NULL;
	size_t n = strlen (base);
	for (int i = 0; i < entry_count; ++i)
	{
		const char *rest = entries[i].path + n;
		if (strncmp (entries[i].path, base, n) || *rest != '/')
			continue;
		++rest;
		const char *slash = strchr (rest, '/');
		size_t length = slash ? (size_t)(slash - rest) : strlen (rest);
		int seen = 0;
		for (int j = 0; j < d->count; ++j)
			seen |= strlen (d->names[j].d_name) == length && !strncmp (d->names[j].d_name, rest, length);
		if (seen || length >= sizeof d->names[0].d_name)
			continue;
		struct dirent *e = &d->names[d->count++];
		memcpy (e->d_name, rest, length);
		e->d_name[length] = 0;
		e->d_type = slash ? DT_DIR : DT_REG;
		e->d_ino = (ino_t)i + 1;
		e->d_reclen = sizeof *e;
	}
	return d;
}

struct dirent *readdir (DIR *d)
{
	return d->next < d->count ? &d->names[d->next++] : NULL;
}

int closedir (DIR *d)
{
	free (d);
	return 0;
}

int mkdir (const char *path, mode_t mode)
{
	(void)mode;
	errno = directory (path) ? EEXIST : EROFS;
	return -1;
}

char *getcwd (char *out, size_t size)
{
	if (size < 2)
	{
		errno = ERANGE;
		return NULL;
	}
	strcpy (out, "/");
	return out;
}

ssize_t readlink (const char *path, char *out, size_t size)
{
	(void)path;
	(void)out;
	(void)size;
	errno = EINVAL;
	return -1;
}

int rename (const char *from, const char *to)
{
	(void)from;
	(void)to;
	errno = EROFS;
	return -1;
}

/* The console's input (sys_sdl_unix.c reads stdin for a dedicated server); there is none. */
ssize_t read (int fd, void *out, size_t count)
{
	(void)fd;
	(void)out;
	(void)count;
	return 0;
}

int close (int fd)
{
	(void)fd;
	errno = EBADF;
	return -1;
}

int ioctl (int fd, int request, ...)
{
	(void)fd;
	(void)request;
	errno = ENOTTY;
	return -1;
}

/* ---- Semaphores: the runtime has mutexes and conditions ---- */

struct semaphore {
	pthread_mutex_t lock;
	pthread_cond_t posted;
	unsigned value;
};
_Static_assert (sizeof (sem_t) >= sizeof (struct semaphore *), "sem_t holds a pointer");

static struct semaphore *semaphore (sem_t *s)
{
	struct semaphore *p;
	memcpy (&p, s, sizeof p);
	return p;
}

int sem_init (sem_t *s, int shared, unsigned value)
{
	(void)shared;
	struct semaphore *p = malloc (sizeof *p);
	if (!p)
	{
		errno = ENOMEM;
		return -1;
	}
	pthread_mutex_init (&p->lock, NULL);
	pthread_cond_init (&p->posted, NULL);
	p->value = value;
	memcpy (s, &p, sizeof p);
	return 0;
}

int sem_destroy (sem_t *s)
{
	struct semaphore *p = semaphore (s);
	pthread_cond_destroy (&p->posted);
	pthread_mutex_destroy (&p->lock);
	free (p);
	return 0;
}

int sem_post (sem_t *s)
{
	struct semaphore *p = semaphore (s);
	pthread_mutex_lock (&p->lock);
	++p->value;
	pthread_cond_signal (&p->posted);
	pthread_mutex_unlock (&p->lock);
	return 0;
}

int sem_wait (sem_t *s)
{
	struct semaphore *p = semaphore (s);
	pthread_mutex_lock (&p->lock);
	while (!p->value)
		pthread_cond_wait (&p->posted, &p->lock);
	--p->value;
	pthread_mutex_unlock (&p->lock);
	return 0;
}

int sem_trywait (sem_t *s)
{
	struct semaphore *p = semaphore (s);
	pthread_mutex_lock (&p->lock);
	int taken = p->value > 0;
	if (taken)
		--p->value;
	pthread_mutex_unlock (&p->lock);
	if (!taken)
		errno = EAGAIN;
	return taken ? 0 : -1;
}

/* What the runtime gives a thread that asks for no size (c-runtime/src/threads.rs). */
int pthread_attr_getstacksize (const pthread_attr_t *attr, size_t *size)
{
	*size = attr->stack ? attr->stack : (size_t)2 << 20;
	return 0;
}

/* ---- No network, processes or users ---- */

int socket (int domain, int type, int protocol)
{
	(void)domain;
	(void)type;
	(void)protocol;
	errno = EAFNOSUPPORT;
	return -1;
}
int bind (int fd, const struct sockaddr *address, socklen_t length)
{
	(void)fd;
	(void)address;
	(void)length;
	errno = EBADF;
	return -1;
}
int getsockname (int fd, struct sockaddr *address, socklen_t *length)
{
	(void)fd;
	(void)address;
	(void)length;
	errno = EBADF;
	return -1;
}
int setsockopt (int fd, int level, int name, const void *value, socklen_t length)
{
	(void)fd;
	(void)level;
	(void)name;
	(void)value;
	(void)length;
	errno = EBADF;
	return -1;
}
ssize_t recvfrom (int fd, void *out, size_t size, int flags, struct sockaddr *from, socklen_t *length)
{
	(void)fd;
	(void)out;
	(void)size;
	(void)flags;
	(void)from;
	(void)length;
	errno = EBADF;
	return -1;
}
ssize_t sendto (int fd, const void *data, size_t size, int flags, const struct sockaddr *to, socklen_t length)
{
	(void)fd;
	(void)data;
	(void)size;
	(void)flags;
	(void)to;
	(void)length;
	errno = EBADF;
	return -1;
}
int select (int count, fd_set *read, fd_set *write, fd_set *error, struct timeval *timeout)
{
	(void)count;
	(void)read;
	(void)write;
	(void)error;
	(void)timeout;
	errno = EBADF;
	return -1;
}
int getaddrinfo (const char *node, const char *service, const struct addrinfo *hints, struct addrinfo **out)
{
	(void)node;
	(void)service;
	(void)hints;
	*out = NULL;
	return EAI_FAIL;
}
void freeaddrinfo (struct addrinfo *list) { (void)list; }
struct hostent *gethostbyname (const char *name)
{
	(void)name;
	return NULL;
}
struct hostent *gethostbyaddr (const void *address, socklen_t length, int type)
{
	(void)address;
	(void)length;
	(void)type;
	return NULL;
}
int getifaddrs (struct ifaddrs **out)
{
	*out = NULL;
	errno = ENOSYS;
	return -1;
}
void freeifaddrs (struct ifaddrs *list) { (void)list; }

int gethostname (char *out, size_t size)
{
	if (size < 6)
	{
		errno = ENAMETOOLONG;
		return -1;
	}
	strcpy (out, "oscar");
	return 0;
}
int *__h_errno_location (void)
{
	static _Thread_local int error;
	return &error;
}
const char *hstrerror (int error)
{
	(void)error;
	return "no network";
}

pid_t fork (void)
{
	errno = ENOSYS;
	return -1;
}
int execvp (const char *file, char *const argv[])
{
	(void)file;
	(void)argv;
	errno = ENOSYS;
	return -1;
}
pid_t getppid (void) { return 1; }
uid_t getuid (void) { return 0; }
struct passwd *getpwuid (uid_t uid)
{
	(void)uid;
	return NULL;
}
int setenv (const char *name, const char *value, int overwrite)
{
	(void)name;
	(void)value;
	(void)overwrite;
	return 0;
}
int putenv (char *text)
{
	(void)text;
	return 0;
}
int raise (int signal)
{
	if (signal == SIGABRT)
		abort ();
	return 0;
}
double atof (const char *text)
{
	return strtod (text, NULL);
}
struct tm *gmtime (const time_t *t)
{
	static struct tm out;
	return gmtime_r (t, &out);
}

/* ---- Vulkan without a loader ---- */

extern PFN_vkVoidFunction dross_native_vkGetInstanceProcAddr (VkInstance instance, const char *name);

#define T(name) void *oscar_vk_##name;
#include "vulkan-functions.h"
T (vkEnumerateDeviceExtensionProperties)
#undef T
static const char *const VK_NAMES[] = {
#define T(name) #name,
#include "vulkan-functions.h"
	T (vkEnumerateDeviceExtensionProperties)
#undef T
};
static void **const VK_POINTERS[] = {
#define T(name) &oscar_vk_##name,
#include "vulkan-functions.h"
	T (vkEnumerateDeviceExtensionProperties)
#undef T
};
#define T(name)                                                                                                           \
	__asm__ (".pushsection .text\n.globl " #name "\n.type " #name ", @function\n" #name                                 \
			 ":\n\tadrp x16, :got:oscar_vk_" #name "\n\tldr x16, [x16, :got_lo12:oscar_vk_" #name "]\n\tldr x16, [x16]\n" \
			 "\tbr x16\n.size " #name ", .-" #name "\n.popsection\n");
#include "vulkan-functions.h"
#undef T

static void fill (VkInstance instance)
{
	for (unsigned i = 0; i < sizeof VK_NAMES / sizeof *VK_NAMES; ++i)
	{
		PFN_vkVoidFunction f = dross_native_vkGetInstanceProcAddr (instance, VK_NAMES[i]);
		if (f || instance)
			*VK_POINTERS[i] = (void *)f;
	}
}

VKAPI_ATTR VkResult VKAPI_CALL vkEnumerateInstanceExtensionProperties (const char *layer, uint32_t *count, VkExtensionProperties *out)
{
	PFN_vkEnumerateInstanceExtensionProperties f =
		(PFN_vkEnumerateInstanceExtensionProperties)dross_native_vkGetInstanceProcAddr (VK_NULL_HANDLE, "vkEnumerateInstanceExtensionProperties");
	return f ? f (layer, count, out) : VK_ERROR_INITIALIZATION_FAILED;
}

/* The device's extensions and VK_KHR_swapchain, which the engine requires: wsi.rs implements it, and takes it out of
 * the list again before Honeykrisp creates the device (oscar_quake_create_device). */
VKAPI_ATTR VkResult VKAPI_CALL vkEnumerateDeviceExtensionProperties (VkPhysicalDevice physical, const char *layer, uint32_t *count,
																   VkExtensionProperties *out)
{
	PFN_vkEnumerateDeviceExtensionProperties f = (PFN_vkEnumerateDeviceExtensionProperties)oscar_vk_vkEnumerateDeviceExtensionProperties;
	if (!f)
		return VK_ERROR_INITIALIZATION_FAILED;
	uint32_t real = 0;
	VkResult result = f (physical, layer, &real, NULL);
	if (result != VK_SUCCESS || layer)
		return result == VK_SUCCESS ? f (physical, layer, count, out) : result;
	VkExtensionProperties *all = calloc (real + 1, sizeof *all);
	if (!all)
		return VK_ERROR_OUT_OF_HOST_MEMORY;
	result = f (physical, NULL, &real, all);
	if (result != VK_SUCCESS)
	{
		free (all);
		return result;
	}
	uint32_t total = real;
	int present = 0;
	for (uint32_t i = 0; i < real; ++i)
		present |= !strcmp (all[i].extensionName, VK_KHR_SWAPCHAIN_EXTENSION_NAME);
	if (!present)
	{
		strcpy (all[total].extensionName, VK_KHR_SWAPCHAIN_EXTENSION_NAME);
		all[total++].specVersion = VK_KHR_SWAPCHAIN_SPEC_VERSION;
	}
	if (!out)
		*count = total;
	else
	{
		uint32_t n = *count < total ? *count : total;
		memcpy (out, all, n * sizeof *out);
		*count = n;
		result = n < total ? VK_INCOMPLETE : VK_SUCCESS;
	}
	free (all);
	return result;
}

VKAPI_ATTR VkResult VKAPI_CALL vkCreateInstance (const VkInstanceCreateInfo *info, const VkAllocationCallbacks *allocator, VkInstance *instance)
{
	PFN_vkCreateInstance f = (PFN_vkCreateInstance)dross_native_vkGetInstanceProcAddr (VK_NULL_HANDLE, "vkCreateInstance");
	if (!f)
		return VK_ERROR_INITIALIZATION_FAILED;
	VkResult result = f (info, allocator, instance);
	if (result == VK_SUCCESS)
		fill (*instance);
	return result;
}
