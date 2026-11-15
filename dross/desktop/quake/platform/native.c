/*
 * What vkQuake needs of a C library that the native runtime doesn't give, for the native build (__dross__).
 *
 * - Files: the player's data, saves and config.cfg are in the folder the launcher grants as `files` (folder:Quake),
 *   which the runtime's streams and Rust's std::fs reach. stat, directories, mkdir and rename go to std::fs through
 *   main.rs (oq_fs_*); the stream calls the runtime lacks are made of the ones it has.
 * - Semaphores, which sdl.c's SDL_sem is made of.
 * - Network, processes and users: there are none here. The engine runs with -noudp; these fail as on a machine without.
 * - Vulkan: the engine calls vk* functions directly, as against a loader. There's no loader: each is a jump through a
 *   pointer that vkCreateInstance fills in from the driver module's vkGetInstanceProcAddr (dross-native-vulkan), which also
 *   hands out device functions.
 */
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

/* ---- Files, by way of std::fs (main.rs) ---- */

/* Each returns 0 or an errno. kind: 1 a file, 2 a directory. */
extern int oq_fs_stat (const char *path, uint64_t *size, int *kind);
extern int oq_fs_list (const char *path, void *context, void (*emit) (void *context, const char *name, size_t length, int kind));
extern int oq_fs_mkdir (const char *path);
extern int oq_fs_rename (const char *from, const char *to);

static int failed (int error)
{
	errno = error;
	return -1;
}

int stat (const char *path, struct stat *out)
{
	uint64_t size = 0;
	int kind = 0, error = oq_fs_stat (path, &size, &kind);
	if (error)
		return failed (error);
	memset (out, 0, sizeof *out);
	out->st_mode = kind == 2 ? S_IFDIR | 0755 : S_IFREG | 0644;
	out->st_nlink = 1;
	out->st_size = (off_t)size;
	out->st_blksize = 4096;
	return 0;
}

/* Sys_SameFile's question can't be asked of a runtime stream; it answers "not the same". */
int fstat (int fd, struct stat *out)
{
	(void)fd;
	(void)out;
	return failed (EBADF);
}

int fileno (FILE *f)
{
	(void)f;
	return failed (EBADF);
}

int mkdir (const char *path, mode_t mode)
{
	(void)mode;
	int error = oq_fs_mkdir (path);
	return error ? failed (error) : 0;
}

int rename (const char *from, const char *to)
{
	int error = oq_fs_rename (from, to);
	return error ? failed (error) : 0;
}

struct __dirstream {
	int count, next, capacity;
	struct dirent *names;
};

static void listed (void *context, const char *name, size_t length, int kind)
{
	DIR *d = context;
	if (length >= sizeof d->names[0].d_name)
		return;
	if (d->count == d->capacity)
	{
		int grown = d->capacity ? d->capacity * 2 : 32;
		struct dirent *bigger = realloc (d->names, (size_t)grown * sizeof *bigger);
		if (!bigger)
			return;
		d->names = bigger;
		d->capacity = grown;
	}
	struct dirent *e = &d->names[d->count++];
	memset (e, 0, sizeof *e);
	memcpy (e->d_name, name, length);
	e->d_type = kind == 2 ? DT_DIR : DT_REG;
	e->d_ino = (ino_t)d->count;
	e->d_reclen = sizeof *e;
}

DIR *opendir (const char *path)
{
	DIR *d = calloc (1, sizeof *d);
	if (!d)
		return NULL;
	int error = oq_fs_list (path, d, listed);
	if (error)
	{
		free (d->names);
		free (d);
		errno = error;
		return NULL;
	}
	return d;
}

struct dirent *readdir (DIR *d)
{
	return d->next < d->count ? &d->names[d->next++] : NULL;
}

int closedir (DIR *d)
{
	free (d->names);
	free (d);
	return 0;
}

/* The folder's root is the engine's base directory. */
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
	return failed (EINVAL);
}

