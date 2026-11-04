/* SPDX-License-Identifier: MIT */
/* CPU-only checks for the Deck's GFX10.3 queue geometry and firmware intake. */
#include "amdgpu.h"
#include <assert.h>
extern int gpud_vangogh_gfx_firmware(const char *, const void *, size_t);
extern int amdgpu_gfx_mec_queue_to_bit(struct amdgpu_device *, int, int, int);
extern void amdgpu_queue_mask_bit_to_mec_queue(struct amdgpu_device *, int, int *, int *, int *);

int main(int argc, char **argv)
{
	assert(argc == 2);
	struct amdgpu_device *adev = calloc(1, sizeof(*adev));
	assert(adev);
	adev->ip_versions[GC_HWIP][0] = IP_VERSION(10, 3, 1);
	adev->gfx.me.num_me = 1; adev->gfx.me.num_pipe_per_me = 2; adev->gfx.me.num_queue_per_pipe = 2;
	adev->gfx.mec.num_mec = 2; adev->gfx.mec.num_pipe_per_mec = 4; adev->gfx.mec.num_queue_per_pipe = 4;
	adev->gfx.num_gfx_rings = 2; adev->gfx.num_compute_rings = 8; adev->gfx.xcc_mask = 1;
	amdgpu_gfx_graphics_queue_acquire(adev);
	amdgpu_gfx_compute_queue_acquire(adev);
	assert(adev->gfx.num_gfx_rings == 2 && adev->gfx.me.queue_bitmap[0] == 3);
	assert(bitmap_weight(adev->gfx.mec_bitmap[0].queue_bitmap, AMDGPU_MAX_COMPUTE_QUEUES) == 8);
	assert(adev->gfx.mec_bitmap[0].queue_bitmap[0] == 0x3333);
	for (int i = 0; i < 32; i++) {
		int me, pipe, q;
		amdgpu_queue_mask_bit_to_mec_queue(adev, i, &me, &pipe, &q);
		assert(amdgpu_gfx_mec_queue_to_bit(adev, me, pipe, q) == i);
		assert(amdgpu_gfx_is_mec_queue_enabled(adev, 0, me, pipe, q) == (me == 0 && q < 2));
	}
	assert(amdgpu_gfx_mec_queue_to_bit(adev, 1, 1, 0) == 20);
	assert(!test_bit(20, adev->gfx.mec_bitmap[0].queue_bitmap));
	/* The Linux bitmap scans 128 bits even though Van Gogh exposes 32. */
	set_bit(127, adev->gfx.mec_bitmap[0].queue_bitmap);
	assert(bitmap_weight(adev->gfx.mec_bitmap[0].queue_bitmap, AMDGPU_MAX_COMPUTE_QUEUES) == 9);
	const char *names[] = {"pfp", "me", "ce", "mec", "mec2", "rlc"};
	for (unsigned i = 0; i < ARRAY_SIZE(names); i++) {
		char path[512], name[64];
		snprintf(name, sizeof(name), "amdgpu/vangogh_%s.bin", names[i]);
		snprintf(path, sizeof(path), "%s/vangogh_%s.bin", argv[1], names[i]);
		FILE *f = fopen(path, "rb"); assert(f && !fseek(f, 0, SEEK_END));
		long size = ftell(f); assert(size > 156 && !fseek(f, 0, SEEK_SET));
		u8 *data = malloc(size), *copy = malloc(size);
		assert(data && copy && fread(data, 1, size, f) == size && !fclose(f));
		assert(!gpud_vangogh_gfx_firmware(name, data, size));
		for (int fault = 0; fault < 7; fault++) {
			memcpy(copy, data, size);
			struct common_firmware_header *h = (void *)copy;
			size_t bytes = size;
			switch (fault) {
			case 0: bytes = 8; break;
			case 1: h->size_bytes--; break;
			case 2: h->ip_version_major = cpu_to_le16(9); break;
			case 3: h->header_version_minor = cpu_to_le16(5); break;
			case 4: h->ucode_array_offset_bytes = cpu_to_le32(size); break;
			case 5: h->ucode_size_bytes = cpu_to_le32(size); break;
			case 6:
				if (i == 5) ((struct rlc_firmware_header_v2_1 *)copy)->save_restore_list_srm_offset_bytes = cpu_to_le32(size);
				else ((struct gfx_firmware_header_v1_0 *)copy)->jt_size = cpu_to_le32(size);
			}
			assert(gpud_vangogh_gfx_firmware(name, copy, bytes) == -EINVAL);
		}
		free(copy); free(data);
	}
	free(adev);
	puts("GFX10.3 queues: two GFX, eight compute, KIQ queue 20; six firmware images and 42 rejected layouts passed");
}
