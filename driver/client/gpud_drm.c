// SPDX-License-Identifier: MIT
/*
 * libgpud_drm.so: puts gpud behind an unmodified Mesa RADV and libdrm. Loaded with LD_PRELOAD, it
 *
 * - connects to every gpud and answers libdrm's device enumeration with one AMD device per GPU, whose render node is
 *   a file standing for that connection (opened as /proc/self/fd/N), out of which RADV mmap()s host-visible buffers.
 *   On dross the connections are the channels named `gpu` in the bootstrap message (see connect_dross), and each host
 *   buffer comes with a Memory handle of its own, which mmap maps. On Linux they are gpud's Unix sockets, one
 *   /run/gpud/ADDRESS.sock per GPU in PCI order, and the render node is the client's buffer file (a memfd) from gpud;
 * - intercepts ioctl() on that file and implements the DRM and AMDGPU ioctls RADV uses (version, caps, GEM close,
 *   syncobjs, and AMDGPU info, GEM create/mmap/VA/metadata/op, context, CS, fence waits, VM, fence-to-handle), with
 *   buffer objects, address spaces and submission in gpud and syncobjs and contexts here.
 *
 * Everything a DRM file holds in the kernel (buffers, syncobjs, contexts) is per device here too. Every other fd and
 * call goes to the real libc and libdrm. On Linux, GPUD_SOCKET (paths separated by ':') overrides the sockets.
 * GPUD_DRM_DEBUG=1 logs each ioctl.
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <glob.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

#include <drm/amdgpu_drm.h>
#include <drm/drm.h>
#include <drm/radeon_drm.h>

#include "gpud_proto.h"
#include "gpud_diagnostics.h"
#ifdef DROSS_NATIVE_CLIENT
/* Explicit process-local adapter; these descriptors name native Memory only. */
extern int dross_mesa_memory_fd(uint32_t);
extern void *dross_mesa_map_memory(uint32_t, void *, size_t, int, int, off_t);
extern void *dross_mesa_real_mmap(void *, size_t, int, int, int, off_t);
#endif

/* ---- libdrm's device description (xf86drm.h, stable ABI) ---- */
#define DRM_NODE_PRIMARY 0
#define DRM_NODE_CONTROL 1
#define DRM_NODE_RENDER 2
#define DRM_NODE_MAX 3
#define DRM_BUS_PCI 0
typedef struct {
	uint16_t domain;
	uint8_t bus, dev, func;
} drmPciBusInfo;
typedef struct {
	uint16_t vendor_id, device_id, subvendor_id, subdevice_id;
	uint8_t revision_id;
} drmPciDeviceInfo;
typedef struct _drmDevice {
	char **nodes;
	int available_nodes;
	int bustype;
	union {
		drmPciBusInfo *pci;
		void *other;
	} businfo;
	union {
		drmPciDeviceInfo *pci;
		void *other;
	} deviceinfo;
} drmDevice, *drmDevicePtr;

/* Our drmDevice and everything it points to, in one allocation. */
struct gpud_device {
	drmDevice dev;
	char *nodes[DRM_NODE_MAX];
	drmPciBusInfo bus;
	drmPciDeviceInfo info;
	char path[64];
	uint32_t magic;
};
#define GPUD_DEVICE_MAGIC 0x67707564

struct bo;
struct syncobj;

/* One GPU: its gpud connection and what a DRM file would hold in the kernel. */
struct gdev {
	int sock;
	uint32_t chan;		   /* on dross: the channel to gpud, instead of the socket */
	pthread_mutex_t conn_lock; /* one request at a time */
	uint32_t *radeon_window;   /* Cedar: commands and relocations for gpud to copy */
	pthread_mutex_t radeon_cs_lock;
	int bo_fd;
	dev_t bo_dev;
	ino_t bo_ino;
	struct gpud_hello_rep hello;
	char bo_path[64];
	struct bo *bos;
	uint32_t nbos;
	pthread_mutex_t bo_lock;
	struct syncobj *syncobjs;
	uint32_t nsyncobjs;
	pthread_mutex_t sync_lock;
	pthread_cond_t sync_cond;
	uint32_t next_ctx;
};
#define GPUD_MAX_DEVICES 8
static struct gdev devs[GPUD_MAX_DEVICES];
static int ndevs;

static bool debug;
static struct gpud_success_counter submit_success, wait_success;
static int64_t now_ns(void);

/* A module queries these after its contexts have drained. Counts describe real
 * successful GPUD_SUBMIT / GPUD_WAIT replies, not GL calls or queued work. */
void dross_mesa_gpud_successful_work(uint64_t out[6])
{
    gpud_success_snapshot(&submit_success,out);
    gpud_success_snapshot(&wait_success,out+3);
}

/* ioctl's request type: unsigned long in glibc, int in musl (dross runs Alpine's musl builds of Mesa). */
#ifdef __GLIBC__
typedef unsigned long ioctl_req;
#else
typedef int ioctl_req;
#endif

static int (*real_ioctl)(int, ioctl_req, ...);
#ifdef DROSS_NATIVE_CLIENT
static uint32_t explicit_channel;
static int native_unhandled_ioctl(int fd, ioctl_req request, ...) { (void)fd; (void)request; errno=ENOTTY; return -1; }
static void *native_next(const char *name) {
    if (!strcmp(name,"mmap")) return (void *)dross_mesa_real_mmap;
    if (!strcmp(name,"ioctl")) return (void *)native_unhandled_ioctl;
    return NULL;
}
#define dlsym(ignored,name) native_next(name)
#endif

#define LOG(...) do { if (debug) fprintf(stderr, "gpud_drm: " __VA_ARGS__); } while (0)

/* ---- dross's native calls (dross/abi): the same from a Linux program as from a native one ---- */
#define NATIVE_CLOCK 5
#define NATIVE_HANDLE_CLOSE 6
#define NATIVE_MEM_CREATE 8
#define NATIVE_CHANNEL_WRITE 14
#define NATIVE_CHANNEL_READ 15
#define NATIVE_HANDLE_FD 32
#define NATIVE_SUPERVISOR_BORROW 168
#define UNIX_IMPORT_FD 1
#define NATIVE_VM_MEMORY 36
#define NATIVE_MSG_HANDLES 64

/* 0 and *value, or the kernel's nonzero status. */
static int64_t native_call6(uint64_t nr, uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3, uint64_t a4, uint64_t a5,
			    uint64_t *value)
{
#if defined(__x86_64__)
	register uint64_t r2 __asm__("rdx") = a2;
	register uint64_t r3 __asm__("r10") = a3;
	register uint64_t r4 __asm__("r8") = a4;
	register uint64_t r5 __asm__("r9") = a5;
	int64_t status = nr | 0x40000000;
	__asm__ volatile("syscall" : "+a"(status), "+r"(r2) : "D"(a0), "S"(a1), "r"(r3), "r"(r4), "r"(r5) : "rcx", "r11", "memory");
	*value = r2;
	return status;
#elif defined(__riscv) && __riscv_xlen == 64
	register uint64_t r0 __asm__("a0") = a0;
	register uint64_t r1 __asm__("a1") = a1;
	register uint64_t r2 __asm__("a2") = a2;
	register uint64_t r3 __asm__("a3") = a3;
	register uint64_t r4 __asm__("a4") = a4;
	register uint64_t r5 __asm__("a5") = a5;
	register uint64_t r7 __asm__("a7") = nr | 0x40000000;
	__asm__ volatile("ecall" : "+r"(r0), "+r"(r1) : "r"(r2), "r"(r3), "r"(r4), "r"(r5), "r"(r7) : "memory");
	*value = r1;
	return (int64_t)r0;
#elif defined(__aarch64__)
	register uint64_t r0 __asm__("x0") = a0;
	register uint64_t r1 __asm__("x1") = a1;
	register uint64_t r2 __asm__("x2") = a2;
	register uint64_t r3 __asm__("x3") = a3;
	register uint64_t r4 __asm__("x4") = a4;
	register uint64_t r5 __asm__("x5") = a5;
	register uint64_t r8 __asm__("x8") = nr | 0x40000000;
	__asm__ volatile("svc #0" : "+r"(r0), "+r"(r1) : "r"(r2), "r"(r3), "r"(r4), "r"(r5), "r"(r8) : "memory");
	*value = r1;
	return (int64_t)r0;
#else
	(void)nr; (void)a0; (void)a1; (void)a2; (void)a3; (void)a4; (void)a5;
	*value = 0;
	return -1;
#endif
}

static int native_call(uint64_t nr, uint64_t a, uint64_t b, uint64_t *value)
{
	return native_call6(nr, a, b, 0, 0, 0, 0, value) == 0 ? 0 : -EINVAL;
}

static void native_close(uint32_t handle)
{
	uint64_t ignored;

	if (handle)
		native_call(NATIVE_HANDLE_CLOSE, handle, 0, &ignored);
}

static bool on_dross(void)
{
	#ifdef DROSS_NATIVE_CLIENT
    return true;
#else
    return getenv("DROSS_BOOTSTRAP") != NULL;
#endif
}

/* A Linux fd for a Memory handle, which stays the caller's; -1 if it can't have one. */
static int memory_fd(uint32_t memory)
{
	uint64_t fd;

	#ifdef DROSS_NATIVE_CLIENT
    return dross_mesa_memory_fd(memory);
#else
    int64_t status = native_call6(NATIVE_SUPERVISOR_BORROW, UNIX_IMPORT_FD, memory, 0, 0, 0, 0, &fd);
    if (status == -1) /* BadSyscall, before any request was sent. */
        status = native_call(NATIVE_HANDLE_FD, memory, 0, &fd);
    return status ? -1 : (int)fd;
#endif
}

/* ---- the connection: a Unix socket to gpud on Linux, a channel of the client's own on dross ---- */

/* How long a reply may take on a channel before the device is given up on. gpud bounds each of its own waits. */
#define REPLY_NS (30ull * 1000000000ull)

/* One request and its reply. att_in (an fd, or on dross a handle, which goes to gpud whatever happens) or -1;
 * *att_out gets what the reply carries, or -1. */
