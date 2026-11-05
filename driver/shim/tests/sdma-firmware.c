/* SPDX-License-Identifier: MIT */
/* CPU-only firmware intake: reject bad layouts before any register write. */
#include "amdgpu.h"
#include <assert.h>
#include <sys/stat.h>
#include <unistd.h>
extern const char *lkpi_firmware_dir;

static void write_file(const char *path, const void *data, size_t size)
{
	FILE *file = fopen(path, "wb");
	assert(file && fwrite(data, 1, size, file) == size && fclose(file) == 0);
}

int main(int argc, char **argv)
{
	assert(argc == 2);
	FILE *file = fopen(argv[1], "rb");
	assert(file && fseek(file, 0, SEEK_END) == 0);
	long size = ftell(file);
	assert(size > 48 && size < (1 << 20) && fseek(file, 0, SEEK_SET) == 0);
	u8 *data = malloc(size), *copy = malloc(size);
	assert(data && copy && fread(data, 1, size, file) == (size_t)size && fclose(file) == 0);
	char dir[] = "/tmp/deck-sdma-fw.XXXXXX", child[128], path[160];
	assert(mkdtemp(dir));
	snprintf(child, sizeof(child), "%s/amdgpu", dir); assert(mkdir(child, 0700) == 0);
	snprintf(path, sizeof(path), "%s/vangogh_sdma.bin", child);
	lkpi_firmware_dir = dir;
	struct amdgpu_device *adev = calloc(1, sizeof(*adev));
	assert(adev);
	adev->asic_type = CHIP_VANGOGH;
	adev->ip_versions[SDMA0_HWIP][0] = IP_VERSION(5, 2, 1);
	adev->sdma.num_instances = 1;
	adev->firmware.load_type = AMDGPU_FW_LOAD_DIRECT;
	write_file(path, data, size);
	assert(amdgpu_sdma_init_microcode(adev, 0, true) == 0);
	assert(adev->sdma.instance[0].fw_version == 70 && adev->sdma.instance[0].feature_version == 52);
	assert(adev->sdma.instance[0].burst_nop);
	amdgpu_sdma_destroy_inst_ctx(adev, true);
	for (int i = 0; i < 6; i++) {
		memcpy(copy, data, size);
		struct sdma_firmware_header_v1_0 *hdr = (void *)copy;
		size_t bytes = size;
		switch (i) {
		case 0: bytes = 8; break;
		case 1: hdr->header.size_bytes = cpu_to_le32(size - 1); break;
		case 2: hdr->header.header_version_major = cpu_to_le16(2); break;
		case 3: hdr->header.ip_version_major = cpu_to_le16(10); break;
		case 4: hdr->header.ucode_array_offset_bytes = cpu_to_le32(257); break;
		case 5: hdr->header.ucode_size_bytes = cpu_to_le32(size); break;
		}
		write_file(path, copy, bytes);
		assert(amdgpu_sdma_init_microcode(adev, 0, true) < 0);
		assert(!adev->sdma.instance[0].fw);
	}
	assert(unlink(path) == 0 && rmdir(child) == 0 && rmdir(dir) == 0);
	free(adev); free(data); free(copy);
	puts("SDMA firmware: captured image accepted; six invalid layouts rejected");
	return 0;
}
