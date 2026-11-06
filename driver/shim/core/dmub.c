/* SPDX-License-Identifier: MIT */
/*
 * Display microcontroller (DMUB) lifetime for Van Gogh, following Linux 7.3-rc7
 * amdgpu_dm_dmub.c dm_dmub_sw_init and dm_dmub_hw_init. The firmware's encoder,
 * transmitter and pixel-clock services are required for display bring-up: the
 * Deck VBIOS has no command tables for them. PSP loads the instructions; this
 * file owns the service, its memory windows and the start and stop order.
 */
#include "amdgpu.h"
#include "amdgpu_ucode.h"
#include "dmub/dmub_srv.h"
#include "gpud_core.h"
#include "soc15_common.h"

#define DMCUB_FIRMWARE "amdgpu/vangogh_dmcub.bin"

static struct {
	const struct firmware *fw;
	struct dmub_srv srv;
	struct dmub_srv_fb_info fb;
	struct amdgpu_bo *bo;
	u64 gpu;
	void *cpu;
	bool created, running;
} dmub;

static uint32_t reg_read(void *ctx, uint32_t address)
{
	struct amdgpu_device *adev = ctx;
	return RREG32(address);
}

static void reg_write(void *ctx, uint32_t address, uint32_t value)
{
	struct amdgpu_device *adev = ctx;
	WREG32(address, value);
}

/* Before PSP starts: PSP loads every firmware in the ucode table. A missing file
 * leaves the firmware display untouched, as on images without it. */
int gpud_dmub_request(struct amdgpu_device *adev)
{
	int r = amdgpu_ucode_request(adev, &dmub.fw, AMDGPU_UCODE_OPTIONAL, DMCUB_FIRMWARE);
	if (r) {
		dev_info(adev->dev, "DMUB: %s not loaded (%d)\n", DMCUB_FIRMWARE, r);
		dmub.fw = NULL;
		return 0;
	}
	adev->firmware.ucode[AMDGPU_UCODE_ID_DMCUB].ucode_id = AMDGPU_UCODE_ID_DMCUB;
	adev->firmware.ucode[AMDGPU_UCODE_ID_DMCUB].fw = dmub.fw;
	return 0;
}

static int create(struct amdgpu_device *adev)
{
	static enum dmub_window_memory_type types[DMUB_WINDOW_TOTAL];
	const struct dmcub_firmware_header_v1_0 *hdr = (const void *)dmub.fw->data;
	const u8 *base = dmub.fw->data + le32_to_cpu(hdr->header.ucode_array_offset_bytes);
	u32 inst = le32_to_cpu(hdr->inst_const_bytes), bss = le32_to_cpu(hdr->bss_data_bytes);
	struct dmub_srv_create_params create_params = {
		.user_ctx = adev,
		.funcs = { .reg_read = reg_read, .reg_write = reg_write },
		.asic = DMUB_ASIC_DCN301,
	};
	struct dmub_srv_fw_meta_info_params meta_params = {
		.inst_const_size = inst - PSP_HEADER_BYTES_256,
		.bss_data_size = bss,
		.fw_inst_const = base + PSP_HEADER_BYTES_256,
		.fw_bss_data = bss ? base + inst : NULL,
	};
	struct dmub_fw_meta_info meta;
	struct dmub_srv_region_info regions;
	enum dmub_status meta_status;
	int r;
	if (inst <= PSP_HEADER_BYTES_256) return -EINVAL;
	for (unsigned i = 0; i < DMUB_WINDOW_TOTAL; i++) types[i] = DMUB_WINDOW_MEMORY_TYPE_FB;
	if (dmub_srv_create(&dmub.srv, &create_params) != DMUB_STATUS_OK) return -EINVAL;
	meta_status = dmub_srv_get_fw_meta_info_from_raw_fw(&meta_params, &meta);
	struct dmub_srv_region_params region_params = {
		.inst_const_size = meta_params.inst_const_size,
		.bss_data_size = bss,
		.vbios_size = adev->bios_size,
		.fw_inst_const = meta_params.fw_inst_const,
		.fw_bss_data = meta_params.fw_bss_data,
		.window_memory_type = types,
		.fw_info = meta_status == DMUB_STATUS_OK ? &meta : NULL,
	};
	if (dmub_srv_calc_region_info(&dmub.srv, &region_params, &regions) != DMUB_STATUS_OK) return -EINVAL;
	r = amdgpu_bo_create_kernel(adev, regions.fb_size, PAGE_SIZE, AMDGPU_GEM_DOMAIN_VRAM,
		&dmub.bo, &dmub.gpu, &dmub.cpu);
	if (r) return r;
	struct dmub_srv_memory_params memory = {
		.cpu_fb_addr = dmub.cpu,
		.gpu_fb_addr = dmub.gpu,
		.region_info = &regions,
		.window_memory_type = types,
	};
	if (dmub_srv_calc_mem_info(&dmub.srv, &memory, &dmub.fb) != DMUB_STATUS_OK) return -EINVAL;
	dmub.created = true;
	return 0;
}