static int rpc_att(struct gdev *g, long att_in, uint32_t op, const void *req, uint32_t req_len, const void *req2,
		   uint32_t req2_len, void *rep, uint32_t rep_len, long *att_out)
{
	char buf[GPUD_MAX_MSG];
	struct gpud_req *h = (struct gpud_req *)buf;
	struct gpud_rep *rh = (struct gpud_rep *)buf;
	ssize_t n;
    struct gpud_success_counter *success = op == GPUD_SUBMIT ? &submit_success : op == GPUD_WAIT ? &wait_success : NULL;
    int64_t started = success ? now_ns() : 0;

	if (att_out)
		*att_out = -1;
	if (sizeof(*h) + req_len + req2_len > sizeof(buf)) {
		if (g->chan && att_in >= 0)
			native_close((uint32_t)att_in);
		return -E2BIG;
	}
	h->op = op;
	h->len = req_len + req2_len;
	memcpy(buf + sizeof(*h), req, req_len);
	if (req2_len)
		memcpy(buf + sizeof(*h) + req_len, req2, req2_len);
	pthread_mutex_lock(&g->conn_lock);
	if (g->chan) {
		uint32_t handles[NATIVE_MSG_HANDLES], in = (uint32_t)att_in;
		uint64_t now, got;

		if (native_call6(NATIVE_CHANNEL_WRITE, g->chan, (uintptr_t)buf, sizeof(*h) + h->len, (uintptr_t)&in,
				 att_in >= 0, 0, &got)) {
			if (att_in >= 0)
				native_close((uint32_t)att_in);
			/* gpud has gone (it stopped or restarted): this connection is over. */
			fprintf(stderr, "gpud_drm: gpud took no request %u\n", op);
			native_close(g->chan);
			g->chan = 0;
			pthread_mutex_unlock(&g->conn_lock);
			return -EIO;
		}
		native_call(NATIVE_CLOCK, 0, 0, &now);
		if (native_call6(NATIVE_CHANNEL_READ, g->chan, (uintptr_t)buf, sizeof(buf), (uintptr_t)handles,
				 NATIVE_MSG_HANDLES, now + REPLY_NS, &got)) {
			/* A late reply would answer the next request: this connection is over. */
			fprintf(stderr, "gpud_drm: no reply from gpud to op %u\n", op);
			native_close(g->chan);
			g->chan = 0;
			pthread_mutex_unlock(&g->conn_lock);
			return -EIO;
		}
		pthread_mutex_unlock(&g->conn_lock);
		n = (ssize_t)(got & 0xffffffff);
		for (uint32_t i = 0; i < got >> 32; i++) {
			if (i == 0 && att_out)
				*att_out = handles[0];
			else
				native_close(handles[i]);
		}
	} else {
#ifdef DROSS_NATIVE_CLIENT
        pthread_mutex_unlock(&g->conn_lock);
        return -EIO;
#else
		char cbuf[CMSG_SPACE(sizeof(int))];
		struct iovec iov = { buf, sizeof(*h) + h->len };
		struct msghdr msg = { .msg_iov = &iov, .msg_iovlen = 1, .msg_control = cbuf, .msg_controllen = 0 };

		if (att_in >= 0) {
			int fd_in = (int)att_in;
			struct cmsghdr *c;

			memset(cbuf, 0, sizeof(cbuf));
			msg.msg_controllen = sizeof(cbuf);
			c = CMSG_FIRSTHDR(&msg);
			c->cmsg_level = SOL_SOCKET;
			c->cmsg_type = SCM_RIGHTS;
			c->cmsg_len = CMSG_LEN(sizeof(int));
			memcpy(CMSG_DATA(c), &fd_in, sizeof(int));
		}
		if (g->sock < 0 || sendmsg(g->sock, &msg, MSG_NOSIGNAL) < 0) {
			pthread_mutex_unlock(&g->conn_lock);
			return -EIO;
		}
		iov.iov_len = sizeof(buf);
		msg.msg_controllen = sizeof(cbuf);
		n = recvmsg(g->sock, &msg, MSG_CMSG_CLOEXEC);
		pthread_mutex_unlock(&g->conn_lock);
		if (n >= (ssize_t)sizeof(*rh)) {
			struct cmsghdr *c = CMSG_FIRSTHDR(&msg);

			if (c && c->cmsg_type == SCM_RIGHTS) {
				if (att_out)
					*att_out = *(int *)CMSG_DATA(c);
				else
					close(*(int *)CMSG_DATA(c));
			}
		}
#endif
	}
	if (n < (ssize_t)sizeof(*rh))
		return -EIO;
    if (success) {
        bool complete = rh->len <= (uint64_t)n-sizeof(*rh) && (!rep || rh->len >= rep_len);
        int64_t elapsed = now_ns()-started;
        gpud_record_success(success,rh->status,complete,elapsed > 0 ? (uint64_t)elapsed : 0);
    }
	if (rh->status == 0 && rep)
		memcpy(rep, buf + sizeof(*rh), rh->len < rep_len ? rh->len : rep_len);
	return rh->status;
}

static int rpc(struct gdev *g, uint32_t op, const void *req, uint32_t req_len, const void *req2, uint32_t req2_len,
               void *rep, uint32_t rep_len, long *att_out)
{
	return rpc_att(g, -1, op, req, req_len, req2, req2_len, rep, rep_len, att_out);
}

static pthread_once_t connect_once = PTHREAD_ONCE_INIT;

#define CEDAR_DEVICE_ID 0x68f9
static bool radeon_device(const struct gdev *g) {
#ifdef DROSS_NATIVE_CLIENT
    (void)g; return false; /* This native adapter targets RADV, not r600. */
#else
    return g->hello.device_id == CEDAR_DEVICE_ID;
#endif
}

/* After the connection: HELLO, and the file Mesa takes for the render node. att is what HELLO sent: the buffer
 * file (Linux), Cedar's command window (dross), or nothing. */
static bool hello(struct gdev *g, const char *name)
{
	struct stat st;
	long att = -1;
	int fd;
	int status;

	pthread_mutex_init(&g->bo_lock, NULL);
	pthread_mutex_init(&g->sync_lock, NULL);
	pthread_cond_init(&g->sync_cond, NULL);
	g->next_ctx = 1;
	status = rpc_att(g, -1, GPUD_HELLO, NULL, 0, NULL, 0, &g->hello, sizeof(g->hello), &att);
	if (status || g->hello.version != GPUD_PROTO_VERSION || (!g->chan && att < 0)) {
		fprintf(stderr, "gpud_drm: gpud handshake failed on %s: status %d, version %u\n", name, status,
			g->hello.version);
		if (att >= 0 && g->chan)
			native_close((uint32_t)att);
		else if (att >= 0)
			close((int)att);
		return false;
	}
	if (g->chan) {
		/* Buffers come as Memory handles of their own. The render node is a page standing for the device, or
		 * Cedar's command window. */
		uint64_t memory = (uint64_t)att;

		if (att < 0 && native_call(NATIVE_MEM_CREATE, 4096, 0, &memory)) {
			fprintf(stderr, "gpud_drm: no memory for %s's render node\n", name);
			return false;
		}
		fd = memory_fd((uint32_t)memory);
		native_close((uint32_t)memory);
		if (fd < 0) {
			fprintf(stderr, "gpud_drm: no render node for %s\n", name);
			return false;
		}
	} else {
		fd = (int)att;
	}
	/* Out of the way of the application's own low fds. */
	g->bo_fd = fcntl(fd, F_DUPFD_CLOEXEC, 1000);
	close(fd);
	fstat(g->bo_fd, &st);
	g->bo_dev = st.st_dev;
	g->bo_ino = st.st_ino;
	#ifdef DROSS_NATIVE_CLIENT
    snprintf(g->bo_path, sizeof(g->bo_path), "native-gpu:%d", g->bo_fd);
#else
    snprintf(g->bo_path, sizeof(g->bo_path), "/proc/self/fd/%d", g->bo_fd);
#endif
	if (radeon_device(g)) {
		/* The window every command stream goes through. */
		static void *(*real_mmap)(void *, size_t, int, int, int, off_t);
		size_t window = g->hello.bo_file_size;

		if (!real_mmap)
			real_mmap = dlsym(RTLD_NEXT, "mmap");
		pthread_mutex_init(&g->radeon_cs_lock, NULL);
		g->radeon_window = real_mmap(NULL, window, PROT_READ | PROT_WRITE, MAP_SHARED, g->bo_fd, 0);
		if (g->radeon_window == MAP_FAILED) {
			fprintf(stderr, "gpud_drm: command window: %s\n", strerror(errno));
			return false;
		}
	}
	LOG("connected to %s: VMID %u, render node %s\n", name, g->hello.vmid, g->bo_path);
	return true;
}

static bool connect_socket(struct gdev *g, const char *path)
{
	struct sockaddr_un addr = { .sun_family = AF_UNIX };

	snprintf(addr.sun_path, sizeof(addr.sun_path), "%s", path);
	pthread_mutex_init(&g->conn_lock, NULL);
	g->sock = socket(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0);
	if (g->sock < 0 || connect(g->sock, (struct sockaddr *)&addr, sizeof(addr)) < 0) {
		fprintf(stderr, "gpud_drm: can't connect to gpud at %s: %s\n", path, strerror(errno));
	} else if (hello(g, path)) {
		return true;
	}
	if (g->sock >= 0)
		close(g->sock);
	g->sock = -1;
	return false;
}

static bool connect_channel(struct gdev *g, uint32_t channel)
{
	char name[32];

	snprintf(name, sizeof(name), "channel %u", channel);
	pthread_mutex_init(&g->conn_lock, NULL);
	g->sock = -1;
	g->chan = channel;
	if (hello(g, name))
		return true;
	native_close(g->chan);
	g->chan = 0;
	return false;
}

/* Each handle named `gpu` in a bootstrap message, as text lines (`@NAME` names the next handle), in order. */
static void connect_bootstrap(const char *text, size_t len, const uint32_t *handles, uint32_t count)
{
	uint32_t next = 0;

	for (size_t at = 0; at < len;) {
		const char *line = text + at, *nl = memchr(line, '\n', len - at);
		size_t n = nl ? (size_t)(nl - line) : len - at;

		if (n > 0 && line[0] == '@' && next < count) {
			uint32_t h = handles[next++];

			if (n == 4 && !memcmp(line, "@gpu", 4) && ndevs < GPUD_MAX_DEVICES && connect_channel(&devs[ndevs], h))
				ndevs++;
			else if (!(n == 4 && !memcmp(line, "@gpu", 4)))
				native_close(h);
		}
		at += n + 1;
	}
	while (next < count)
		native_close(handles[next++]);
}

/* On dross: the channels named `gpu` in the bootstrap message. GPUD_CHANNEL=bootstrap reads that message here, for
 * programs that don't read it themselves; otherwise the program has, and DROSS_HANDLES lists what it got. */
static void connect_dross(void)
{
	const char *mode = getenv("GPUD_CHANNEL");

	if (mode && !strcmp(mode, "bootstrap")) {
		static char text[GPUD_MAX_MSG];
		uint32_t handles[NATIVE_MSG_HANDLES];
		uint64_t got;

		if (native_call6(NATIVE_CHANNEL_READ, 1, (uintptr_t)text, sizeof(text), (uintptr_t)handles,
				 NATIVE_MSG_HANDLES, 0, &got)) {
			fprintf(stderr, "gpud_drm: no bootstrap message for GPUD_CHANNEL=bootstrap\n");
			return;
		}
		connect_bootstrap(text, got & 0xffffffff, handles, (uint32_t)(got >> 32));
		return;
	}
	const char *list = getenv("DROSS_HANDLES");

	for (const char *line = list; line && *line && ndevs < GPUD_MAX_DEVICES;) {
		const char *nl = strchr(line, '\n');
		unsigned handle;

		if (!strncmp(line, "gpu=", 4) && sscanf(line + 4, "%u", &handle) == 1 && connect_channel(&devs[ndevs], handle))
			ndevs++;
		line = nl ? nl + 1 : NULL;
	}
	if (!ndevs)
		fprintf(stderr, "gpud_drm: no gpud channel: the bootstrap message names none `gpu`\n");
}

/* Linux: every gpud socket, in PCI address order (their names), or GPUD_SOCKET's list. */
static void do_connect(void)
{
#ifdef DROSS_NATIVE_CLIENT
    if (explicit_channel && connect_channel(&devs[0],explicit_channel)) ndevs=1;
#else
	const char *env = getenv("GPUD_SOCKET");
	glob_t gl = { 0 };

	debug = getenv("GPUD_DRM_DEBUG") && *getenv("GPUD_DRM_DEBUG") == '1';
	if (on_dross()) {
		connect_dross();
		return;
	}
	if (env) {
		char *list = strdup(env), *save = NULL;

		for (char *p = strtok_r(list, ":", &save); p && ndevs < GPUD_MAX_DEVICES; p = strtok_r(NULL, ":", &save))
			if (connect_socket(&devs[ndevs], p))
				ndevs++;
		free(list);
		return;
	}
	if (glob(GPUD_SOCKET_DIR "/*.sock", 0, NULL, &gl) == 0)
		for (size_t i = 0; i < gl.gl_pathc && ndevs < GPUD_MAX_DEVICES; i++)
			if (connect_socket(&devs[ndevs], gl.gl_pathv[i]))
				ndevs++;
	globfree(&gl);
	if (!ndevs)
		fprintf(stderr, "gpud_drm: no gpud in %s\n", GPUD_SOCKET_DIR);
#endif
}

