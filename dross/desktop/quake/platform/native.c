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

static void wrap (VkInstance instance);

static void fill (VkInstance instance)
{
	for (unsigned i = 0; i < sizeof VK_NAMES / sizeof *VK_NAMES; ++i)
	{
		PFN_vkVoidFunction f = dross_native_vkGetInstanceProcAddr (instance, VK_NAMES[i]);
		if (f || instance)
			*VK_POINTERS[i] = (void *)f;
	}
	wrap (instance);
}

/* ---- Surviving a lost device ----
 *
 * The GPU's owner can restart or fault (apple-agxd on hallow). The driver's files for the instance then reach the new
 * owner, but everything of the old VkDevice fails: it is lost, and a new vkCreateDevice works. Here the engine's calls
 * are wrapped so that it gets through the frame in which that shows, and its objects are recorded so that the old
 * device's can all be released; the engine recreates its own at its next frame (gl_vidsdl.c, VID_RecreateDevice).
 *
 * - The calls that report a lost device (submits, waits, maps, allocations, query results, command buffer
 *   recording) set the lost flag on VK_ERROR_DEVICE_LOST, and on any other failure that a wait for idle confirms. From
 *   then on submits and waits do nothing and succeed, query results are not ready, and memory that can't be allocated
 *   or mapped stands in host memory, so that loading carries on until the engine recreates the device.
 * - Every object the engine creates on the device is recorded with its creation order; destroying one forgets it.
 *   Descriptor sets and command buffers go with their pools. oscar_vulkan_release_device destroys what is left of
 *   the old device's in reverse creation order (destroying is allowed on a lost device), unmapping memory first, then
 *   the device: the driver's mappings of a lost device's memory are released only so.
 *
 * Objects that wsi.rs makes for the swapchain are its own: it destroys them with the swapchain. */

enum
{
	OBJECT_MEMORY,
	OBJECT_BUFFER,
	OBJECT_BUFFER_VIEW,
	OBJECT_IMAGE,
	OBJECT_IMAGE_VIEW,
	OBJECT_SAMPLER,
	OBJECT_SHADER_MODULE,
	OBJECT_RENDER_PASS,
	OBJECT_FRAMEBUFFER,
	OBJECT_PIPELINE,
	OBJECT_PIPELINE_LAYOUT,
	OBJECT_DESCRIPTOR_SET_LAYOUT,
	OBJECT_DESCRIPTOR_POOL,
	OBJECT_QUERY_POOL,
	OBJECT_FENCE,
	OBJECT_SEMAPHORE,
	OBJECT_COMMAND_POOL,
};

typedef struct
{
	uint64_t handle; /* 0 is an empty slot, FORGOTTEN a removed one */
	uint64_t order;
	uint64_t size; /* memory: what was allocated */
	void	*host; /* memory: host memory standing in for a mapping, or for the whole allocation */
	uint8_t	 type;
	uint8_t	 mapped;   /* memory: the driver has it mapped */
	uint8_t	 stand_in; /* memory: not the driver's at all */
} object_t;

#define FORGOTTEN ((uint64_t)1)
/* Stand-in memory handles: never a driver's, whose handles are aligned pointers. */
#define STAND_IN_TAG ((uint64_t)5)

static struct
{
	pthread_mutex_t lock;
	object_t	   *slots;
	size_t			capacity, live, used; /* used counts forgotten slots too */
	uint64_t		order, stand_ins;
} objects = {.lock = PTHREAD_MUTEX_INITIALIZER};

static int device_lost;