/* The stream calls the runtime doesn't have, made of fgetc and ungetc. */
char *fgets (char *out, int size, FILE *f)
{
	if (size <= 0)
		return NULL;
	int n = 0;
	while (n < size - 1)
	{
		int c = fgetc (f);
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

ssize_t getline (char **line, size_t *capacity, FILE *f)
{
	size_t n = 0;
	for (;;)
	{
		int c = fgetc (f);
		if (c == EOF && !n)
			return -1;
		if (!*line || n + 2 > *capacity)
		{
			size_t grown = *capacity < 64 ? 128 : *capacity * 2;
			char *bigger = realloc (*line, grown);
			if (!bigger)
				return failed (ENOMEM);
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

static int space (int c)
{
	return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\v' || c == '\f';
}

/* The formats the engine reads with: %i and %d, %s with an optional width and *, and whitespace (cl_demo.c's CD
 * track, menu.c's save headers). Anything else ends the scan as a mismatch. */
int fscanf (FILE *f, const char *format, ...)
{
	va_list ap;
	va_start (ap, format);
	int assigned = 0, c = 0, any = 0;
	for (const char *p = format; *p; ++p)
	{
		if (space ((unsigned char)*p))
		{
			while ((c = fgetc (f)) != EOF && space (c))
				;
			if (c != EOF)
				ungetc (c, f);
			continue;
		}
		if (*p != '%')
		{
			if ((c = fgetc (f)) != (unsigned char)*p)
			{
				if (c != EOF)
					ungetc (c, f);
				break;
			}
			continue;
		}
		int skip = *++p == '*';
		if (skip)
			++p;
		size_t width = 0;
		while (*p >= '0' && *p <= '9')
			width = width * 10 + (size_t)(*p++ - '0');
		while ((c = fgetc (f)) != EOF && space (c))
			;
		if (c == EOF)
		{
			va_end (ap);
			return assigned || any ? assigned : EOF;
		}
		any = 1;
		if (*p == 's')
		{
			char *out = skip ? NULL : va_arg (ap, char *);
			size_t n = 0;
			while (c != EOF && !space (c) && (!width || n < width))
			{
				if (out)
					out[n] = (char)c;
				++n;
				c = fgetc (f);
			}
			if (c != EOF)
				ungetc (c, f);
			if (out)
			{
				out[n] = 0;
				++assigned;
			}
		}
		else if (*p == 'i' || *p == 'd')
		{
			char digits[32];
			size_t n = 0;
			if (c == '-' || c == '+')
			{
				digits[n++] = (char)c;
				c = fgetc (f);
			}
			while (c != EOF && c >= '0' && c <= '9' && n < sizeof digits - 1)
			{
				digits[n++] = (char)c;
				c = fgetc (f);
			}
			if (c != EOF)
				ungetc (c, f);
			digits[n] = 0;
			if (!n || (n == 1 && (digits[0] == '-' || digits[0] == '+')))
				break;
			if (!skip)
			{
				*va_arg (ap, int *) = (int)strtol (digits, NULL, 10);
				++assigned;
			}
		}
		else
			break;
	}
	va_end (ap);
	return assigned;
}

FILE *freopen (const char *path, const char *mode, FILE *stream)
{
	(void)path;
	(void)mode;
	(void)stream;
	errno = ENOSYS;
	return NULL;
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
	return failed (EBADF);
}

int ioctl (int fd, int request, ...)
{
	(void)fd;
	(void)request;
	return failed (ENOTTY);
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
#if defined(__aarch64__)
#define T(name)                                                                                                           \
	__asm__ (".pushsection .text\n.globl " #name "\n.type " #name ", @function\n" #name                                 \
			 ":\n\tadrp x16, :got:oscar_vk_" #name "\n\tldr x16, [x16, :got_lo12:oscar_vk_" #name "]\n\tldr x16, [x16]\n" \
			 "\tbr x16\n.size " #name ", .-" #name "\n.popsection\n");
#elif defined(__x86_64__)
#define T(name)                                                                                                           \
	__asm__ (".pushsection .text\n.globl " #name "\n.type " #name ", @function\n" #name                                 \
			 ":\n\tjmp *oscar_vk_" #name "(%rip)\n.size " #name ", .-" #name "\n.popsection\n");
#else
#error Unsupported native Quake architecture
#endif
#include "vulkan-functions.h"
#undef T

/* Where the engine's frame time goes when a frame is slow: its waits for its own GPU work and its submissions, each
 * logged when it takes SLOW_CALL_MS or more (at most SLOW_CALL_LINES lines in all), to tell GPU-bound stalls from the
 * engine's own CPU work. */
#define SLOW_CALL_MS 20.0
#define SLOW_CALL_LINES 64
static PFN_vkWaitForFences real_wait_for_fences;
static PFN_vkQueueSubmit real_queue_submit;
static PFN_vkDeviceWaitIdle real_device_wait_idle;
static int slow_call_lines;

static double now_ms (void)
{
	struct timespec t;
	clock_gettime (CLOCK_MONOTONIC, &t);
	return t.tv_sec * 1e3 + t.tv_nsec / 1e6;
}

static void slow_call (const char *name, double started, uint32_t count)
{
	double ms = now_ms () - started;
	if (ms >= SLOW_CALL_MS && slow_call_lines < SLOW_CALL_LINES)
	{
		++slow_call_lines;
		printf ("oscar-quake: slow %s %.1f ms (%u)\n", name, ms, count);
	}
}

static VKAPI_ATTR VkResult VKAPI_CALL timed_wait_for_fences (VkDevice device, uint32_t count, const VkFence *fences, VkBool32 all, uint64_t timeout)
{
	double started = now_ms ();
	VkResult result = real_wait_for_fences (device, count, fences, all, timeout);
	slow_call ("vkWaitForFences", started, count);
	return result;
}

static VKAPI_ATTR VkResult VKAPI_CALL timed_queue_submit (VkQueue queue, uint32_t count, const VkSubmitInfo *submits, VkFence fence)
{
	double started = now_ms ();
	VkResult result = real_queue_submit (queue, count, submits, fence);
	slow_call ("vkQueueSubmit", started, count);
	return result;
}

static VKAPI_ATTR VkResult VKAPI_CALL timed_device_wait_idle (VkDevice device)
{
	double started = now_ms ();
	VkResult result = real_device_wait_idle (device);
	slow_call ("vkDeviceWaitIdle", started, 0);
	return result;
}

static void fill (VkInstance instance)
{
	for (unsigned i = 0; i < sizeof VK_NAMES / sizeof *VK_NAMES; ++i)
	{
		PFN_vkVoidFunction f = dross_native_vkGetInstanceProcAddr (instance, VK_NAMES[i]);
		if (f || instance)
			*VK_POINTERS[i] = (void *)f;
	}
	if (instance && oscar_vk_vkWaitForFences && oscar_vk_vkQueueSubmit && oscar_vk_vkDeviceWaitIdle)
	{
		real_wait_for_fences = (PFN_vkWaitForFences)oscar_vk_vkWaitForFences;
		real_queue_submit = (PFN_vkQueueSubmit)oscar_vk_vkQueueSubmit;
		real_device_wait_idle = (PFN_vkDeviceWaitIdle)oscar_vk_vkDeviceWaitIdle;
		oscar_vk_vkWaitForFences = (void *)timed_wait_for_fences;
		oscar_vk_vkQueueSubmit = (void *)timed_queue_submit;
		oscar_vk_vkDeviceWaitIdle = (void *)timed_device_wait_idle;
	}
}

VKAPI_ATTR VkResult VKAPI_CALL vkEnumerateInstanceExtensionProperties (const char *layer, uint32_t *count, VkExtensionProperties *out)
{
	PFN_vkEnumerateInstanceExtensionProperties f =
		(PFN_vkEnumerateInstanceExtensionProperties)dross_native_vkGetInstanceProcAddr (VK_NULL_HANDLE, "vkEnumerateInstanceExtensionProperties");
	return f ? f (layer, count, out) : VK_ERROR_INITIALIZATION_FAILED;
}

/* The device's extensions and VK_KHR_swapchain, which the engine requires: wsi.rs implements it, and takes it out of
 * the list again before the driver creates the device (oscar_quake_create_device). */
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