static bool connected(void)
{
	pthread_once(&connect_once, do_connect);
	return ndevs > 0;
}

/* The device whose buffer file fd is, or NULL. */
static struct gdev *dev_of(int fd)
{
	struct stat st;

	if (fd < 0 || !ndevs || fstat(fd, &st) != 0)
		return NULL;
	for (int i = 0; i < ndevs; i++)
		if (st.st_ino == devs[i].bo_ino && st.st_dev == devs[i].bo_dev)
			return &devs[i];
	return NULL;
}

/* On dross a monotonic clock read need not leave the kernel for the Unix server, which would only ask it the same thing.
 * With waiting in gpud, it undid what that cost the Deck: results/shim-confirm-20261106. */
static int native_clock(clockid_t id, struct timespec *ts)
{
#if defined(__x86_64__)
	static _Atomic int on_dross = -1;
	int known = atomic_load(&on_dross);
	register uint64_t value __asm__("rdx") = 0;
	int64_t status = 5 | 0x40000000; /* CLOCK, NATIVE */

	if (known < 0)
		atomic_store(&on_dross, known = getenv("DROSS_BOOTSTRAP") != NULL);
	if (!known || !ts || (id != CLOCK_MONOTONIC && id != CLOCK_MONOTONIC_RAW && id != CLOCK_MONOTONIC_COARSE && id != CLOCK_BOOTTIME))
		return -1;
	__asm__ volatile("syscall" : "+a"(status), "+d"(value) : "D"(0), "S"(0) : "rcx", "r11", "memory");
	ts->tv_sec = value / 1000000000;
	ts->tv_nsec = value % 1000000000;
	return status == 0 ? 0 : -1;
#else
	return -1;
#endif
}

#ifndef DROSS_NATIVE_CLIENT
int clock_gettime(clockid_t id, struct timespec *ts)
{
	static int (*real)(clockid_t, struct timespec *);

	if (native_clock(id, ts) == 0)
		return 0;
	if (!real)
		real = dlsym(RTLD_NEXT, "clock_gettime");
	return real(id, ts);
}

#endif

