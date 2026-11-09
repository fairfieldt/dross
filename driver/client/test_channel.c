// SPDX-License-Identifier: MIT
/*
 * The adapter on dross, without a GPU: a stand-in gpud in a thread of this process serves a native channel and
 * answers the requests that carry handles (HELLO, CONNECT, BO_CREATE, BO_FREE, BO_IMPORT), and SUBMIT and WAIT,
 * with fences that finish when the test says. The checks map a buffer by the offset GEM_MMAP gives, import native
 * memory, connect from DROSS_HANDLES as dross_rt publishes it, and use timeline syncobjs. A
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
/* The stand-in's ring 0: fences up to `finished` have finished; submissions get the next sequence number. */
static _Atomic uint64_t submitted, finished;
/* What the last submission depended on. */
static _Atomic uint32_t last_ndeps;
static _Atomic uint64_t last_dep;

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
		case GPUD_SUBMIT: {
			struct gpud_submit_req *q = payload;
			uint64_t *deps = (uint64_t *)((char *)payload + sizeof(*q) + q->num_ibs * sizeof(struct gpud_ib_desc));
			struct gpud_fence_rep r = { .fence = GPUD_FENCE(0, ++submitted) };

			CHECK(q->num_deps <= 16);
			last_ndeps = q->num_deps;
			last_dep = q->num_deps ? deps[q->num_deps - 1] : 0;

			memcpy(answer, &r, sizeof(r));
			rep->len = sizeof(r);
			break;
		}
		case GPUD_WAIT: {
			struct gpud_wait_req *w = payload;

			if (GPUD_FENCE_SEQ(w->fence) > finished)
				rep->status = -ETIME;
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
#ifdef DROSS_NATIVE_CLIENT
    /* The native caller delegates the fresh channel directly, without an environment fd list. */
    CHECK(connect_channel(&devs[ndevs], (uint32_t)second));
    ndevs++;
#else
	/* That program reads its bootstrap message, which names it `gpu`: DROSS_HANDLES, as dross_rt publishes it. */
	char list[64];
	snprintf(list, sizeof(list), "window=99\ngpu=%ld\n", second);
	setenv("DROSS_HANDLES", list, 1);
	unsetenv("GPUD_CHANNEL");
	connect_dross();
#endif
	CHECK(ndevs == 2 && devs[1].chan == (uint32_t)second && devs[1].hello.vmid == 1);

	/* Timelines: a point submitted with a CS signals when its fence finishes; points only grow. */
	struct drm_get_cap cap = { .capability = DRM_CAP_SYNCOBJ_TIMELINE };
	CHECK(get_cap(&cap) == 0 && cap.value == 1);
	uint32_t tl, bin;
	CHECK(syncobj_new(g, false, 0, false, &tl) == 0 && syncobj_new(g, false, 0, false, &bin) == 0);
	struct drm_amdgpu_cs_chunk_ib ib = { .ip_type = AMDGPU_HW_IP_GFX, .va_start = 0x1000, .ib_bytes = 64 };
	struct drm_amdgpu_cs_chunk_syncobj point5 = { .handle = tl, .point = 5 };
	struct drm_amdgpu_cs_chunk chunks[2] = { { .chunk_id = AMDGPU_CHUNK_ID_IB, .length_dw = sizeof(ib) / 4, .chunk_data = (uintptr_t)&ib },
		{ .chunk_id = AMDGPU_CHUNK_ID_SYNCOBJ_TIMELINE_SIGNAL, .length_dw = sizeof(point5) / 4, .chunk_data = (uintptr_t)&point5 } };
	uint64_t chunk_ptrs[2] = { (uintptr_t)&chunks[0], (uintptr_t)&chunks[1] };
	union drm_amdgpu_cs submit = { .in = { .num_chunks = 2, .chunks = (uintptr_t)chunk_ptrs } };
	CHECK(cs(g, &submit) == 0);
	uint64_t point = 99, wanted = 3;
	struct drm_syncobj_timeline_array query = { .handles = (uintptr_t)&tl, .points = (uintptr_t)&point, .count_handles = 1 };
	CHECK(syncobj_ioctl(g, DRM_IOCTL_SYNCOBJ_QUERY, &query) == 0 && point == 0);
	query.flags = DRM_SYNCOBJ_QUERY_FLAGS_LAST_SUBMITTED;
	CHECK(syncobj_ioctl(g, DRM_IOCTL_SYNCOBJ_QUERY, &query) == 0 && point == 5);
	struct drm_syncobj_timeline_wait wait = { .handles = (uintptr_t)&tl, .points = (uintptr_t)&wanted, .count_handles = 1,
						  .timeout_nsec = now_ns() + 20000000 };
	CHECK(syncobj_ioctl(g, DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT, &wait) == -ETIME);
	finished = submitted;
	wait.timeout_nsec = now_ns() + 1000000000;
	CHECK(syncobj_ioctl(g, DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT, &wait) == 0);
	query.flags = 0;
	CHECK(syncobj_ioctl(g, DRM_IOCTL_SYNCOBJ_QUERY, &query) == 0 && point == 5);
	/* Not yet submitted: an error, or with WAIT_FOR_SUBMIT a wait that a CPU signal ends. */
	wanted = 7;
	wait.timeout_nsec = now_ns() + 20000000;
	CHECK(syncobj_ioctl(g, DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT, &wait) == -EINVAL);
	uint64_t seven = 7;
	struct drm_syncobj_timeline_array signal = { .handles = (uintptr_t)&tl, .points = (uintptr_t)&seven, .count_handles = 1 };
	CHECK(syncobj_ioctl(g, DRM_IOCTL_SYNCOBJ_TIMELINE_SIGNAL, &signal) == 0);
	wait.flags = DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT;
	CHECK(syncobj_ioctl(g, DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT, &wait) == 0);
	/* A pending point moved to a binary syncobj, as RADV does before exporting a sync file. */
	point5.point = 9;
	CHECK(cs(g, &submit) == 0);
	struct drm_syncobj_transfer move = { .src_handle = tl, .src_point = 9, .dst_handle = bin };
	CHECK(syncobj_ioctl(g, DRM_IOCTL_SYNCOBJ_TRANSFER, &move) == 0);
	CHECK(g->syncobjs[bin].has_fence && GPUD_FENCE_SEQ(g->syncobjs[bin].fence) == submitted);
	finished = submitted;
	struct drm_syncobj_wait binary = { .handles = (uintptr_t)&bin, .count_handles = 1, .timeout_nsec = now_ns() + 1000000000 };
	CHECK(syncobj_ioctl(g, DRM_IOCTL_SYNCOBJ_WAIT, &binary) == 0);

	/* A host signal below a pending point is ignored, as by the kernel: waiting for it waits for the pending one. */
	uint32_t tl2;
	CHECK(syncobj_new(g, false, 0, false, &tl2) == 0);
	point5 = (struct drm_amdgpu_cs_chunk_syncobj){ .handle = tl2, .point = 10 };
	CHECK(cs(g, &submit) == 0);
	uint64_t five = 5;
	signal = (struct drm_syncobj_timeline_array){ .handles = (uintptr_t)&tl2, .points = (uintptr_t)&five, .count_handles = 1 };
	CHECK(syncobj_ioctl(g, DRM_IOCTL_SYNCOBJ_TIMELINE_SIGNAL, &signal) == 0);
	wait = (struct drm_syncobj_timeline_wait){ .handles = (uintptr_t)&tl2, .points = (uintptr_t)&five, .count_handles = 1,
						   .timeout_nsec = now_ns() + 20000000 };
	CHECK(syncobj_ioctl(g, DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT, &wait) == -ETIME);
	finished = submitted;
	wait.timeout_nsec = now_ns() + 1000000000;
	CHECK(syncobj_ioctl(g, DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT, &wait) == 0);

	/* 300 waits on pending points of one ring: one dependency, the latest fence, and nothing dropped. */
	static struct drm_amdgpu_cs_chunk_syncobj waits[300];
	for (int k = 0; k < 300; k++) {
		uint32_t h;

		CHECK(syncobj_new(g, false, 0, false, &h) == 0);
		point5 = (struct drm_amdgpu_cs_chunk_syncobj){ .handle = h, .point = 1 };
		CHECK(cs(g, &submit) == 0);
		waits[k] = (struct drm_amdgpu_cs_chunk_syncobj){ .handle = h, .point = 1 };
	}
	uint64_t latest = GPUD_FENCE(0, submitted);
	struct drm_amdgpu_cs_chunk many[2] = { chunks[0], { .chunk_id = AMDGPU_CHUNK_ID_SYNCOBJ_TIMELINE_WAIT,
		.length_dw = sizeof(waits) / 4, .chunk_data = (uintptr_t)waits } };
	uint64_t many_ptrs[2] = { (uintptr_t)&many[0], (uintptr_t)&many[1] };
	union drm_amdgpu_cs dependent = { .in = { .num_chunks = 2, .chunks = (uintptr_t)many_ptrs } };
	CHECK(cs(g, &dependent) == 0);
	CHECK(last_ndeps == 1 && last_dep == latest);
	finished = submitted;

	printf("gpud-channel-test: %d checks passed\n", checks);
	return 0;
}
