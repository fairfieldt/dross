// SPDX-License-Identifier: MIT
/*
 * The adapter's sync files, without a GPU, as RADV uses them for a submit with no command buffers. Build for and run on
 * x86-64 Linux, from this directory:
 *
 *   zig cc -target x86_64-linux-gnu -D__user= -I../linux/include/uapi -iquote ../shim/include test_sync_file.c -o test_sync_file -ldl -lpthread
 */
#include "gpud_drm.c"

#include <assert.h>

static struct gdev *device(void)
{
	struct gdev *g = &devs[0];

	pthread_mutex_init(&g->sync_lock, NULL);
	pthread_cond_init(&g->sync_cond, NULL);
	return g;
}

static uint32_t create(struct gdev *g, bool signaled)
{
	struct drm_syncobj_create c = { .flags = signaled ? DRM_SYNCOBJ_CREATE_SIGNALED : 0 };

	assert(syncobj_ioctl(g, DRM_IOCTL_SYNCOBJ_CREATE, &c) == 0);
	return c.handle;
}

static int export_file(struct gdev *g, uint32_t handle, int *fd)
{
	struct drm_syncobj_handle h = { .handle = handle, .flags = DRM_SYNCOBJ_HANDLE_TO_FD_FLAGS_EXPORT_SYNC_FILE, .fd = -1 };
	int r = syncobj_ioctl(g, DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD, &h);

	*fd = h.fd;
	return r;
}

static int import_file(struct gdev *g, uint32_t handle, int fd)
{
	struct drm_syncobj_handle h = { .handle = handle, .flags = DRM_SYNCOBJ_FD_TO_HANDLE_FLAGS_IMPORT_SYNC_FILE, .fd = fd };

	return syncobj_ioctl(g, DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE, &h);
}

/* Through the exported ioctl, as libsync's sync_merge calls it. */
static int merge(int fd1, int fd2)
{
	struct sync_merge_data data = { .fd2 = fd2, .fence = -1 };
	int r = ioctl(fd1, _IOWR(SYNC_IOC_MAGIC, SYNC_IOC_MERGE_NR, struct sync_merge_data), &data);

	return r < 0 ? -errno : data.fence;
}

int main(void)
{
	struct gdev *g = device();
	int fd, fd2, merged;
	uint64_t fence = 0;
	const uint64_t early = GPUD_FENCE(1, 5), late = GPUD_FENCE(1, 9);

	/* A signalled syncobj copies as signalled, as in vkDeviceWaitIdle before anything was submitted. */
	uint32_t source = create(g, true), target = create(g, false);

	assert(export_file(g, source, &fd) == 0);
	assert(import_file(g, target, fd) == 0);
	assert(syncobj_state(g, target, 0, &fence) == 1);
	close(fd);

	/* One with a fence copies its fence, and is pending on it. */
	syncobj_set_fence(g, source, late);
	assert(export_file(g, source, &fd) == 0);
	assert(import_file(g, target, fd) == 0);
	assert(syncobj_state(g, target, 0, &fence) == 0 && fence == late);
	close(fd);

	/* As the kernel, one with neither has nothing to export. */
	uint32_t empty = create(g, false);

	assert(export_file(g, empty, &fd) == -EINVAL);

	/* Other errors. */
	assert(export_file(g, 999, &fd) == -ENOENT);
	int other = memfd_create("not-a-sync-file", 0);

	assert(import_file(g, target, other) == -EINVAL);

	/* Opaque fds still aren't. */
	struct drm_syncobj_handle opaque = { .handle = source };

	assert(syncobj_ioctl(g, DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD, &opaque) == -EOPNOTSUPP);

	/* Merging on one ring keeps the later fence, either way round. */
	syncobj_set_fence(g, source, early);
	assert(export_file(g, source, &fd) == 0);
	syncobj_set_fence(g, source, late);
	assert(export_file(g, source, &fd2) == 0);
	merged = merge(fd, fd2);
	assert(merged >= 0);
	assert(import_file(g, target, merged) == 0);
	assert(syncobj_state(g, target, 0, &fence) == 0 && fence == late);
	close(merged);
	merged = merge(fd2, fd);
	assert(merged >= 0);
	assert(import_file(g, target, merged) == 0);
	assert(syncobj_state(g, target, 0, &fence) == 0 && fence == late);
	close(merged);
	close(fd);

	/* A signalled one adds nothing to a merge. */
	uint32_t done = create(g, true);

	assert(export_file(g, done, &fd) == 0);
	merged = merge(fd, fd2);
	assert(merged >= 0);
	assert(import_file(g, target, merged) == 0);
	assert(syncobj_state(g, target, 0, &fence) == 0 && fence == late);
	close(merged);
	merged = merge(fd, fd);
	assert(merged >= 0);
	assert(import_file(g, target, merged) == 0);
	assert(syncobj_state(g, target, 0, &fence) == 1);
	close(merged);

	/* Merging what isn't a sync file is left to the real ioctl, and fails there. */
	assert(merge(other, fd) < 0);
	close(fd);
	close(fd2);
	close(other);
	puts("sync files: ok");
	return 0;
}
