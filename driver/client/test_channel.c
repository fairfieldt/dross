// SPDX-License-Identifier: MIT
/*
 * The adapter on dross, without a GPU: a stand-in gpud in a thread of this process serves a native channel and
 * answers the requests that carry handles (HELLO, CONNECT, BO_CREATE, BO_FREE, BO_IMPORT). The checks map a buffer
 * by the offset GEM_MMAP gives, import native memory, and connect from DROSS_HANDLES as dross_rt publishes it. A
 * Linux program on dross: build-linux.sh builds it as gpud-channel-test, and linux/qemu-init.conf runs it.
 */
#include "gpud_drm.c"

#define NATIVE_HANDLE_DUP 7
#define NATIVE_CHANNEL_CREATE 13
#define NATIVE_MEM_SIZE 28
/* READ, WRITE, MAP, TRANSFER: what gpud gives a client with a buffer. */
#define CLIENT_MEMORY (1 | 2 | 8 | 16)

static int checks;
#define CHECK(c)                                                                                       \
	do {                                                                                           \
		if (!(c)) {                                                                            \
			fprintf(stderr, "gpud-channel-test: failed at line %d: %s\n", __LINE__, #c); \
			exit(1);                                                                       \
		}                                                                                      \
		checks++;                                                                              \
	} while (0)

/* The stand-in's buffers: their Memory handles, by buffer handle. */
static uint32_t served[64];
static _Atomic uint32_t imported;
static _Atomic uint64_t imported_size;

static void *serve(void *arg);

static void start_server(uint32_t channel)
{
	pthread_t thread;

	CHECK(pthread_create(&thread, NULL, serve, (void *)(uintptr_t)channel) == 0);
	pthread_detach(thread);
}

static void *serve(void *arg)
{
	uint32_t channel = (uint32_t)(uintptr_t)arg, next = 1;
	char *buf = malloc(GPUD_MAX_MSG);

	for (;;) {
		uint32_t handles[NATIVE_MSG_HANDLES], out_handle;
		uint64_t got, value;
		char reply[256];
		struct gpud_req *req = (struct gpud_req *)buf;
		struct gpud_rep *rep = (struct gpud_rep *)reply;
		void *payload = buf + sizeof(*req), *answer = reply + sizeof(*rep);
		int64_t pass = -1;

		if (native_call6(NATIVE_CHANNEL_READ, channel, (uintptr_t)buf, GPUD_MAX_MSG, (uintptr_t)handles,
				 NATIVE_MSG_HANDLES, UINT64_MAX, &got))
			return NULL;
		uint32_t received = (uint32_t)(got >> 32);
		rep->status = 0;
		rep->len = 0;
		switch (req->op) {
		case GPUD_HELLO: {
			struct gpud_hello_rep r = { .version = GPUD_PROTO_VERSION, .vmid = 1, .vendor_id = 0x1002, .device_id = 0x6798 };
			memcpy(answer, &r, sizeof(r));
			rep->len = sizeof(r);
			break;
		}
		case GPUD_CONNECT:
			CHECK(native_call(NATIVE_CHANNEL_CREATE, 0, 0, &value) == 0);
			start_server((uint32_t)value);
			pass = (int64_t)(value >> 32);
			break;
		case GPUD_BO_CREATE: {
			struct gpud_bo_create_req *c = payload;
			uint64_t memory, client;
			uint32_t bo = next++;

			CHECK(bo < 64 && native_call(NATIVE_MEM_CREATE, c->size, 0, &memory) == 0);
			CHECK(native_call(NATIVE_HANDLE_DUP, memory, CLIENT_MEMORY, &client) == 0);
			served[bo] = (uint32_t)memory;
			struct gpud_bo_rep r = { .handle = bo, .domain = AMDGPU_GEM_DOMAIN_GTT, .size = c->size,
						 .mmap_offset = (uint64_t)bo << 32, .alignment = 4096, .domains = c->domains };
			memcpy(answer, &r, sizeof(r));
			rep->len = sizeof(r);
			pass = (int64_t)client;
			break;
		}
		case GPUD_BO_FREE: {
			struct gpud_bo_handle *b = payload;

			CHECK(b->handle < 64 && served[b->handle]);
			native_close(served[b->handle]);
			served[b->handle] = 0;
			break;
		}
		case GPUD_BO_IMPORT: {
			struct gpud_bo_import_req *i = payload;

			CHECK(received == 1 && native_call(NATIVE_MEM_SIZE, handles[0], 0, &value) == 0);
			CHECK(value >= i->offset + i->size);
			imported_size = value;
			imported = handles[0];
			received = 0;
			struct gpud_bo_rep r = { .handle = next++, .domain = AMDGPU_GEM_DOMAIN_GTT, .size = i->size,
						 .mmap_offset = GPUD_NO_MMAP, .alignment = 4096 };
			memcpy(answer, &r, sizeof(r));
			rep->len = sizeof(r);
			break;
		}
		default:
			rep->status = -EINVAL;
		}
		for (uint32_t h = 0; h < received; h++)
			native_close(handles[h]);
		out_handle = (uint32_t)pass;
		CHECK(native_call6(NATIVE_CHANNEL_WRITE, channel, (uintptr_t)reply, sizeof(*rep) + rep->len,
				   (uintptr_t)&out_handle, pass >= 0, 0, &got) == 0);
	}
}

int main(void)
{
	struct gdev *g = &devs[0];
	uint64_t pair, memory;

	CHECK(on_dross());
	CHECK(native_call(NATIVE_CHANNEL_CREATE, 0, 0, &pair) == 0);
	start_server((uint32_t)pair);
	CHECK(connect_channel(g, (uint32_t)(pair >> 32)));
	ndevs = 1;

	/* A host buffer: its own Memory, which mmap maps by the offset GEM_MMAP gives. */
	union drm_amdgpu_gem_create c = { .in = { .bo_size = 65536, .alignment = 4096, .domains = AMDGPU_GEM_DOMAIN_GTT } };
	CHECK(gem_create(g, &c) == 0);
	uint32_t bo = c.out.handle;
	CHECK(g->bos[bo].memory != 0);
	union drm_amdgpu_gem_mmap m = { .in = { .handle = bo } };
	CHECK(gem_mmap(g, &m) == 0);
	uint32_t *p = mmap(NULL, 65536, PROT_READ | PROT_WRITE, MAP_SHARED, g->bo_fd, m.out.addr_ptr);
	CHECK(p != MAP_FAILED);
	for (uint32_t i = 0; i < 65536 / 4; i++)
		p[i] = 0x9e3779b9u * i;
	/* gpud sees the same pages through its own handle. */
	int fd = memory_fd(served[bo]);
	CHECK(fd >= 0);
	uint32_t *q = mmap(NULL, 65536, PROT_READ, MAP_SHARED, fd, 0);
	close(fd);
	CHECK(q != MAP_FAILED && memcmp(p, q, 65536) == 0);
	munmap(q, 65536);
	/* An offset naming no buffer maps nothing. */
	CHECK(mmap(NULL, 4096, PROT_READ, MAP_SHARED, g->bo_fd, m.out.addr_ptr + (1ull << 32)) == MAP_FAILED);
	/* Closing the buffer frees it in gpud; the mapping keeps its memory. */
	struct drm_gem_close close_bo = { .handle = bo };
	CHECK(gem_close(g, &close_bo) == 0);
	CHECK(served[bo] == 0 && g->bos[bo].memory == 0);
	CHECK(p[5] == 0x9e3779b9u * 5);
	munmap(p, 65536);

	/* Import: native memory mapped here goes to gpud as its Memory handle, not a pointer or an fd. */
	CHECK(native_call(NATIVE_MEM_CREATE, 8192, 0, &memory) == 0);
	fd = memory_fd((uint32_t)memory);
	CHECK(fd >= 0);
	void *shared = mmap(NULL, 8192, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
	close(fd);
	CHECK(shared != MAP_FAILED);
	struct drm_amdgpu_gem_userptr u = { .addr = (uintptr_t)shared, .size = 8192 };
	CHECK(gem_userptr(g, &u) == 0);
	CHECK(imported != 0 && imported_size >= 8192);
	native_close((uint32_t)memory);

	/* CONNECT: another connection from this one, as a parent makes one for a program it starts. */
	long second = -1;
	CHECK(rpc_att(g, -1, GPUD_CONNECT, NULL, 0, NULL, 0, NULL, 0, &second) == 0 && second >= 0);
	/* That program reads its bootstrap message, which names it `gpu`: DROSS_HANDLES, as dross_rt publishes it. */
	char list[64];
	snprintf(list, sizeof(list), "window=99\ngpu=%ld\n", second);
	setenv("DROSS_HANDLES", list, 1);
	unsetenv("GPUD_CHANNEL");
	connect_dross();
	CHECK(ndevs == 2 && devs[1].chan == (uint32_t)second && devs[1].hello.vmid == 1);

	printf("gpud-channel-test: %d checks passed\n", checks);
	return 0;
}