static int64_t now_ns(void)
{
	struct timespec ts;

	clock_gettime(CLOCK_MONOTONIC, &ts);
	return (int64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

/* Waits for a fence in slices, so other threads can use the socket in between. 0, or -ETIME at deadline. */
static int fence_wait(struct gdev *g, uint64_t fence, int64_t deadline)
{
	for (;;) {
		int64_t left = deadline - now_ns();
		struct gpud_wait_req w = { .fence = fence, .timeout_ns = left < 0 ? 0 : left > 2000000 ? 2000000 : left };
		int r = rpc(g, GPUD_WAIT, &w, sizeof(w), NULL, 0, NULL, 0, NULL);

		if (r != -ETIME || left <= 0)
			return r;
	}
}

/* ---- buffer objects (client-side cache of what gpud reported) ---- */
struct bo {
	struct gpud_bo_rep rep;
	struct drm_amdgpu_gem_metadata meta;
	uint32_t memory; /* on dross, a host buffer's Memory handle, which mmap maps */
	bool used;
};
static struct bo *bo_get(struct gdev *g, uint32_t handle)
{
	return handle < g->nbos && g->bos[handle].used ? &g->bos[handle] : NULL;
}

/* ---- g->syncobjs: a fence id, signalled, or nothing yet; and a timeline's points ---- */
/* A timeline point is signalled once its fence and every earlier point's have finished, as the kernel's fence chains. */
struct point {
	uint64_t point, fence;
	bool done;
};
struct syncobj {
	bool used, signaled, has_fence;
	uint64_t fence;
	/* Points in increasing order; finished ones are dropped but for the last, which stands for all below it. */
	struct point *pts;
	uint32_t npts, cap;
};
static int syncobj_new(struct gdev *g, bool signaled, uint64_t fence, bool has_fence, uint32_t *handle)
{
	uint32_t h;

	pthread_mutex_lock(&g->sync_lock);
	for (h = 1; h < g->nsyncobjs && g->syncobjs[h].used; h++)
		;
	if (h >= g->nsyncobjs) {
		uint32_t n = g->nsyncobjs ? g->nsyncobjs * 2 : 64;
		struct syncobj *s = realloc(g->syncobjs, n * sizeof(*s));

		if (!s) {
			pthread_mutex_unlock(&g->sync_lock);
			return -ENOMEM;
		}
		memset(s + g->nsyncobjs, 0, (n - g->nsyncobjs) * sizeof(*s));
		g->syncobjs = s;
		h = g->nsyncobjs ? g->nsyncobjs : 1;
		g->nsyncobjs = n;
	}
	free(g->syncobjs[h].pts);
	g->syncobjs[h] = (struct syncobj){ .used = true, .signaled = signaled, .has_fence = has_fence, .fence = fence };
	pthread_mutex_unlock(&g->sync_lock);
	*handle = h;
	return 0;
}

static struct syncobj *syncobj_get(struct gdev *g, uint32_t h)
{
	return h < g->nsyncobjs && g->syncobjs[h].used ? &g->syncobjs[h] : NULL;
}

static void syncobj_set_fence(struct gdev *g, uint32_t h, uint64_t fence)
{
	pthread_mutex_lock(&g->sync_lock);
	struct syncobj *s = syncobj_get(g, h);

	if (s) {
		s->has_fence = true;
		s->signaled = false;
		s->fence = fence;
	}
	pthread_cond_broadcast(&g->sync_cond);
	pthread_mutex_unlock(&g->sync_lock);
}

/*
 * The state of one syncobj for a wait: 1 signalled, 0 pending on *fence, -EINVAL no fence and not waiting for one,
 * or -EAGAIN no fence yet (WAIT_FOR_SUBMIT).
 */
static int syncobj_state(struct gdev *g, uint32_t h, uint32_t flags, uint64_t *fence)
{
	struct syncobj *s = syncobj_get(g, h);

	if (!s)
		return -ENOENT;
	if (s->signaled)
		return 1;
	if (s->has_fence) {
		*fence = s->fence;
		return (flags & DRM_SYNCOBJ_WAIT_FLAGS_WAIT_AVAILABLE) ? 1 : 0;
	}
	return (flags & (DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT | DRM_SYNCOBJ_WAIT_FLAGS_WAIT_AVAILABLE)) ? -EAGAIN
													       : -EINVAL;
}

/* Adds a point to a timeline, under sync_lock. Points only grow: one at or below the last is ignored, so a wait for it
 * still resolves to the later point, pending or not. The kernel does the same (dma_fence_chain_init takes the
 * previous point's seqno when the new one isn't later), and RADV relies on the kernel for this. */
static int point_add(struct syncobj *s, uint64_t point, bool done, uint64_t fence)
{
	if (s->npts && point <= s->pts[s->npts - 1].point)
		return 0;
	if (s->npts == s->cap) {
		uint32_t n = s->cap ? s->cap * 2 : 8;
		struct point *p = realloc(s->pts, n * sizeof(*p));

		if (!p)
			return -ENOMEM;
		s->pts = p;
		s->cap = n;
	}
	s->pts[s->npts++] = (struct point){ .point = point, .fence = fence, .done = done };
	return 0;
}

/* Under sync_lock: marks the points waiting on a finished fence, then drops finished points but the last. */
static void points_finished(struct syncobj *s, uint64_t fence)
{
	uint32_t keep = 0;

	for (uint32_t i = 0; i < s->npts; i++)
		if (!s->pts[i].done && s->pts[i].fence == fence)
			s->pts[i].done = true;
	while (keep + 1 < s->npts && s->pts[keep].done && s->pts[keep + 1].done)
		keep++;
	if (keep) {
		memmove(s->pts, s->pts + keep, (s->npts - keep) * sizeof(*s->pts));
		s->npts -= keep;
	}
}

/* The first point at or above `point`, or -1 if nothing has been submitted for it yet. */
static int64_t point_index(const struct syncobj *s, uint64_t point)
{
	for (uint32_t i = 0; i < s->npts; i++)
		if (s->pts[i].point >= point)
			return i;
	return -1;
}

/* As syncobj_state, for timeline point `point` (0: the binary payload): pending on *fence, the first unfinished one
 * at or below it. Under sync_lock. */
static int point_state(struct gdev *g, uint32_t h, uint64_t point, uint32_t flags, uint64_t *fence)
{
	struct syncobj *s = syncobj_get(g, h);
	int64_t at;

	if (!point)
		return syncobj_state(g, h, flags, fence);
	if (!s)
		return -ENOENT;
	at = point_index(s, point);
	if (at < 0)
		return (flags & (DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT | DRM_SYNCOBJ_WAIT_FLAGS_WAIT_AVAILABLE)) ? -EAGAIN
															: -EINVAL;
	if (flags & DRM_SYNCOBJ_WAIT_FLAGS_WAIT_AVAILABLE)
		return 1;
	for (int64_t i = 0; i <= at; i++)
		if (!s->pts[i].done) {
			*fence = s->pts[i].fence;
			return 0;
		}
	return 1;
}

/* Adds a submission's dependency. A ring finishes its fences in order, so one per ring stands for the rest: the list
 * never outgrows the rings, and nothing is dropped. -E2BIG only past `max` rings. */
static int dep_add(uint64_t *deps, uint32_t *ndeps, uint32_t max, uint64_t fence)
{
	for (uint32_t i = 0; i < *ndeps; i++)
		if (GPUD_FENCE_RING(deps[i]) == GPUD_FENCE_RING(fence)) {
			if (GPUD_FENCE_SEQ(fence) > GPUD_FENCE_SEQ(deps[i]))
				deps[i] = fence;
			return 0;
		}
	if (*ndeps == max)
		return -E2BIG;
	deps[(*ndeps)++] = fence;
	return 0;
}

/* Every unfinished fence a point waits for, for a submission's dependencies. Under sync_lock; 1 if none, 0, or -errno. */
static int point_fences(struct gdev *g, uint32_t h, uint64_t point, uint64_t *deps, uint32_t *ndeps, uint32_t max)
{
	struct syncobj *s = syncobj_get(g, h);
	uint64_t fence;
	int st = point_state(g, h, point, DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT, &fence);

	if (st != 0 || !point)
		return st == 0 ? dep_add(deps, ndeps, max, fence) : st;
	for (int64_t i = 0, at = point_index(s, point); i <= at; i++)
		if (!s->pts[i].done && (st = dep_add(deps, ndeps, max, s->pts[i].fence)))
			return st;
	return 0;
}

/* The latest signalled point, or with LAST_SUBMITTED the latest at all; 0 for none. */
static int point_query(struct gdev *g, uint32_t h, uint32_t flags, uint64_t *point)
{
	pthread_mutex_lock(&g->sync_lock);
	struct syncobj *s = syncobj_get(g, h);

	if (!s) {
		pthread_mutex_unlock(&g->sync_lock);
		return -ENOENT;
	}
	*point = 0;
	if (flags & DRM_SYNCOBJ_QUERY_FLAGS_LAST_SUBMITTED) {
		if (s->npts)
			*point = s->pts[s->npts - 1].point;
		pthread_mutex_unlock(&g->sync_lock);
		return 0;
	}
	for (uint32_t i = 0; i < s->npts; i++) {
		if (!s->pts[i].done) {
			uint64_t fence = s->pts[i].fence;
			struct gpud_wait_req w = { .fence = fence, .timeout_ns = 0 };

			pthread_mutex_unlock(&g->sync_lock);
			int r = rpc(g, GPUD_WAIT, &w, sizeof(w), NULL, 0, NULL, 0, NULL);
			pthread_mutex_lock(&g->sync_lock);
			if ((s = syncobj_get(g, h)) == NULL || r)
				break;
			points_finished(s, fence);
			i = (uint32_t)-1; /* the points moved */
			*point = 0;
			continue;
		}
		*point = s->pts[i].point;
	}
	pthread_mutex_unlock(&g->sync_lock);
	return 0;
}

static int syncobj_wait(struct gdev *g, const uint32_t *handles, const uint64_t *points, uint32_t count, int64_t deadline,
			uint32_t flags, uint32_t *first)
{
	bool all = flags & DRM_SYNCOBJ_WAIT_FLAGS_WAIT_ALL;

	for (;;) {
		uint32_t done = 0;
		bool need_submit = false;

		for (uint32_t i = 0; i < count; i++) {
			uint64_t fence = 0;
			int st;

			uint64_t point = points ? points[i] : 0;

			pthread_mutex_lock(&g->sync_lock);
			st = point_state(g, handles[i], point, flags, &fence);
			pthread_mutex_unlock(&g->sync_lock);
			if (st == -EAGAIN) {
				need_submit = true;
				continue;
			}
			if (st < 0)
				return st;
			if (st == 0) {
				/* Only an any-of wait over several has something else to watch for meanwhile. Waiting in gpud
				 * rendered 14% more frames than polling on the Mac Pro: results/stability/indite-shim-ab-20261106/parts. */
				int64_t left = all || count == 1 ? deadline - now_ns() : 0;
				struct gpud_wait_req w = { .fence = fence, .timeout_ns = left < 0 ? 0 : left > 2000000 ? 2000000 : left };

				st = rpc(g, GPUD_WAIT, &w, sizeof(w), NULL, 0, NULL, 0, NULL);
				/* gpud has given up on the ring, or the connection to it is over (gpud stopped or restarted):
				 * this won't finish, so don't go on waiting. */
				if (st == -ECANCELED || (st && st != -ETIME))
					return st;
				st = st == 0;
				if (st && point) {
					/* A point may wait for more than this fence: look again. */
					pthread_mutex_lock(&g->sync_lock);
					struct syncobj *s = syncobj_get(g, handles[i]);

					if (s)
						points_finished(s, fence);
					pthread_mutex_unlock(&g->sync_lock);
					st = 0;
					i--;
					continue;
				}
			}
			if (st) {
				done++;
				if (!all) {
					if (first)
						*first = i;
					return 0;
				}
			}
		}
		if (done == count)
			return 0;
		if (now_ns() >= deadline)
			return -ETIME;
		if (need_submit) {
			struct timespec ts;

			clock_gettime(CLOCK_REALTIME, &ts);
			ts.tv_nsec += 200000;
			if (ts.tv_nsec >= 1000000000) {
				ts.tv_sec++;
				ts.tv_nsec -= 1000000000;
			}
			pthread_mutex_lock(&g->sync_lock);
			pthread_cond_timedwait(&g->sync_cond, &g->sync_lock, &ts);
			pthread_mutex_unlock(&g->sync_lock);
		} else if (!all && count > 1) {
			usleep(20);
		}
	}
}

static int64_t abs_timeout(int64_t t)
{
	/* DRM timeouts are absolute CLOCK_MONOTONIC nanoseconds. */
	return t;
}

/* ---- the ioctls ---- */
static int drm_version(struct drm_version *v)
{
	static const char name[] = "amdgpu", date[] = "20150101", desc[] = "AMD GPU (gpud)";

	v->version_major = 3;
	v->version_minor = 64;
	v->version_patchlevel = 0;
#define COPY(field, s)                                                                \
	do {                                                                          \
		if (v->field && v->field##_len)                                       \
			memcpy(v->field, s, v->field##_len < sizeof(s) ? v->field##_len : sizeof(s)); \
		v->field##_len = sizeof(s) - 1;                                       \
	} while (0)
	COPY(name, name);
	COPY(date, date);
	COPY(desc, desc);
#undef COPY
	return 0;
}

static int get_cap(struct drm_get_cap *c)
{
	switch (c->capability) {
	case DRM_CAP_SYNCOBJ:
	case DRM_CAP_SYNCOBJ_TIMELINE:
		c->value = 1;
		return 0;
	case DRM_CAP_PRIME:
		c->value = 0;
		return 0;
	default:
		return -EINVAL;
	}
}

static int bo_register(struct gdev *g, const struct gpud_bo_rep *rep, uint32_t memory)
{
	pthread_mutex_lock(&g->bo_lock);
	if (rep->handle >= g->nbos) {
		uint32_t n = rep->handle * 2 + 64;
		struct bo *b = realloc(g->bos, n * sizeof(*b));

		if (!b) {
			pthread_mutex_unlock(&g->bo_lock);
			return -ENOMEM;
		}
		memset(b + g->nbos, 0, (n - g->nbos) * sizeof(*b));
		g->bos = b;
		g->nbos = n;
	}
	g->bos[rep->handle] = (struct bo){ .rep = *rep, .memory = memory, .used = true };
	pthread_mutex_unlock(&g->bo_lock);
    return 0;
}

/* Native Memory is the import authority. No arbitrary process pointer is sent
 * to gpud: VM_MEMORY derives a bounded object handle, which goes to gpud with the request. */
static int gem_userptr(struct gdev *g, struct drm_amdgpu_gem_userptr *a)
{
	uint64_t range[2], memory;
	struct gpud_bo_import_req req;
	struct gpud_bo_rep rep;
	int r;

	if (!g->chan || !a->size || (a->addr | a->size) & 4095)
		return -EINVAL;
	if (native_call(NATIVE_VM_MEMORY, a->addr, (uintptr_t)range, &memory))
		return -EINVAL;
	if (range[1] < a->size) {
		native_close((uint32_t)memory);
		return -EINVAL;
	}
	req = (struct gpud_bo_import_req){ .offset = range[0], .size = a->size };
	r = rpc_att(g, (long)memory, GPUD_BO_IMPORT, &req, sizeof(req), NULL, 0, &rep, sizeof(rep), NULL);
	if (!r) {
		r = bo_register(g, &rep, 0);
		a->handle = rep.handle;
	}
	return r;
}

static int gem_create(struct gdev *g, union drm_amdgpu_gem_create *a)
{
	struct gpud_bo_create_req req = {
		.size = a->in.bo_size,
		.alignment = a->in.alignment,
		.domains = a->in.domains,
		.flags = a->in.domain_flags,
	};
	struct gpud_bo_rep rep;
	long memory = -1;
	int r = rpc(g, GPUD_BO_CREATE, &req, sizeof(req), NULL, 0, &rep, sizeof(rep), &memory);

	if (r)
		return r;
	if ((r = bo_register(g, &rep, memory >= 0 ? (uint32_t)memory : 0))) {
		native_close(memory >= 0 ? (uint32_t)memory : 0);
		return r;
	}
	LOG("BO %u: %llu bytes, domains %#llx flags %#llx -> %s\n", rep.handle, (unsigned long long)rep.size,
	    (unsigned long long)req.domains, (unsigned long long)req.flags, rep.domain == AMDGPU_GEM_DOMAIN_VRAM ? "VRAM" : "GTT");
	memset(a, 0, sizeof(*a));
	a->out.handle = rep.handle;
	return 0;
}

static int gem_close(struct gdev *g, struct drm_gem_close *c)
{
	struct gpud_bo_handle h = { .handle = c->handle };
	int r = rpc(g, GPUD_BO_FREE, &h, sizeof(h), NULL, 0, NULL, 0, NULL);
	uint32_t memory = 0;

	pthread_mutex_lock(&g->bo_lock);
	if (bo_get(g, c->handle)) {
		g->bos[c->handle].used = false;
		memory = g->bos[c->handle].memory;
		g->bos[c->handle].memory = 0;
	}
	pthread_mutex_unlock(&g->bo_lock);
	/* Mappings hold the memory themselves. */
	native_close(memory);
	return r;
}

static int gem_mmap(struct gdev *g, union drm_amdgpu_gem_mmap *a)
{
	struct bo *b;
	uint64_t off;

	pthread_mutex_lock(&g->bo_lock);
	b = bo_get(g, a->in.handle);
	off = b ? b->rep.mmap_offset : GPUD_NO_MMAP;
	pthread_mutex_unlock(&g->bo_lock);
	if (off == GPUD_NO_MMAP)
		return -EINVAL;
	a->out.addr_ptr = off;
	return 0;
}

static int gem_va(struct gdev *g, struct drm_amdgpu_gem_va *a)
{
	struct gpud_va_req req = {
		.handle = a->handle,
		.operation = a->operation,
		.flags = a->flags,
		.va = a->va_address,
		.offset = a->offset_in_bo,
		.size = a->map_size,
	};

	return rpc(g, GPUD_VA, &req, sizeof(req), NULL, 0, NULL, 0, NULL);
}

static int gem_metadata(struct gdev *g, struct drm_amdgpu_gem_metadata *a)
{
	int r = 0;

	pthread_mutex_lock(&g->bo_lock);
	struct bo *b = bo_get(g, a->handle);

	if (!b)
		r = -ENOENT;
	else if (a->op == AMDGPU_GEM_METADATA_OP_SET_METADATA)
		b->meta = *a;
	else if (a->op == AMDGPU_GEM_METADATA_OP_GET_METADATA)
		a->data = b->meta.data;
	else
		r = -EINVAL;
	pthread_mutex_unlock(&g->bo_lock);
	return r;
}

static int gem_op(struct gdev *g, struct drm_amdgpu_gem_op *a)
{
	struct drm_amdgpu_gem_create_in info;
	int r = 0;

	if (a->op == AMDGPU_GEM_OP_SET_PLACEMENT)
		return 0;
	if (a->op != AMDGPU_GEM_OP_GET_GEM_CREATE_INFO)
		return -EINVAL;
	pthread_mutex_lock(&g->bo_lock);
	struct bo *b = bo_get(g, a->handle);

	if (b) {
		memset(&info, 0, sizeof(info));
		info.bo_size = b->rep.size;
		info.alignment = b->rep.alignment;
		info.domains = b->rep.domain;
		info.domain_flags = b->rep.flags;
		memcpy((void *)(uintptr_t)a->value, &info, sizeof(info));
	} else {
		r = -ENOENT;
	}
	pthread_mutex_unlock(&g->bo_lock);
	return r;
}

static int amdgpu_info(struct gdev *g, struct drm_amdgpu_info *a)
{
	struct gpud_info_req req;
	char out[GPUD_MAX_MSG - 64];

	if (!a->return_size || a->return_size > sizeof(out))
		return -EINVAL;
	memcpy(req.query, a, sizeof(req.query));
	int r = rpc(g, GPUD_INFO, &req, sizeof(req), NULL, 0, out, a->return_size, NULL);

	if (r == 0)
		memcpy((void *)(uintptr_t)a->return_pointer, out, a->return_size);
	return r;
}

static int ctx(struct gdev *g, union drm_amdgpu_ctx *a)
{
	switch (a->in.op) {
	case AMDGPU_CTX_OP_ALLOC_CTX:
		a->out.alloc.ctx_id = __atomic_fetch_add(&g->next_ctx, 1, __ATOMIC_SEQ_CST);
		return 0;
	case AMDGPU_CTX_OP_FREE_CTX:
		return 0;
	case AMDGPU_CTX_OP_QUERY_STATE:
	case AMDGPU_CTX_OP_QUERY_STATE2:
		memset(&a->out, 0, sizeof(a->out));
		return 0;
	case AMDGPU_CTX_OP_GET_STABLE_PSTATE:
	case AMDGPU_CTX_OP_SET_STABLE_PSTATE:
		memset(&a->out, 0, sizeof(a->out));
		return 0;
	default:
		return -EINVAL;
	}
}

static int ring_fence(struct gdev *g, uint32_t ip_type, uint32_t ring, uint64_t handle, uint64_t *fence)
{
	struct gpud_ring_req req = { .ip_type = ip_type, .ring = ring };
	struct gpud_ring_rep rep;
	int r = rpc(g, GPUD_RING, &req, sizeof(req), NULL, 0, &rep, sizeof(rep), NULL);

	if (r)
		return r;
	/* CS handles are already full fence ids; a bare sequence number gets this ring's index. */
	*fence = GPUD_FENCE_RING(handle) ? handle : GPUD_FENCE(rep.ring, handle);
	return 0;
}

static int cs(struct gdev *g, union drm_amdgpu_cs *a)
{
	uint64_t *chunk_ptrs = (uint64_t *)(uintptr_t)a->in.chunks;
	struct gpud_ib_desc ibs[16];
	uint64_t deps[256];
	uint32_t nibs = 0, ndeps = 0, outs[64], nouts = 0;
	uint64_t out_points[64];
	struct gpud_submit_req req = { 0 };
	struct gpud_fence_rep rep;
	int r;

	for (uint32_t i = 0; i < a->in.num_chunks; i++) {
		struct drm_amdgpu_cs_chunk *c = (struct drm_amdgpu_cs_chunk *)(uintptr_t)chunk_ptrs[i];
		void *data = (void *)(uintptr_t)c->chunk_data;

		switch (c->chunk_id) {
		case AMDGPU_CHUNK_ID_IB: {
			struct drm_amdgpu_cs_chunk_ib *ib = data;

			if (nibs == 16)
				return -EINVAL;
			if (nibs && (ib->ip_type != req.ip_type || ib->ring != req.ring)) {
				LOG("CS with IBs for more than one ring\n");
				return -EINVAL;
			}
			req.ip_type = ib->ip_type;
			req.ring = ib->ring;
			ibs[nibs++] = (struct gpud_ib_desc){ .va = ib->va_start, .size_dw = ib->ib_bytes / 4,
							     .flags = ib->flags };
			break;
		}
		case AMDGPU_CHUNK_ID_SYNCOBJ_IN: {
			struct drm_amdgpu_cs_chunk_sem *s = data;
			uint32_t n = c->length_dw * 4 / sizeof(*s);

			/* Wait until each has a fence (or is signalled), then make the fences dependencies. */
			for (uint32_t k = 0; k < n; k++) {
				uint64_t fence = 0;
				int st;

				for (;;) {
					pthread_mutex_lock(&g->sync_lock);
					st = syncobj_state(g, s[k].handle, DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT, &fence);
					if (st == -EAGAIN) {
						struct timespec ts;

						clock_gettime(CLOCK_REALTIME, &ts);
						ts.tv_sec += 1;
						pthread_cond_timedwait(&g->sync_cond, &g->sync_lock, &ts);
					}
					pthread_mutex_unlock(&g->sync_lock);
					if (st != -EAGAIN)
						break;
				}
				if (st < 0)
					return st;
				if (st == 0 && (st = dep_add(deps, &ndeps, 256, fence)))
					return st;
			}
			break;
		}
		case AMDGPU_CHUNK_ID_SYNCOBJ_OUT: {
			struct drm_amdgpu_cs_chunk_sem *s = data;
			uint32_t n = c->length_dw * 4 / sizeof(*s);

			for (uint32_t k = 0; k < n && nouts < 64; k++) {
				out_points[nouts] = 0;
				outs[nouts++] = s[k].handle;
			}
			break;
		}
		case AMDGPU_CHUNK_ID_SYNCOBJ_TIMELINE_WAIT: {
			struct drm_amdgpu_cs_chunk_syncobj *s = data;
			uint32_t n = c->length_dw * 4 / sizeof(*s);

			/* As SYNCOBJ_IN, for a point: every unfinished fence at or below it is a dependency. */
			for (uint32_t k = 0; k < n; k++) {
				int st;

				for (;;) {
					pthread_mutex_lock(&g->sync_lock);
					st = point_fences(g, s[k].handle, s[k].point, deps, &ndeps, 256);
					if (st == -EAGAIN) {
						struct timespec ts;

						clock_gettime(CLOCK_REALTIME, &ts);
						ts.tv_sec += 1;
						pthread_cond_timedwait(&g->sync_cond, &g->sync_lock, &ts);
					}
					pthread_mutex_unlock(&g->sync_lock);
					if (st != -EAGAIN)
						break;
				}
				if (st < 0)
					return st;
			}
			break;
		}
		case AMDGPU_CHUNK_ID_SYNCOBJ_TIMELINE_SIGNAL: {
			struct drm_amdgpu_cs_chunk_syncobj *s = data;
			uint32_t n = c->length_dw * 4 / sizeof(*s);

			for (uint32_t k = 0; k < n && nouts < 64; k++) {
				out_points[nouts] = s[k].point;
				outs[nouts++] = s[k].handle;
			}
			break;
		}
		case AMDGPU_CHUNK_ID_DEPENDENCIES:
		case AMDGPU_CHUNK_ID_SCHEDULED_DEPENDENCIES: {
			struct drm_amdgpu_cs_chunk_dep *d = data;
			uint32_t n = c->length_dw * 4 / sizeof(*d);

			for (uint32_t k = 0; k < n; k++) {
				uint64_t fence;

				if (d[k].handle && ring_fence(g, d[k].ip_type, d[k].ring, d[k].handle, &fence) == 0 &&
				    (r = dep_add(deps, &ndeps, 256, fence)))
					return r;
			}
			break;
		}
		case AMDGPU_CHUNK_ID_BO_HANDLES:
		case AMDGPU_CHUNK_ID_FENCE:
			/* Every buffer stays resident; user fences aren't used by RADV. */
			break;
		default:
			LOG("CS chunk %u not supported\n", c->chunk_id);
			return -EINVAL;
		}
	}
	if (!nibs)
		return -EINVAL;
	req.num_ibs = nibs;
	req.num_deps = ndeps;
	char payload[sizeof(ibs) + sizeof(deps)];

	memcpy(payload, ibs, nibs * sizeof(ibs[0]));
	memcpy(payload + nibs * sizeof(ibs[0]), deps, ndeps * sizeof(deps[0]));
	r = rpc(g, GPUD_SUBMIT, &req, sizeof(req), payload, nibs * sizeof(ibs[0]) + ndeps * sizeof(deps[0]), &rep,
		sizeof(rep), NULL);
	if (r)
		return r;
	for (uint32_t k = 0; k < nouts; k++) {
		if (!out_points[k]) {
			syncobj_set_fence(g, outs[k], rep.fence);
			continue;
		}
		pthread_mutex_lock(&g->sync_lock);
		struct syncobj *so = syncobj_get(g, outs[k]);

		if (so)
			point_add(so, out_points[k], false, rep.fence);
		pthread_cond_broadcast(&g->sync_cond);
		pthread_mutex_unlock(&g->sync_lock);
	}
	a->out.handle = rep.fence;
	LOG("CS ip %u ring %u: %u IBs, %u deps -> fence %#llx\n", req.ip_type, req.ring, nibs, ndeps,
	    (unsigned long long)rep.fence);
	return 0;
}

static int wait_cs(struct gdev *g, union drm_amdgpu_wait_cs *a)
{
	uint64_t fence;
	int r = ring_fence(g, a->in.ip_type, a->in.ring, a->in.handle, &fence);

	if (r)
		return r;
	r = fence_wait(g, fence, abs_timeout(a->in.timeout));
	memset(&a->out, 0, sizeof(a->out));
	if (r == -ETIME) {
		a->out.status = 1;
		return 0;
	}
	return r;
}

static int wait_fences(struct gdev *g, union drm_amdgpu_wait_fences *a)
{
	struct drm_amdgpu_fence *f = (struct drm_amdgpu_fence *)(uintptr_t)a->in.fences;
	int64_t deadline = abs_timeout(a->in.timeout_ns);

	for (;;) {
		uint32_t done = 0;

		for (uint32_t i = 0; i < a->in.fence_count; i++) {
			uint64_t fence;
			struct gpud_wait_req w = { .timeout_ns = 0 };

			if (ring_fence(g, f[i].ip_type, f[i].ring, f[i].seq_no, &fence))
				return -EINVAL;
			w.fence = fence;
			if (rpc(g, GPUD_WAIT, &w, sizeof(w), NULL, 0, NULL, 0, NULL) == 0) {
				done++;
				if (!a->in.wait_all) {
					a->out.status = 1;
					a->out.first_signaled = i;
					return 0;
				}
			}
		}
		if (done == a->in.fence_count) {
			a->out.status = 1;
			a->out.first_signaled = 0;
			return 0;
		}
		if (now_ns() >= deadline) {
			a->out.status = 0;
			return 0;
		}
		usleep(20);
	}
}

static int fence_to_handle(struct gdev *g, union drm_amdgpu_fence_to_handle *a)
{
	uint64_t fence;
	uint32_t h;
	int r = ring_fence(g, a->in.fence.ip_type, a->in.fence.ring, a->in.fence.seq_no, &fence);

	if (r)
		return r;
	if (a->in.what != AMDGPU_FENCE_TO_HANDLE_GET_SYNCOBJ)
		return -EOPNOTSUPP;
	r = syncobj_new(g, false, fence, true, &h);
	if (r)
		return r;
	a->out.handle = h;
	return 0;
}

/*
 * Sync files. A submit with no command buffers (vkDeviceWaitIdle and vkQueueWaitIdle make one, and so does an empty
 * vkQueueSubmit) has RADV copy a syncobj's state by exporting it to a sync file and importing that, as it doesn't use
 * timelines here, and reports any failure as a lost device. There are no kernel fences to put in one, so a sync file is a
 * memfd holding what the syncobj held. Only this library's users can make sense of it: it can't be polled or passed on.
 */
#define SYNC_FILE_MAGIC 0x67737966
struct sync_file {
	uint32_t magic;
	uint32_t signaled;
	uint64_t fence;
	uint64_t device;
};

/* linux/sync_file.h's SYNC_IOC_MERGE. */
struct sync_merge_data {
	char name[32];
	int32_t fd2;
	int32_t fence;
	uint32_t flags;
	uint32_t pad;
};
#define SYNC_IOC_MERGE_NR 3
#define SYNC_IOC_MAGIC '>'

static int sync_file_new(const struct sync_file *file)
{
	int fd = memfd_create("gpud-sync-file", MFD_CLOEXEC);

	if (fd < 0)
		return -errno;
	if (pwrite(fd, file, sizeof(*file), 0) != sizeof(*file)) {
		int error = errno;

		close(fd);
		return -error;
	}
	return fd;
}

static int sync_file_read(int fd, struct sync_file *file)
{
	if (pread(fd, file, sizeof(*file), 0) != sizeof(*file) || file->magic != SYNC_FILE_MAGIC)
		return -EINVAL;
	return 0;
}

static int syncobj_export(struct gdev *g, uint32_t handle, int *fd)
{
	struct sync_file file = { .magic = SYNC_FILE_MAGIC, .device = (uint64_t)(g - devs) };

	pthread_mutex_lock(&g->sync_lock);
	struct syncobj *s = syncobj_get(g, handle);
	int r = s ? 0 : -ENOENT;

	if (s && s->signaled) {
		file.signaled = 1;
	} else if (s && s->has_fence) {
		file.fence = s->fence;
	} else if (s) {
		/* As the kernel: nothing has been submitted that would signal it. */
		r = -EINVAL;
	}
	pthread_mutex_unlock(&g->sync_lock);
	if (r)
		return r;
	r = sync_file_new(&file);
	if (r < 0)
		return r;
	*fd = r;
	return 0;
}

static int syncobj_import(struct gdev *g, uint32_t handle, int fd)
{
	struct sync_file file;
	int r = sync_file_read(fd, &file);

	if (r)
		return r;
	if (file.device != (uint64_t)(g - devs))
		return -EINVAL;
	pthread_mutex_lock(&g->sync_lock);
	struct syncobj *s = syncobj_get(g, handle);

	if (s) {
		s->signaled = file.signaled;
		s->has_fence = !file.signaled;
		s->fence = file.fence;
	}
	pthread_cond_broadcast(&g->sync_cond);
	pthread_mutex_unlock(&g->sync_lock);
	return s ? 0 : -ENOENT;
}

/* The sync file that's done when both are: one fence stands for both, as they're on one ring or the older has finished. */
static int sync_file_merge(const struct sync_file *a, const struct sync_file *b, struct sync_file *out)
{
	if (a->device != b->device)
		return -EINVAL;
	*out = *a;
	if (a->signaled) {
		*out = *b;
	} else if (!b->signaled) {
		if (GPUD_FENCE_RING(a->fence) == GPUD_FENCE_RING(b->fence)) {
			if (GPUD_FENCE_SEQ(b->fence) > GPUD_FENCE_SEQ(a->fence))
				out->fence = b->fence;
		} else {
			/* Bounded: it's on the GPU already, and the job limit is well under this. */
			int r = fence_wait(&devs[a->device], a->fence, now_ns() + 2000000000);

			if (r)
				return r;
			*out = *b;
		}
	}
	return 0;
}

/* Whether this is SYNC_IOC_MERGE on one of this library's sync files, which it then answers: 0, or -errno. */
static bool sync_file_ioctl(int fd, unsigned long request, void *arg, int *result)
{
	struct sync_file a, b, merged;
	struct sync_merge_data *data = arg;

	if (_IOC_TYPE(request) != SYNC_IOC_MAGIC || _IOC_NR(request) != SYNC_IOC_MERGE_NR || sync_file_read(fd, &a))
		return false;
	*result = sync_file_read(data->fd2, &b);
	if (!*result)
		*result = sync_file_merge(&a, &b, &merged);
	if (!*result) {
		int made = sync_file_new(&merged);

		if (made < 0) {
			*result = made;
		} else {
			data->fence = made;
		}
	}
	return true;
}

static int syncobj_ioctl(struct gdev *g, unsigned long req, void *arg)
{
	switch (_IOC_NR(req)) {
	case 0xc1: /* SYNCOBJ_HANDLE_TO_FD */ {
		struct drm_syncobj_handle *h = arg;

		if (h->flags != DRM_SYNCOBJ_HANDLE_TO_FD_FLAGS_EXPORT_SYNC_FILE)
			break;
		return syncobj_export(g, h->handle, &h->fd);
	}
	case 0xc2: /* SYNCOBJ_FD_TO_HANDLE */ {
		struct drm_syncobj_handle *h = arg;

		if (h->flags != DRM_SYNCOBJ_FD_TO_HANDLE_FLAGS_IMPORT_SYNC_FILE)
			break;
		return syncobj_import(g, h->handle, h->fd);
	}
	case 0xbf: /* SYNCOBJ_CREATE */ {
		struct drm_syncobj_create *c = arg;

		return syncobj_new(g, c->flags & DRM_SYNCOBJ_CREATE_SIGNALED, 0, false, &c->handle);
	}
	case 0xc0: /* SYNCOBJ_DESTROY */ {
		struct drm_syncobj_destroy *d = arg;

		pthread_mutex_lock(&g->sync_lock);
		struct syncobj *s = syncobj_get(g, d->handle);

		if (s) {
			s->used = false;
			free(s->pts);
			s->pts = NULL;
			s->npts = s->cap = 0;
		}
		pthread_mutex_unlock(&g->sync_lock);
		return s ? 0 : -ENOENT;
	}
	case 0xc4: /* SYNCOBJ_RESET */
	case 0xc5: /* SYNCOBJ_SIGNAL */ {
		struct drm_syncobj_array *a = arg;
		uint32_t *h = (uint32_t *)(uintptr_t)a->handles;

		pthread_mutex_lock(&g->sync_lock);
		for (uint32_t i = 0; i < a->count_handles; i++) {
			struct syncobj *s = syncobj_get(g, h[i]);

			if (s) {
				s->signaled = _IOC_NR(req) == 0xc5;
				s->has_fence = false;
				if (_IOC_NR(req) == 0xc4)
					s->npts = 0;
			}
		}
		pthread_cond_broadcast(&g->sync_cond);
		pthread_mutex_unlock(&g->sync_lock);
		return 0;
	}
	case 0xc3: /* SYNCOBJ_WAIT */ {
		struct drm_syncobj_wait *w = arg;

		return syncobj_wait(g, (uint32_t *)(uintptr_t)w->handles, NULL, w->count_handles, abs_timeout(w->timeout_nsec),
				    w->flags, &w->first_signaled);
	}
	case 0xca: /* SYNCOBJ_TIMELINE_WAIT */ {
		struct drm_syncobj_timeline_wait *w = arg;

		return syncobj_wait(g, (uint32_t *)(uintptr_t)w->handles, (uint64_t *)(uintptr_t)w->points, w->count_handles,
				    abs_timeout(w->timeout_nsec), w->flags, &w->first_signaled);
	}
	case 0xcb: /* SYNCOBJ_QUERY */ {
		struct drm_syncobj_timeline_array *a = arg;
		uint32_t *h = (uint32_t *)(uintptr_t)a->handles;
		uint64_t *points = (uint64_t *)(uintptr_t)a->points;

		for (uint32_t i = 0; i < a->count_handles; i++) {
			int r = point_query(g, h[i], a->flags, &points[i]);

			if (r)
				return r;
		}
		return 0;
	}
	case 0xcd: /* SYNCOBJ_TIMELINE_SIGNAL */ {
		struct drm_syncobj_timeline_array *a = arg;
		uint32_t *h = (uint32_t *)(uintptr_t)a->handles;
		uint64_t *points = (uint64_t *)(uintptr_t)a->points;
		int r = 0;

		pthread_mutex_lock(&g->sync_lock);
		for (uint32_t i = 0; i < a->count_handles && !r; i++) {
			struct syncobj *s = syncobj_get(g, h[i]);

			if (!s)
				r = -ENOENT;
			else if (!points[i])
				s->signaled = true, s->has_fence = false;
			else
				r = point_add(s, points[i], true, 0);
		}
		pthread_cond_broadcast(&g->sync_cond);
		pthread_mutex_unlock(&g->sync_lock);
		return r;
	}
	case 0xcc: /* SYNCOBJ_TRANSFER */ {
		struct drm_syncobj_transfer *t = arg;
		uint64_t fences[64];
		uint32_t n = 0;
		int st;

		/* What the source point waits for, as one fence: on one ring the last stands for the rest; others are
		 * on the GPU already, and finished first (bounded, as sync_file_merge). */
		for (;;) {
			pthread_mutex_lock(&g->sync_lock);
			n = 0;
			st = point_fences(g, t->src_handle, t->src_point, fences, &n, 64);
			if (st == -EAGAIN && (t->flags & DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT)) {
				struct timespec ts;

				clock_gettime(CLOCK_REALTIME, &ts);
				ts.tv_sec += 1;
				pthread_cond_timedwait(&g->sync_cond, &g->sync_lock, &ts);
			}
			pthread_mutex_unlock(&g->sync_lock);
			if (st != -EAGAIN || !(t->flags & DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT))
				break;
		}
		if (st < 0)
			return st;
		for (uint32_t i = 0; i + 1 < n; i++)
			if (GPUD_FENCE_RING(fences[i]) != GPUD_FENCE_RING(fences[n - 1])) {
				int r = fence_wait(g, fences[i], now_ns() + 2000000000);

				if (r)
					return r;
			}
		pthread_mutex_lock(&g->sync_lock);
		struct syncobj *dst = syncobj_get(g, t->dst_handle);
		int r = dst ? 0 : -ENOENT;

		if (dst && t->dst_point) {
			r = point_add(dst, t->dst_point, n == 0, n ? fences[n - 1] : 0);
		} else if (dst) {
			dst->signaled = n == 0;
			dst->has_fence = n != 0;
			dst->fence = n ? fences[n - 1] : 0;
		}
		pthread_cond_broadcast(&g->sync_cond);
		pthread_mutex_unlock(&g->sync_lock);
		return r;
	}
	default:
		break;
	}
	/* Opaque fds need kernel objects. Mesa can report this as a lost device, and nothing else. */
	fprintf(stderr, "gpud_drm: syncobj ioctl nr %#x not supported\n", (unsigned)_IOC_NR(req));
	return -EOPNOTSUPP;
}

/* Dispatches on the ioctl number, as the DRM core does: the encoded size and direction vary with the uapi
 * headers userspace was built against. */
/* ---- Cedar: Mesa r600's classic Radeon interface ---- */
/* GEM_MMAP's fake offset names the handle; no real file ever backs it. */
#define RADEON_MAP_OFFSET(handle) ((uint64_t)(handle) << 12)
#define RADEON_MAX_CS_DW (16 * 1024)

static int radeon_version(struct drm_version *v)
{
	static const char name[] = "radeon", date[] = "20080528", desc[] = "ATI Radeon (gpud)";

	v->version_major = 2;
	v->version_minor = 50;
	v->version_patchlevel = 0;
#define COPY(field, s)                                                                \
	do {                                                                          \
		if (v->field && v->field##_len)                                       \
			memcpy(v->field, s, v->field##_len < sizeof(s) ? v->field##_len : sizeof(s)); \
		v->field##_len = sizeof(s) - 1;                                       \
	} while (0)
	COPY(name, name);
	COPY(date, date);
	COPY(desc, desc);
#undef COPY
	return 0;
}

static int radeon_info(struct gdev *g, struct drm_radeon_info *a)
{
	struct gpud_r_info req = { .request = a->request };
	struct gpud_r_value rep;
	void *value = (void *)(uintptr_t)a->value;
	bool wide = a->request == RADEON_INFO_TIMESTAMP || a->request == RADEON_INFO_NUM_BYTES_MOVED ||
		    a->request == RADEON_INFO_VRAM_USAGE || a->request == RADEON_INFO_GTT_USAGE;
	int r;

	if (a->request == RADEON_INFO_RING_WORKING)
		memcpy(&req.input, value, sizeof(req.input));
	r = rpc(g, GPUD_R_INFO, &req, sizeof(req), NULL, 0, &rep, sizeof(rep), NULL);
	if (r)
		return r;
	if (wide) {
		memcpy(value, &rep.value, 8);
	} else {
		uint32_t low = (uint32_t)rep.value;

		memcpy(value, &low, 4);
	}
	return 0;
}

static int radeon_cs(struct gdev *g, struct drm_radeon_cs *a)
{
	uint64_t *chunks = (uint64_t *)(uintptr_t)a->chunks;
	const struct drm_radeon_cs_chunk *ib = NULL, *relocs = NULL, *flags = NULL;
	struct gpud_r_cs req = { 0 };
	uint32_t *window = g->radeon_window;

	for (uint32_t i = 0; i < a->num_chunks; i++) {
		const struct drm_radeon_cs_chunk *c = (void *)(uintptr_t)chunks[i];

		if (c->chunk_id == RADEON_CHUNK_ID_IB)
			ib = c;
		else if (c->chunk_id == RADEON_CHUNK_ID_RELOCS)
			relocs = c;
		else if (c->chunk_id == RADEON_CHUNK_ID_FLAGS)
			flags = c;
	}
	if (!ib || !ib->length_dw || ib->length_dw > RADEON_MAX_CS_DW)
		return -EINVAL;
	req.ib_dw = ib->length_dw;
	req.reloc_dw = relocs ? relocs->length_dw : 0;
	if ((uint64_t)req.ib_dw + req.reloc_dw > g->hello.bo_file_size / 4)
		return -E2BIG;
	if (flags && flags->length_dw >= 2) {
		const uint32_t *f = (void *)(uintptr_t)flags->chunk_data;

		req.flags = f[0];
		req.ring = f[1];
	}
	/* Only this file's connection lock serializes the window with the request. */
	pthread_mutex_lock(&g->radeon_cs_lock);
	memcpy(window, (void *)(uintptr_t)ib->chunk_data, req.ib_dw * 4);
	if (req.reloc_dw)
		memcpy(window + req.ib_dw, (void *)(uintptr_t)relocs->chunk_data, req.reloc_dw * 4);
	int r = rpc(g, GPUD_R_CS, &req, sizeof(req), NULL, 0, NULL, 0, NULL);
	pthread_mutex_unlock(&g->radeon_cs_lock);
	return r;
}

static int radeon_prime_import(struct drm_prime_handle *p);

static int radeon_ioctl(struct gdev *g, unsigned long req, void *arg)
{
	unsigned nr = _IOC_NR(req);

	if (_IOC_TYPE(req) != DRM_IOCTL_BASE)
		return -ENOTTY;
	switch (nr) {
	case 0x00: /* VERSION */
		return radeon_version(arg);
	case 0x0c: { /* GET_CAP */
		struct drm_get_cap *c = arg;

		/* Mesa only tries a dma-buf import if this says it can. */
		if (c->capability != DRM_CAP_PRIME)
			return -EINVAL;
		c->value = DRM_PRIME_CAP_IMPORT;
		return 0;
	}
	case 0x0d: /* SET_CLIENT_CAP */
		return -EINVAL;
	case 0x2e: /* PRIME_FD_TO_HANDLE */
		return radeon_prime_import(arg);
	case 0x09: { /* GEM_CLOSE */
		struct drm_gem_close *c = arg;
		struct gpud_r_handle h = { .handle = c->handle };

		return rpc(g, GPUD_R_GEM_CLOSE, &h, sizeof(h), NULL, 0, NULL, 0, NULL);
	}
	case DRM_COMMAND_BASE + DRM_RADEON_INFO:
		return radeon_info(g, arg);
	case DRM_COMMAND_BASE + DRM_RADEON_GEM_INFO: {
		struct drm_radeon_gem_info *i = arg;
		struct gpud_r_gem_info rep;
		int r = rpc(g, GPUD_R_GEM_INFO, NULL, 0, NULL, 0, &rep, sizeof(rep), NULL);

		if (!r) {
			i->gart_size = rep.gart_size;
			i->vram_size = rep.vram_size;
			i->vram_visible = rep.vram_visible;
		}
		return r;
	}
	case DRM_COMMAND_BASE + DRM_RADEON_GEM_CREATE: {
		struct drm_radeon_gem_create *c = arg;
		struct gpud_r_create request = { c->size, c->alignment, c->initial_domain, c->flags };
		struct gpud_r_handle rep;
		int r = rpc(g, GPUD_R_GEM_CREATE, &request, sizeof(request), NULL, 0, &rep, sizeof(rep), NULL);

		if (!r)
			c->handle = rep.handle;
		return r;
	}
	case DRM_COMMAND_BASE + DRM_RADEON_GEM_MMAP: {
		struct drm_radeon_gem_mmap *m = arg;

		m->addr_ptr = RADEON_MAP_OFFSET(m->handle);
		return 0;
	}
	case DRM_COMMAND_BASE + DRM_RADEON_GEM_BUSY: {
		struct drm_radeon_gem_busy *b = arg;
		struct gpud_r_handle h = { .handle = b->handle }, rep;
		int r = rpc(g, GPUD_R_GEM_BUSY, &h, sizeof(h), NULL, 0, &rep, sizeof(rep), NULL);

		if (!r)
			b->domain = rep.domain;
		return r;
	}
	case DRM_COMMAND_BASE + DRM_RADEON_GEM_WAIT_IDLE: {
		struct drm_radeon_gem_wait_idle *w = arg;
		struct gpud_r_handle h = { .handle = w->handle };

		return rpc(g, GPUD_R_GEM_WAIT, &h, sizeof(h), NULL, 0, NULL, 0, NULL);
	}
	case DRM_COMMAND_BASE + DRM_RADEON_GEM_SET_TILING: {
		struct drm_radeon_gem_set_tiling *t = arg;
		struct gpud_r_tiling m = { t->handle, 1, t->tiling_flags, t->pitch };

		return rpc(g, GPUD_R_GEM_TILING, &m, sizeof(m), NULL, 0, NULL, 0, NULL);
	}
	case DRM_COMMAND_BASE + DRM_RADEON_GEM_GET_TILING: {
		struct drm_radeon_gem_get_tiling *t = arg;
		struct gpud_r_tiling m = { .handle = t->handle }, rep;
		int r = rpc(g, GPUD_R_GEM_TILING, &m, sizeof(m), NULL, 0, &rep, sizeof(rep), NULL);

		if (!r) {
			t->tiling_flags = rep.tiling;
			t->pitch = rep.pitch;
		}
		return r;
	}
	case DRM_COMMAND_BASE + DRM_RADEON_GEM_OP: {
		struct drm_radeon_gem_op *o = arg;

		/* Every buffer stays where it was created. */
		if (o->op == RADEON_GEM_OP_GET_INITIAL_DOMAIN)
			o->value = RADEON_GEM_DOMAIN_VRAM;
		return o->op == RADEON_GEM_OP_GET_INITIAL_DOMAIN || o->op == RADEON_GEM_OP_SET_INITIAL_DOMAIN ? 0 : -EINVAL;
	}
	case DRM_COMMAND_BASE + DRM_RADEON_CS:
		return radeon_cs(g, arg);
	default:
		LOG("radeon ioctl %#x not implemented\n", nr);
		return -EINVAL; /* Mesa takes this for "no userptr" and the like. */
	}
}

/* A scanout surface as a dma-buf for Mesa's EGL import: a file of the right size
 * standing for a buffer gpud already holds, which PRIME_FD_TO_HANDLE resolves. */
#define RADEON_MAX_IMPORTS 8
static struct { ino_t ino; uint32_t handle; } radeon_imports[RADEON_MAX_IMPORTS];
static int radeon_import_count;

int gpud_scanout_fd(uint32_t index, uint64_t token)
{
	struct gpud_r_scanout request = { .token = token, .index = index };
	struct gpud_r_scanout_rep rep;
	struct stat st;
	int fd, r;

	if (!connected() || !radeon_device(&devs[0]) || radeon_import_count == RADEON_MAX_IMPORTS)
		return -ENODEV;
	r = rpc(&devs[0], GPUD_R_SCANOUT, &request, sizeof(request), NULL, 0, &rep, sizeof(rep), NULL);
	if (r)
		return r;
	fd = memfd_create("gpud-scanout", MFD_CLOEXEC);
	if (fd < 0 || ftruncate(fd, rep.size) < 0 || fstat(fd, &st) < 0)
		return -errno;
	radeon_imports[radeon_import_count].ino = st.st_ino;
	radeon_imports[radeon_import_count++].handle = rep.handle;
	return fd;
}

static int radeon_prime_import(struct drm_prime_handle *p)
{
	struct stat st;

	if (fstat(p->fd, &st) < 0)
		return -errno;
	for (int i = 0; i < radeon_import_count; i++) {
		if (radeon_imports[i].ino == st.st_ino) {
			p->handle = radeon_imports[i].handle;
			return 0;
		}
	}
	return -EINVAL;
}

/* r600's buffer maps. The offset came from GEM_MMAP above; gpud hands over the
 * buffer's own memory object for it. */
static void *radeon_mmap(struct gdev *g, void *addr, size_t length, int prot, int flags, off_t offset)
{
	static void *(*real)(void *, size_t, int, int, int, off_t);
	struct gpud_r_handle h = { .handle = (uint32_t)((uint64_t)offset >> 12) };
	struct gpud_r_map rep;
	long memory = -1;
	int fd, r;
	void *mapping;

	if (!real)
		real = dlsym(RTLD_NEXT, "mmap");
	r = rpc(g, GPUD_R_GEM_MAP, &h, sizeof(h), NULL, 0, &rep, sizeof(rep), &memory);
	if (r || memory < 0) {
		errno = r ? -r : EIO;
		return MAP_FAILED;
	}
	fd = memory_fd((uint32_t)memory);
	native_close((uint32_t)memory);
	if (fd < 0) {
		errno = ENOMEM;
		return MAP_FAILED;
	}
	mapping = real(addr, length, prot, flags, fd, 0);
	close(fd);
	return mapping;
}

/* A host buffer on dross: the offset from GEM_MMAP names it (gpud's memory_token), and its own Memory is mapped. */
static void *memory_mmap(struct gdev *g, void *addr, size_t length, int prot, int flags, off_t offset)
{
	static void *(*real)(void *, size_t, int, int, int, off_t);
	uint32_t handle = (uint32_t)((uint64_t)offset >> 32);
	int fd = -1;
	void *mapping;
	struct bo *b;

	if (!real)
		real = dlsym(RTLD_NEXT, "mmap");
	pthread_mutex_lock(&g->bo_lock);
	b = bo_get(g, handle);
	if (b && b->memory && b->rep.mmap_offset == (uint64_t)offset && length <= b->rep.size) {
#ifdef DROSS_NATIVE_CLIENT
        /* BO grants deliberately lack DUPLICATE. Map the delegated capability
         * directly; the mapping retains its backing after BO/handle close. */
        mapping = dross_mesa_map_memory(b->memory, addr, length, prot, flags, 0);
        pthread_mutex_unlock(&g->bo_lock);
        return mapping;
#else
        fd = memory_fd(b->memory);
#endif
    }
	pthread_mutex_unlock(&g->bo_lock);
	if (fd < 0) {
		errno = EINVAL;
		return MAP_FAILED;
	}
	mapping = real(addr, length, prot, flags, fd, 0);
	close(fd);
	return mapping;
}

void *mmap(void *addr, size_t length, int prot, int flags, int fd, off_t offset)
{
	static void *(*real)(void *, size_t, int, int, int, off_t);
	struct gdev *g = fd >= 0 && ndevs ? dev_of(fd) : NULL;

	if (g && radeon_device(g) && offset != 0)
		return radeon_mmap(g, addr, length, prot, flags, offset);
	if (g && g->chan && !radeon_device(g))
		return memory_mmap(g, addr, length, prot, flags, offset);
	if (!real)
		real = dlsym(RTLD_NEXT, "mmap");
	return real(addr, length, prot, flags, fd, offset);
}

static int gpud_ioctl(struct gdev *g, unsigned long req, void *arg)
{
	unsigned nr = _IOC_NR(req);

	if (radeon_device(g))
		return radeon_ioctl(g, req, arg);
	if (_IOC_TYPE(req) != DRM_IOCTL_BASE)
		return -ENOTTY;
	switch (nr) {
	case 0x00: /* VERSION */
		return drm_version(arg);
	case 0x0c: /* GET_CAP */
		return get_cap(arg);
	case 0x0d: /* SET_CLIENT_CAP */
		return -EINVAL;
	case 0x09: /* GEM_CLOSE */
		return gem_close(g, arg);
	case DRM_COMMAND_BASE + DRM_AMDGPU_GEM_CREATE:
		return gem_create(g, arg);
	case DRM_COMMAND_BASE + DRM_AMDGPU_GEM_MMAP:
		return gem_mmap(g, arg);
	case DRM_COMMAND_BASE + DRM_AMDGPU_GEM_VA:
		return gem_va(g, arg);
	case DRM_COMMAND_BASE + DRM_AMDGPU_GEM_METADATA:
		return gem_metadata(g, arg);
	case DRM_COMMAND_BASE + DRM_AMDGPU_GEM_OP:
		return gem_op(g, arg);
	case DRM_COMMAND_BASE + DRM_AMDGPU_GEM_WAIT_IDLE: {
		union drm_amdgpu_gem_wait_idle *w = arg;

		memset(&w->out, 0, sizeof(w->out));
		return 0;
	}
	case DRM_COMMAND_BASE + DRM_AMDGPU_INFO:
		return amdgpu_info(g, arg);
	case DRM_COMMAND_BASE + DRM_AMDGPU_CTX:
		return ctx(g, arg);
	case DRM_COMMAND_BASE + DRM_AMDGPU_CS:
		return cs(g, arg);
	case DRM_COMMAND_BASE + DRM_AMDGPU_WAIT_CS:
		return wait_cs(g, arg);
	case DRM_COMMAND_BASE + DRM_AMDGPU_WAIT_FENCES:
		return wait_fences(g, arg);
	case DRM_COMMAND_BASE + DRM_AMDGPU_FENCE_TO_HANDLE:
		return fence_to_handle(g, arg);
	case DRM_COMMAND_BASE + DRM_AMDGPU_VM:
		memset(&((union drm_amdgpu_vm *)arg)->out, 0, sizeof(((union drm_amdgpu_vm *)arg)->out));
		return 0;
	case DRM_COMMAND_BASE + DRM_AMDGPU_GEM_USERPTR:
		return gem_userptr(g, arg);
	}
	if (nr >= 0xbf && nr <= 0xcf)
		return syncobj_ioctl(g, DRM_IOWR(nr, char), arg);
	fprintf(stderr, "gpud_drm: ioctl %#lx (nr %#x) not supported\n", req, nr);
	return -EINVAL;
}

int ioctl(int fd, ioctl_req req, ...)
{
	va_list ap;
	void *arg;

	va_start(ap, req);
	arg = va_arg(ap, void *);
	va_end(ap);
	if (!real_ioctl)
		real_ioctl = dlsym(RTLD_NEXT, "ioctl");
	/* The request's 32 bits, without musl's int sign-extending into the DRM_IOCTL_* constants. */
	unsigned long request = (unsigned int)req;
	/* Others can't be for gpud, and their callers (a terminal's, say) don't need to pay for finding that out. */
	struct gdev *g = _IOC_TYPE(request) == DRM_IOCTL_BASE ? dev_of(fd) : NULL;

	if (!g) {
		int r;

		if (!sync_file_ioctl(fd, request, arg, &r))
			return real_ioctl(fd, req, arg);
		if (r < 0) {
			errno = -r;
			return -1;
		}
		return 0;
	}
	/* Work on a zero-padded copy of the caller's struct, copied back up to the caller's size, as drm_ioctl does. */
	uint64_t kbuf[64] = { 0 };
	size_t usize = _IOC_SIZE(request);
	int r;

	if (usize > sizeof(kbuf)) {
		r = -EINVAL;
	} else {
		if (arg && (_IOC_DIR(request) & _IOC_WRITE))
			memcpy(kbuf, arg, usize);
		r = gpud_ioctl(g, request, kbuf);
		if (r == 0 && arg && (_IOC_DIR(request) & _IOC_READ))
			memcpy(arg, kbuf, usize);
	}

	LOG("ioctl nr %#x -> %d\n", (unsigned)_IOC_NR(request), r);
	if (r < 0) {
		errno = -r;
		return -1;
	}
	return 0;
}

/* ---- libdrm's device queries ---- */
static drmDevicePtr new_device(struct gdev *g)
{
	struct gpud_device *d = calloc(1, sizeof(*d));

	if (!d)
		return NULL;
	d->magic = GPUD_DEVICE_MAGIC;
	snprintf(d->path, sizeof(d->path), "%s", g->bo_path);
	d->nodes[DRM_NODE_RENDER] = d->path;
	d->dev.nodes = d->nodes;
	d->dev.available_nodes = 1 << DRM_NODE_RENDER;
	d->dev.bustype = DRM_BUS_PCI;
	d->bus = (drmPciBusInfo){ g->hello.pci_domain, g->hello.pci_bus, g->hello.pci_dev, g->hello.pci_func };
	d->info = (drmPciDeviceInfo){ g->hello.vendor_id, g->hello.device_id, g->hello.subvendor_id,
				      g->hello.subdevice_id, g->hello.revision };
	d->dev.businfo.pci = &d->bus;
	d->dev.deviceinfo.pci = &d->info;
	return &d->dev;
}

static bool ours(drmDevicePtr dev) { return dev && ((struct gpud_device *)dev)->magic == GPUD_DEVICE_MAGIC; }

#ifdef DROSS_NATIVE_CLIENT
/* The kernel's status for a channel whose other end is closed (dross_abi::Error::PeerClosed). */
#define NATIVE_PEER_CLOSED (-10)
/* The GPU service's factory (dross_mesa_gpud_hold_factory), or 0. */
static uint32_t factory_channel;
static pthread_mutex_t factory_lock = PTHREAD_MUTEX_INITIALIZER;

/* When every connection is lost, as when gpud restarts: a new one through the factory, as a new device. A lost
 * device stays, failing every request, for whatever still names it. */
static void reconnect(void)
{
	struct gpud_req req = { GPUD_CONNECT, 0 };
	char buf[sizeof(struct gpud_rep) + 8];
	uint32_t handles[NATIVE_MSG_HANDLES];
	uint64_t now, got;
	int live = 0;

	pthread_mutex_lock(&factory_lock);
	/* A connection whose gpud has gone, though no request has failed yet: nothing is owed on it between requests,
	 * so a read that doesn't wait finds only that. */
	for (int i = 0; i < ndevs; i++) {
		struct gdev *g = &devs[i];

		pthread_mutex_lock(&g->conn_lock);
		if (g->chan && native_call6(NATIVE_CHANNEL_READ, g->chan, (uintptr_t)buf, sizeof(buf), (uintptr_t)handles,
					    NATIVE_MSG_HANDLES, 0, &got) == NATIVE_PEER_CLOSED) {
			native_close(g->chan);
			g->chan = 0;
		}
		pthread_mutex_unlock(&g->conn_lock);
		live += g->chan != 0;
	}
	if (live || !factory_channel || ndevs == GPUD_MAX_DEVICES) {
		pthread_mutex_unlock(&factory_lock);
		return;
	}
	/* gpud answers once it has the GPU up again. */
	native_call(NATIVE_CLOCK, 0, 0, &now);
	if (native_call6(NATIVE_CHANNEL_WRITE, factory_channel, (uintptr_t)&req, sizeof(req), 0, 0, 0, &got) ||
	    native_call6(NATIVE_CHANNEL_READ, factory_channel, (uintptr_t)buf, sizeof(buf), (uintptr_t)handles,
			 NATIVE_MSG_HANDLES, now + 10ull * 1000000000ull, &got)) {
		fprintf(stderr, "gpud_drm: no new connection from the GPU factory\n");
	} else {
		struct gpud_rep *rep = (struct gpud_rep *)buf;
		uint32_t count = (uint32_t)(got >> 32);

		for (uint32_t i = 1; i < count; i++)
			native_close(handles[i]);
		if ((got & 0xffffffff) < sizeof(*rep) || rep->status || count != 1) {
			fprintf(stderr, "gpud_drm: the GPU factory refused a connection: %d\n", rep->status);
			if (count)
				native_close(handles[0]);
		} else if (connect_channel(&devs[ndevs], handles[0])) {
			__atomic_store_n(&ndevs, ndevs + 1, __ATOMIC_RELEASE);
			fprintf(stderr, "gpud_drm: connected to gpud again\n");
		}
	}
	pthread_mutex_unlock(&factory_lock);
}

/* Keeps the factory: a program's devices can be made again after gpud restarts. */
int dross_mesa_gpud_hold_factory(uint32_t channel)
{
	if (!channel || factory_channel)
		return -EINVAL;
	factory_channel = channel;
	return 0;
}
#endif

int drmGetDevices2(uint32_t flags, drmDevicePtr devices[], int max_devices)
{
	int n = 0;

	(void)flags;
#ifdef DROSS_NATIVE_CLIENT
	if (connected())
		reconnect();
#endif
	if (!connected())
		return -ENODEV;
	/* Only devices still connected: a lost one can't be opened again. */
	for (int i = 0; i < ndevs; i++) {
		if (!devs[i].chan && devs[i].sock < 0)
			continue;
		if (devices && n < max_devices) {
			devices[n] = new_device(&devs[i]);
			if (!devices[n])
				return -ENOMEM;
		}
		n++;
	}
	return n ? n : -ENODEV;
}

int drmGetDevices(drmDevicePtr devices[], int max_devices) { return drmGetDevices2(0, devices, max_devices); }

int drmGetDevice2(int fd, uint32_t flags, drmDevicePtr *device)
{
	static int (*real)(int, uint32_t, drmDevicePtr *);

	struct gdev *g = connected() ? dev_of(fd) : NULL;

	if (g) {
		*device = new_device(g);
		return *device ? 0 : -ENOMEM;
	}
	if (!real)
		real = dlsym(RTLD_NEXT, "drmGetDevice2");
	return real ? real(fd, flags, device) : -ENODEV;
}

int drmGetDevice(int fd, drmDevicePtr *device) { return drmGetDevice2(fd, 0, device); }

void drmFreeDevice(drmDevicePtr *device)
{
	static void (*real)(drmDevicePtr *);

	if (!device || !*device)
		return;
	if (ours(*device)) {
		free(*device);
		*device = NULL;
		return;
	}
	if (!real)
		real = dlsym(RTLD_NEXT, "drmFreeDevice");
	if (real)
		real(device);
}

void drmFreeDevices(drmDevicePtr devices[], int count)
{
	for (int i = 0; devices && i < count; i++)
		drmFreeDevice(&devices[i]);
}

int drmGetNodeTypeFromFd(int fd)
{
	static int (*real)(int);

	if (dev_of(fd))
		return DRM_NODE_RENDER;
	if (!real)
		real = dlsym(RTLD_NEXT, "drmGetNodeTypeFromFd");
	return real ? real(fd) : -1;
}

#define NAME_FROM_FD(fn)                                         \
	char *fn(int fd)                                         \
	{                                                        \
		static char *(*real)(int);                       \
		struct gdev *g = dev_of(fd);                     \
		if (g)                                           \
			return strdup(g->bo_path);               \
		if (!real)                                       \
			real = dlsym(RTLD_NEXT, #fn);            \
		return real ? real(fd) : NULL;                   \
	}
NAME_FROM_FD(drmGetPrimaryDeviceNameFromFd)
NAME_FROM_FD(drmGetRenderDeviceNameFromFd)
NAME_FROM_FD(drmGetDeviceNameFromFd2)

#ifdef DROSS_NATIVE_CLIENT
/* The caller transfers one fresh gpud connection before any Vulkan operation. */
int dross_mesa_gpud_initialize(uint32_t channel) {
    if (!channel || explicit_channel || ndevs) return -EINVAL;
    explicit_channel=channel;
    return connected() ? 0 : -ENODEV;
}
#endif