/* After PSP, GMC and the engines: the windows address retained VRAM through GMC. */
int gpud_dmub_start(struct amdgpu_device *adev)
{
	union dmub_fw_boot_status boot = {0};
	bool supported = false;
	int r;
	if (!dmub.fw) return 0;
	if (!dmub.created) {
		r = create(adev);
		if (r) return r;
	}
	if (dmub_srv_has_hw_support(&dmub.srv, &supported) != DMUB_STATUS_OK || !supported) return -ENODEV;
	if (dmub_srv_hw_reset(&dmub.srv) != DMUB_STATUS_OK) return -EIO;
	const struct dmcub_firmware_header_v1_0 *hdr = (const void *)dmub.fw->data;
	u32 bss = le32_to_cpu(hdr->bss_data_bytes);
	if (bss)
		memcpy(dmub.fb.fb[DMUB_WINDOW_2_BSS_DATA].cpu_addr, dmub.fw->data +
			le32_to_cpu(hdr->header.ucode_array_offset_bytes) + le32_to_cpu(hdr->inst_const_bytes), bss);
	memcpy(dmub.fb.fb[DMUB_WINDOW_3_VBIOS].cpu_addr, adev->bios, adev->bios_size);
	static const enum dmub_window_id clear[] = {
		DMUB_WINDOW_4_MAILBOX, DMUB_WINDOW_5_TRACEBUFF, DMUB_WINDOW_6_FW_STATE, DMUB_WINDOW_SHARED_STATE,
	};
	for (unsigned i = 0; i < ARRAY_SIZE(clear); i++)
		memset(dmub.fb.fb[clear[i]].cpu_addr, 0, dmub.fb.fb[clear[i]].size);
	struct dmub_srv_hw_params params = {
		.fb_info = &dmub.fb,
		.soc_fb_info = { .fb_base = adev->gmc.fb_start, .fb_offset = adev->vm_manager.vram_base_offset },
	};
	if (dmub_srv_hw_init(&dmub.srv, &params) != DMUB_STATUS_OK) return -EIO;
	enum dmub_status loaded = dmub_srv_wait_for_auto_load(&dmub.srv, 100000);
	dmub_srv_get_fw_boot_status(&dmub.srv, &boot);
	dev_info(adev->dev, "DMUB: firmware %#x started, load status %d, boot status %#x\n",
		le32_to_cpu(hdr->header.ucode_version), loaded, boot.all);
	if (loaded != DMUB_STATUS_OK) {
		dmub_srv_hw_reset(&dmub.srv);
		return -ETIMEDOUT;
	}
	dmub.running = true;
	return 0;
}

/* For Display Core, while the firmware runs. */
struct dmub_srv *gpud_dmub_service(void)
{
	return dmub.running ? &dmub.srv : NULL;
}

/* Before PSP and GMC stop, while the windows are still reachable. */
void gpud_dmub_stop(struct amdgpu_device *adev)
{
	if (!dmub.running) return;
	gpud_dc_suspend();
	dmub.running = false;
	if (dmub_srv_hw_reset(&dmub.srv) != DMUB_STATUS_OK) dev_err(adev->dev, "DMUB: stop failed\n");
}