#define REAL(T)                                                                                                         \
	T (vkAllocateMemory)                                                                                                \
	T (vkBeginCommandBuffer)                                                                                            \
	T (vkBindBufferMemory)                                                                                              \
	T (vkBindImageMemory)                                                                                               \
	T (vkCreateBuffer)                                                                                                  \
	T (vkCreateBufferView)                                                                                              \
	T (vkCreateCommandPool)                                                                                             \
	T (vkCreateComputePipelines)                                                                                        \
	T (vkCreateDescriptorPool)                                                                                          \
	T (vkCreateDescriptorSetLayout)                                                                                     \
	T (vkCreateFence)                                                                                                   \
	T (vkCreateFramebuffer)                                                                                             \
	T (vkCreateGraphicsPipelines)                                                                                       \
	T (vkCreateImage)                                                                                                   \
	T (vkCreateImageView)                                                                                               \
	T (vkCreatePipelineLayout)                                                                                          \
	T (vkCreateQueryPool)                                                                                               \
	T (vkCreateRenderPass)                                                                                              \
	T (vkCreateSampler)                                                                                                 \
	T (vkCreateSemaphore)                                                                                               \
	T (vkCreateShaderModule)                                                                                            \
	T (vkDestroyBuffer)                                                                                                 \
	T (vkDestroyFramebuffer)                                                                                            \
	T (vkDestroyImage)                                                                                                  \
	T (vkDestroyImageView)                                                                                              \
	T (vkDestroyPipeline)                                                                                               \
	T (vkDestroyRenderPass)                                                                                             \
	T (vkDestroySampler)                                                                                                \
	T (vkDestroySemaphore)                                                                                              \
	T (vkDestroyShaderModule)                                                                                           \
	T (vkDeviceWaitIdle)                                                                                                \
	T (vkEndCommandBuffer)                                                                                              \
	T (vkFlushMappedMemoryRanges)                                                                                       \
	T (vkFreeMemory)                                                                                                    \
	T (vkGetQueryPoolResults)                                                                                           \
	T (vkInvalidateMappedMemoryRanges)                                                                                  \
	T (vkMapMemory)                                                                                                     \
	T (vkQueueSubmit)                                                                                                   \
	T (vkResetFences)                                                                                                   \
	T (vkUnmapMemory)                                                                                                   \
	T (vkWaitForFences)
/* What the engine never destroys itself, and the device. */
#define EXTRA(T)                                                                                                        \
	T (vkDestroyBufferView)                                                                                             \
	T (vkDestroyCommandPool)                                                                                            \
	T (vkDestroyDescriptorPool)                                                                                         \
	T (vkDestroyDescriptorSetLayout)                                                                                    \
	T (vkDestroyDevice)                                                                                                 \
	T (vkDestroyFence)                                                                                                  \
	T (vkDestroyPipelineLayout)                                                                                         \
	T (vkDestroyQueryPool)

#define FIELD(name) PFN_##name name;
static struct
{
	REAL (FIELD)
} real;
static struct
{
	EXTRA (FIELD)
} extra;
#undef FIELD

int oscar_vulkan_device_lost (void)
{
	return __atomic_load_n (&device_lost, __ATOMIC_ACQUIRE);
}

void oscar_vulkan_note_lost (const char *call, int result)
{
	if (!__atomic_exchange_n (&device_lost, 1, __ATOMIC_ACQ_REL))
	{
		printf ("oscar-quake: GPU device lost (%s returned %d)\n", call, result);
		fflush (stdout);
	}
}

extern void oscar_quake_lock_queue (void);
extern void oscar_quake_unlock_queue (void);

/* A call failed: whether it is because the device is lost. VK_ERROR_DEVICE_LOST says so; the driver may answer other
 * calls on a lost device with any error, which a wait for idle then confirms. */
static int lost_by (VkDevice device, const char *call, VkResult result)
{
	if (oscar_vulkan_device_lost ())
		return 1;
	if (result != VK_ERROR_DEVICE_LOST && device && real.vkDeviceWaitIdle)
	{
		oscar_quake_lock_queue ();
		const VkResult idle = real.vkDeviceWaitIdle (device);
		oscar_quake_unlock_queue ();
		if (idle == VK_SUCCESS)
			return 0;
	}
	oscar_vulkan_note_lost (call, result);
	return 1;
}

static size_t slot_of (uint64_t handle, size_t capacity)
{
	uint64_t h = handle * 0x9E3779B97F4A7C15ull;
	return (size_t)(h ^ (h >> 29)) & (capacity - 1);
}

/* With objects.lock held. */
static object_t *find (uint8_t type, uint64_t handle)
{
	if (!objects.capacity)
		return NULL;
	for (size_t i = slot_of (handle, objects.capacity);; i = (i + 1) & (objects.capacity - 1))
	{
		object_t *o = &objects.slots[i];
		if (!o->handle)
			return NULL;
		if (o->handle == handle && o->type == type)
			return o;
	}
}

