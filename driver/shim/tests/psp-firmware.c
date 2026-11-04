/* SPDX-License-Identifier: MIT */
/* CPU-only checks against the Deck's captured PSP and graphics firmware. */
#include "amdgpu.h"
#include <assert.h>
extern int gpud_psp_firmware(const char *, const void *, size_t);
extern int gpud_psp_payload(struct amdgpu_device *, struct amdgpu_firmware_info *, const u8 **, u32 *);

static struct firmware load(const char *dir, const char *stem)
{
	char path[512]; snprintf(path, sizeof(path), "%s/vangogh_%s.bin", dir, stem);
	FILE *f = fopen(path, "rb"); assert(f && !fseek(f, 0, SEEK_END));
	long n = ftell(f); assert(n > 0 && n < (1 << 20) && !fseek(f, 0, SEEK_SET));
	u8 *data = malloc(n); assert(data && fread(data, 1, n, f) == n && !fclose(f));
	return (struct firmware){ .data = data, .size = n };
}

int main(int argc, char **argv)
{
	assert(argc == 2);
	const char *names[] = { "asd", "toc" };
	for (unsigned i = 0; i < ARRAY_SIZE(names); i++) {
		struct firmware fw = load(argv[1], names[i]);
		char name[64]; snprintf(name, sizeof(name), "amdgpu/vangogh_%s.bin", names[i]);
		assert(!gpud_psp_firmware(name, fw.data, fw.size));
		for (int fault = 0; fault < 7; fault++) {
			u8 *data = malloc(fw.size); memcpy(data, fw.data, fw.size);
			struct common_firmware_header *h = (void *)data; size_t n = fw.size;
			switch (fault) {
			case 0: n = 8; break;
			case 1: h->size_bytes--; break;
			case 2: h->header_size_bytes = 0; break;
			case 3: h->header_version_major = cpu_to_le16(2); break;
			case 4: h->ip_version_major = cpu_to_le16(12); break;
			case 5: h->ucode_array_offset_bytes = cpu_to_le32(fw.size); break;
			case 6: h->ucode_size_bytes = cpu_to_le32(fw.size); break;
			}
			assert(gpud_psp_firmware(name, data, n) == -EINVAL); free(data);
		}
		free((void *)fw.data);
	}
	struct amdgpu_device *a = calloc(1, sizeof(*a)); assert(a);
	struct firmware mec = load(argv[1], "mec"), rlc = load(argv[1], "rlc");
	a->firmware.load_type = AMDGPU_FW_LOAD_PSP; a->gfx.rlc_fw = &rlc;
	assert(!amdgpu_gfx_rlc_init_microcode(a, 2, 1));
	struct amdgpu_firmware_info u = { .fw = &mec, .ucode_id = AMDGPU_UCODE_ID_CP_MEC1 };
	const u8 *data; u32 size;
	assert(!gpud_psp_payload(a, &u, &data, &size) && size == 266768 && data == mec.data + 256);
	struct { enum AMDGPU_UCODE_ID id; u32 size, offset; } lists[] = {
		{ AMDGPU_UCODE_ID_RLC_RESTORE_LIST_CNTL, 592, 25344 },
		{ AMDGPU_UCODE_ID_RLC_RESTORE_LIST_GPM_MEM, 1536, 25936 },
		{ AMDGPU_UCODE_ID_RLC_RESTORE_LIST_SRM_MEM, 17896, 27472 },
		{ AMDGPU_UCODE_ID_RLC_G, 25088, 256 },
	};
	for (unsigned i = 0; i < ARRAY_SIZE(lists); i++) {
		u.fw = &rlc; u.ucode_id = lists[i].id;
		assert(!gpud_psp_payload(a, &u, &data, &size) && size == lists[i].size && data == rlc.data + lists[i].offset);
	}
	u.ucode_id = AMDGPU_UCODE_ID_CP_MEC1_JT;
	assert(gpud_psp_payload(a, &u, &data, &size) == -EOPNOTSUPP);
	a->gfx.rlc.save_restore_list_cntl = (u8 *)rlc.data + rlc.size;
	u.ucode_id = AMDGPU_UCODE_ID_RLC_RESTORE_LIST_CNTL;
	assert(gpud_psp_payload(a, &u, &data, &size) == -EINVAL);
	a->gfx.rlc.save_restore_list_cntl = NULL;
	assert(gpud_psp_payload(a, &u, &data, &size) == -EINVAL);
	free(a->gfx.rlc.register_list_format); free(a);
	free((void *)mec.data); free((void *)rlc.data);
	puts("PSP: two captured images, 14 rejected layouts, CP/RLC payload selection and bounds passed");
}