/* With objects.lock held. */
static int grow (void)
{
	if ((objects.used + 1) * 2 <= objects.capacity)
		return 1;
	size_t	  capacity = objects.capacity ? objects.capacity : 1024;
	while ((objects.live + 1) * 2 > capacity / 2)
		capacity *= 2;
	object_t *slots = calloc (capacity, sizeof *slots);
	if (!slots)
		return 0;
	for (size_t i = 0; i < objects.capacity; ++i)
	{
		const object_t *o = &objects.slots[i];
		if (o->handle && o->handle != FORGOTTEN)
		{
			size_t j = slot_of (o->handle, capacity);
			while (slots[j].handle)
				j = (j + 1) & (capacity - 1);
			slots[j] = *o;
		}
	}
	free (objects.slots);
	objects.slots = slots;
	objects.capacity = capacity;
	objects.used = objects.live;
	return 1;
}

static void record (uint8_t type, uint64_t handle, uint64_t size, int stand_in)
{
	if (!handle)
		return;
	pthread_mutex_lock (&objects.lock);
	if (!find (type, handle) && grow ())
	{
		size_t i = slot_of (handle, objects.capacity);
		while (objects.slots[i].handle && objects.slots[i].handle != FORGOTTEN)
			i = (i + 1) & (objects.capacity - 1);
		if (!objects.slots[i].handle)
			++objects.used;
		objects.slots[i] = (object_t){.handle = handle, .order = ++objects.order, .size = size, .type = type, .stand_in = (uint8_t)stand_in};
		++objects.live;
	}
	pthread_mutex_unlock (&objects.lock);
}

/* Forgets an object and returns what was known of it (a handle of 0 if nothing). */
static object_t forget (uint8_t type, uint64_t handle)
{
	object_t known = {0};
	if (!handle)
		return known;
	pthread_mutex_lock (&objects.lock);
	object_t *o = find (type, handle);
	if (o)
	{
		known = *o;
		*o = (object_t){.handle = FORGOTTEN};
		--objects.live;
	}
	pthread_mutex_unlock (&objects.lock);
	return known;
}

#define HANDLE(h) ((uint64_t)(uintptr_t)(h))

/* Creating and destroying the objects that have nothing else to them. */
#define OBJECT(Name, Info, Handle, TYPE)                                                                                                   \
	static VKAPI_ATTR VkResult VKAPI_CALL wrapped_vkCreate##Name (VkDevice device, const Info *info, const VkAllocationCallbacks *allocator, \
																 Handle *out)                                                               \
	{                                                                                                                                      \
		const VkResult result = real.vkCreate##Name (device, info, allocator, out);                                                        \
		if (result == VK_SUCCESS)                                                                                                          \
			record (TYPE, HANDLE (*out), 0, 0);                                                                                            \
		else                                                                                                                               \
			lost_by (device, "vkCreate" #Name, result);                                                                                    \
		return result;                                                                                                                     \
	}
#define DESTROYED(Name, Handle, TYPE)                                                                                                \
	static VKAPI_ATTR void VKAPI_CALL wrapped_vkDestroy##Name (VkDevice device, Handle handle, const VkAllocationCallbacks *allocator) \
	{                                                                                                                                \
		forget (TYPE, HANDLE (handle));                                                                                              \
		real.vkDestroy##Name (device, handle, allocator);                                                                            \
	}
OBJECT (Buffer, VkBufferCreateInfo, VkBuffer, OBJECT_BUFFER)
OBJECT (BufferView, VkBufferViewCreateInfo, VkBufferView, OBJECT_BUFFER_VIEW)
OBJECT (CommandPool, VkCommandPoolCreateInfo, VkCommandPool, OBJECT_COMMAND_POOL)
OBJECT (DescriptorPool, VkDescriptorPoolCreateInfo, VkDescriptorPool, OBJECT_DESCRIPTOR_POOL)
OBJECT (DescriptorSetLayout, VkDescriptorSetLayoutCreateInfo, VkDescriptorSetLayout, OBJECT_DESCRIPTOR_SET_LAYOUT)
OBJECT (Fence, VkFenceCreateInfo, VkFence, OBJECT_FENCE)
OBJECT (Framebuffer, VkFramebufferCreateInfo, VkFramebuffer, OBJECT_FRAMEBUFFER)
OBJECT (Image, VkImageCreateInfo, VkImage, OBJECT_IMAGE)
OBJECT (ImageView, VkImageViewCreateInfo, VkImageView, OBJECT_IMAGE_VIEW)
OBJECT (PipelineLayout, VkPipelineLayoutCreateInfo, VkPipelineLayout, OBJECT_PIPELINE_LAYOUT)
OBJECT (QueryPool, VkQueryPoolCreateInfo, VkQueryPool, OBJECT_QUERY_POOL)
OBJECT (RenderPass, VkRenderPassCreateInfo, VkRenderPass, OBJECT_RENDER_PASS)
OBJECT (Sampler, VkSamplerCreateInfo, VkSampler, OBJECT_SAMPLER)
OBJECT (Semaphore, VkSemaphoreCreateInfo, VkSemaphore, OBJECT_SEMAPHORE)
OBJECT (ShaderModule, VkShaderModuleCreateInfo, VkShaderModule, OBJECT_SHADER_MODULE)
DESTROYED (Buffer, VkBuffer, OBJECT_BUFFER)
DESTROYED (Framebuffer, VkFramebuffer, OBJECT_FRAMEBUFFER)
DESTROYED (Image, VkImage, OBJECT_IMAGE)
DESTROYED (ImageView, VkImageView, OBJECT_IMAGE_VIEW)
DESTROYED (Pipeline, VkPipeline, OBJECT_PIPELINE)
DESTROYED (RenderPass, VkRenderPass, OBJECT_RENDER_PASS)
DESTROYED (Sampler, VkSampler, OBJECT_SAMPLER)
DESTROYED (Semaphore, VkSemaphore, OBJECT_SEMAPHORE)
DESTROYED (ShaderModule, VkShaderModule, OBJECT_SHADER_MODULE)
#undef OBJECT
#undef DESTROYED

#define PIPELINES(Kind)                                                                                                           \
	static VKAPI_ATTR VkResult VKAPI_CALL wrapped_vkCreate##Kind##Pipelines (                                                     \
		VkDevice device, VkPipelineCache cache, uint32_t count, const Vk##Kind##PipelineCreateInfo *infos,                       \
		const VkAllocationCallbacks *allocator, VkPipeline *out)                                                                  \
	{                                                                                                                             \
		const VkResult result = real.vkCreate##Kind##Pipelines (device, cache, count, infos, allocator, out);                    \
		for (uint32_t i = 0; i < count; ++i)                                                                                      \
			record (OBJECT_PIPELINE, HANDLE (out[i]), 0, 0);                                                                      \
		if (result != VK_SUCCESS)                                                                                                 \
			lost_by (device, "vkCreate" #Kind "Pipelines", result);                                                               \
		return result;                                                                                                            \
	}
PIPELINES (Graphics)
PIPELINES (Compute)
#undef PIPELINES

/* Memory that the driver couldn't give or map once the device is lost: host memory, so that loading carries on. */
static VKAPI_ATTR VkResult VKAPI_CALL
wrapped_vkAllocateMemory (VkDevice device, const VkMemoryAllocateInfo *info, const VkAllocationCallbacks *allocator, VkDeviceMemory *out)
{
	VkResult result = oscar_vulkan_device_lost () ? VK_ERROR_DEVICE_LOST : real.vkAllocateMemory (device, info, allocator, out);
	if (result == VK_SUCCESS)
	{
		record (OBJECT_MEMORY, HANDLE (*out), info->allocationSize, 0);
		return result;
	}
	if (!lost_by (device, "vkAllocateMemory", result))
		return result;
	pthread_mutex_lock (&objects.lock);
	const uint64_t handle = (++objects.stand_ins << 4) | STAND_IN_TAG;
	pthread_mutex_unlock (&objects.lock);
	*out = (VkDeviceMemory)(uintptr_t)handle;
	record (OBJECT_MEMORY, handle, info->allocationSize, 1);
	return VK_SUCCESS;
}

static VKAPI_ATTR void VKAPI_CALL wrapped_vkFreeMemory (VkDevice device, VkDeviceMemory memory, const VkAllocationCallbacks *allocator)
{
	const object_t known = forget (OBJECT_MEMORY, HANDLE (memory));
	free (known.host);
	if (!known.stand_in)
		real.vkFreeMemory (device, memory, allocator);
}

static VKAPI_ATTR VkResult VKAPI_CALL
wrapped_vkMapMemory (VkDevice device, VkDeviceMemory memory, VkDeviceSize offset, VkDeviceSize size, VkMemoryMapFlags flags, void **out)
{
	pthread_mutex_lock (&objects.lock);
	object_t *o = find (OBJECT_MEMORY, HANDLE (memory));
	const int stand_in = o && (o->stand_in || o->host);
	pthread_mutex_unlock (&objects.lock);
	VkResult result = VK_ERROR_DEVICE_LOST;
	if (!stand_in && !oscar_vulkan_device_lost ())
	{
		result = real.vkMapMemory (device, memory, offset, size, flags, out);
		if (result == VK_SUCCESS || !lost_by (device, "vkMapMemory", result))
		{
			pthread_mutex_lock (&objects.lock);
			if (result == VK_SUCCESS && (o = find (OBJECT_MEMORY, HANDLE (memory))))
				o->mapped = 1;
			pthread_mutex_unlock (&objects.lock);
			return result;
		}
	}
	pthread_mutex_lock (&objects.lock);
	o = find (OBJECT_MEMORY, HANDLE (memory));
	if (o && !o->host)
		o->host = calloc (1, o->size ? o->size : 1);
	*out = o && o->host ? (char *)o->host + offset : NULL;
	pthread_mutex_unlock (&objects.lock);
	return *out ? VK_SUCCESS : result;
}

static VKAPI_ATTR void VKAPI_CALL wrapped_vkUnmapMemory (VkDevice device, VkDeviceMemory memory)
{
	pthread_mutex_lock (&objects.lock);
	object_t *o = find (OBJECT_MEMORY, HANDLE (memory));
	const int mapped = !o || o->mapped;
	if (o)
		o->mapped = 0;
	pthread_mutex_unlock (&objects.lock);
	if (mapped)
		real.vkUnmapMemory (device, memory);
}

static int stand_in_memory (VkDeviceMemory memory)
{
	return (HANDLE (memory) & 0xF) == STAND_IN_TAG;
}

static VKAPI_ATTR VkResult VKAPI_CALL wrapped_vkBindBufferMemory (VkDevice device, VkBuffer buffer, VkDeviceMemory memory, VkDeviceSize offset)
{
	if (stand_in_memory (memory))
		return VK_SUCCESS;
	const VkResult result = real.vkBindBufferMemory (device, buffer, memory, offset);
	return result != VK_SUCCESS && lost_by (device, "vkBindBufferMemory", result) ? VK_SUCCESS : result;
}

static VKAPI_ATTR VkResult VKAPI_CALL wrapped_vkBindImageMemory (VkDevice device, VkImage image, VkDeviceMemory memory, VkDeviceSize offset)
{
	if (stand_in_memory (memory))
		return VK_SUCCESS;
	const VkResult result = real.vkBindImageMemory (device, image, memory, offset);
	return result != VK_SUCCESS && lost_by (device, "vkBindImageMemory", result) ? VK_SUCCESS : result;
}

static VKAPI_ATTR VkResult VKAPI_CALL wrapped_vkFlushMappedMemoryRanges (VkDevice device, uint32_t count, const VkMappedMemoryRange *ranges)
{
	return oscar_vulkan_device_lost () ? VK_SUCCESS : real.vkFlushMappedMemoryRanges (device, count, ranges);
}

static VKAPI_ATTR VkResult VKAPI_CALL wrapped_vkInvalidateMappedMemoryRanges (VkDevice device, uint32_t count, const VkMappedMemoryRange *ranges)
{
	return oscar_vulkan_device_lost () ? VK_SUCCESS : real.vkInvalidateMappedMemoryRanges (device, count, ranges);
}

/* Once the device is lost nothing reaches it: submits do nothing, waits are over at once. */
static VKAPI_ATTR VkResult VKAPI_CALL wrapped_vkQueueSubmit (VkQueue queue, uint32_t count, const VkSubmitInfo *submits, VkFence fence)
{
	if (oscar_vulkan_device_lost ())
		return VK_SUCCESS;
	const VkResult result = real.vkQueueSubmit (queue, count, submits, fence);
	if (result != VK_SUCCESS)
		oscar_vulkan_note_lost ("vkQueueSubmit", result);
	return VK_SUCCESS;
}

static VKAPI_ATTR VkResult VKAPI_CALL
wrapped_vkWaitForFences (VkDevice device, uint32_t count, const VkFence *fences, VkBool32 all, uint64_t timeout)
{
	if (oscar_vulkan_device_lost ())
		return VK_SUCCESS;
	const VkResult result = real.vkWaitForFences (device, count, fences, all, timeout);
	if (result != VK_SUCCESS && result != VK_TIMEOUT)
	{
		oscar_vulkan_note_lost ("vkWaitForFences", result);
		return VK_SUCCESS;
	}
	return result;
}

static VKAPI_ATTR VkResult VKAPI_CALL wrapped_vkDeviceWaitIdle (VkDevice device)
{
	if (oscar_vulkan_device_lost ())
		return VK_SUCCESS;
	const VkResult result = real.vkDeviceWaitIdle (device);
	if (result != VK_SUCCESS)
		oscar_vulkan_note_lost ("vkDeviceWaitIdle", result);
	return VK_SUCCESS;
}

static VKAPI_ATTR VkResult VKAPI_CALL wrapped_vkResetFences (VkDevice device, uint32_t count, const VkFence *fences)
{
	if (oscar_vulkan_device_lost ())
		return VK_SUCCESS;
	const VkResult result = real.vkResetFences (device, count, fences);
	return result != VK_SUCCESS && lost_by (device, "vkResetFences", result) ? VK_SUCCESS : result;
}

static VKAPI_ATTR VkResult VKAPI_CALL wrapped_vkGetQueryPoolResults (
	VkDevice device, VkQueryPool pool, uint32_t first, uint32_t count, size_t size, void *data, VkDeviceSize stride, VkQueryResultFlags flags)
{
	if (oscar_vulkan_device_lost ())
		return VK_NOT_READY;
	const VkResult result = real.vkGetQueryPoolResults (device, pool, first, count, size, data, stride, flags);
	if (result == VK_ERROR_DEVICE_LOST)
	{
		oscar_vulkan_note_lost ("vkGetQueryPoolResults", result);
		return VK_NOT_READY;
	}
	return result;
}

/* Recording goes on in a lost device's command buffers, which are never submitted. */
static VKAPI_ATTR VkResult VKAPI_CALL wrapped_vkBeginCommandBuffer (VkCommandBuffer commands, const VkCommandBufferBeginInfo *info)
{
	const VkResult result = real.vkBeginCommandBuffer (commands, info);
	if (result != VK_SUCCESS && (oscar_vulkan_device_lost () || result == VK_ERROR_DEVICE_LOST))
	{
		oscar_vulkan_note_lost ("vkBeginCommandBuffer", result);
		return VK_SUCCESS;
	}
	return result;
}

static VKAPI_ATTR VkResult VKAPI_CALL wrapped_vkEndCommandBuffer (VkCommandBuffer commands)
{
	const VkResult result = real.vkEndCommandBuffer (commands);
	if (result != VK_SUCCESS && (oscar_vulkan_device_lost () || result == VK_ERROR_DEVICE_LOST))
	{
		oscar_vulkan_note_lost ("vkEndCommandBuffer", result);
		return VK_SUCCESS;
	}
	return result;
}

static int later_first (const void *a, const void *b)
{
	const uint64_t x = ((const object_t *)a)->order, y = ((const object_t *)b)->order;
	return x < y ? 1 : x > y ? -1 : 0;
}

/* Destroys every object of the device that is left, newest first, then the device; the device is no longer lost.
 * Returns how many objects that was. The engine has stopped using the device, and destroyed what it could itself. */
unsigned oscar_vulkan_release_device (void *handle)
{
	VkDevice device = (VkDevice)handle;
	const int lost = oscar_vulkan_device_lost ();
	if (!lost && real.vkDeviceWaitIdle)
		real.vkDeviceWaitIdle (device);

	pthread_mutex_lock (&objects.lock);
	object_t *slots = objects.slots;
	size_t	  capacity = objects.capacity, count = 0;
	objects.slots = NULL;
	objects.capacity = objects.live = objects.used = 0;
	pthread_mutex_unlock (&objects.lock);
	for (size_t i = 0; i < capacity; ++i)
		if (slots[i].handle && slots[i].handle != FORGOTTEN)
			slots[count++] = slots[i];
	qsort (slots, count, sizeof *slots, later_first);

	for (size_t i = 0; i < count; ++i)
	{
		const object_t *o = &slots[i];
		const uint64_t	h = o->handle;
		switch (o->type)
		{
		case OBJECT_MEMORY:
			free (o->host);
			if (o->stand_in)
				break;
			if (o->mapped)
				real.vkUnmapMemory (device, (VkDeviceMemory)(uintptr_t)h);
			real.vkFreeMemory (device, (VkDeviceMemory)(uintptr_t)h, NULL);
			break;
#define DESTROY(TYPE, table, Name, Handle)                     \
	case TYPE:                                                 \
		table.vkDestroy##Name (device, (Handle)(uintptr_t)h, NULL); \
		break;
			DESTROY (OBJECT_BUFFER, real, Buffer, VkBuffer)
			DESTROY (OBJECT_BUFFER_VIEW, extra, BufferView, VkBufferView)
			DESTROY (OBJECT_IMAGE, real, Image, VkImage)
			DESTROY (OBJECT_IMAGE_VIEW, real, ImageView, VkImageView)
			DESTROY (OBJECT_SAMPLER, real, Sampler, VkSampler)
			DESTROY (OBJECT_SHADER_MODULE, real, ShaderModule, VkShaderModule)
			DESTROY (OBJECT_RENDER_PASS, real, RenderPass, VkRenderPass)
			DESTROY (OBJECT_FRAMEBUFFER, real, Framebuffer, VkFramebuffer)
			DESTROY (OBJECT_PIPELINE, real, Pipeline, VkPipeline)
			DESTROY (OBJECT_PIPELINE_LAYOUT, extra, PipelineLayout, VkPipelineLayout)
			DESTROY (OBJECT_DESCRIPTOR_SET_LAYOUT, extra, DescriptorSetLayout, VkDescriptorSetLayout)
			DESTROY (OBJECT_DESCRIPTOR_POOL, extra, DescriptorPool, VkDescriptorPool)
			DESTROY (OBJECT_QUERY_POOL, extra, QueryPool, VkQueryPool)
			DESTROY (OBJECT_FENCE, extra, Fence, VkFence)
			DESTROY (OBJECT_SEMAPHORE, real, Semaphore, VkSemaphore)
			DESTROY (OBJECT_COMMAND_POOL, extra, CommandPool, VkCommandPool)
#undef DESTROY
		}
	}
	free (slots);
	/* A lost device is kept, not destroyed: destroying it closes its file, and native-agx can't confirm that a file
	 * whose GPU owner is gone has retired its work, so it parks the closing thread for good (FILE_CUSTODY_RETAINED,
	 * toolchain/native-agx/src/ffi.rs). Its objects and their mappings are released above; what stays is the driver's
	 * own device state. */
	if (lost)
		printf ("oscar-quake: kept the lost GPU device; its objects are released\n");
	else
		extra.vkDestroyDevice (device, NULL);
	__atomic_store_n (&device_lost, 0, __ATOMIC_RELEASE);
	return (unsigned)count;
}

static void wrap (VkInstance instance)
{
#define WRAP(name)                               \
	real.name = (PFN_##name)oscar_vk_##name;     \
	if (real.name)                               \
		oscar_vk_##name = (void *)wrapped_##name;
	REAL (WRAP)
#undef WRAP
#define LOAD(name) extra.name = (PFN_##name)dross_native_vkGetInstanceProcAddr (instance, #name);
	EXTRA (LOAD)
#undef LOAD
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
