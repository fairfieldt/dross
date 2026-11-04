/* SPDX-License-Identifier: MIT */
/* Fixed resident SDMA queues. Helpers follow Linux 7.3 amdgpu_sdma.c;
 * Copyright Advanced Micro Devices, Inc. (MIT). No KFD/MES/sysfs scheduler. */
#include "amdgpu.h"

uint amdgpu_sdma_phase_quantum;

struct amdgpu_sdma_instance *amdgpu_sdma_get_instance_from_ring(struct amdgpu_ring *ring)
{
	for (unsigned i = 0; i < ring->adev->sdma.num_instances; i++)
		if (ring == &ring->adev->sdma.instance[i].ring || ring == &ring->adev->sdma.instance[i].page)
			return &ring->adev->sdma.instance[i];
	return NULL;
}

int amdgpu_sdma_get_index_from_ring(struct amdgpu_ring *ring, u32 *index)
{
	for (unsigned i = 0; i < ring->adev->sdma.num_instances; i++)
		if (ring == &ring->adev->sdma.instance[i].ring || ring == &ring->adev->sdma.instance[i].page) {
			*index = i;
			return 0;
		}
	return -EINVAL;
}

u64 amdgpu_sdma_get_csa_mc_addr(struct amdgpu_ring *ring, unsigned vmid)
{
	/* Context save/preemption is not enabled by gpud's fixed queues. */
	return 0;
}

int amdgpu_sdma_init_microcode(struct amdgpu_device *adev, u32 instance, bool duplicate)
{
	const struct sdma_firmware_header_v1_0 *hdr;
	struct amdgpu_sdma_instance *sdma = &adev->sdma.instance[0];
	int r;
	if (adev->asic_type != CHIP_VANGOGH || amdgpu_ip_version(adev, SDMA0_HWIP, 0) != IP_VERSION(5, 2, 1) ||
	    adev->sdma.num_instances != 1 || instance || !duplicate || adev->firmware.load_type != AMDGPU_FW_LOAD_DIRECT)
		return -EOPNOTSUPP;
	r = amdgpu_ucode_request(adev, &sdma->fw, AMDGPU_UCODE_REQUIRED, "amdgpu/vangogh_sdma.bin");
	if (r) goto fail;
	if (sdma->fw->size < sizeof(*hdr)) { r = -EINVAL; goto fail; }
	hdr = (const void *)sdma->fw->data;
	u32 size = le32_to_cpu(hdr->header.ucode_size_bytes);
	u32 offset = le32_to_cpu(hdr->header.ucode_array_offset_bytes);
	u32 header_size = le32_to_cpu(hdr->header.header_size_bytes);
	if (le16_to_cpu(hdr->header.header_version_major) != 1 || le16_to_cpu(hdr->header.header_version_minor) != 0 ||
	    le16_to_cpu(hdr->header.ip_version_major) != 5 || le16_to_cpu(hdr->header.ip_version_minor) != 2 ||
	    header_size < sizeof(*hdr) || offset < header_size || (offset & 3) || !size || (size & 3) ||
	    (u64)offset + size > sdma->fw->size) { r = -EINVAL; goto fail; }
	sdma->fw_version = le32_to_cpu(hdr->header.ucode_version);
	sdma->feature_version = le32_to_cpu(hdr->ucode_feature_version);
	sdma->burst_nop = sdma->feature_version >= 20;
	dev_info(adev->dev, "SDMA firmware version %u, feature %u, %u bytes\n", sdma->fw_version, sdma->feature_version, size);
	return 0;
fail:
	amdgpu_ucode_release(&sdma->fw);
	return r;
}

void amdgpu_sdma_destroy_inst_ctx(struct amdgpu_device *adev, bool duplicate)
{
	for (unsigned i = 0; i < adev->sdma.num_instances; i++) {
		amdgpu_ucode_release(&adev->sdma.instance[i].fw);
		if (duplicate) break;
	}
}

void amdgpu_ucode_print_sdma_hdr(const struct common_firmware_header *hdr) { (void)hdr; }
void amdgpu_hdp_flush(struct amdgpu_device *adev, struct amdgpu_ring *ring) { amdgpu_device_flush_hdp(adev, ring); }
int amdgpu_sdma_sysfs_reset_mask_init(struct amdgpu_device *adev) { return 0; }
void amdgpu_sdma_sysfs_reset_mask_fini(struct amdgpu_device *adev) { }
int amdgpu_sdma_reset_engine(struct amdgpu_device *adev, u32 instance, bool queue) { return -EOPNOTSUPP; }
void amdgpu_amdkfd_suspend(struct amdgpu_device *adev, bool processes) { }
int amdgpu_amdkfd_resume(struct amdgpu_device *adev, bool processes) { return 0; }

void amdgpu_gfx_off_ctrl(struct amdgpu_device *adev, bool enable)
{
	/* Linux returns immediately unless PP_GFXOFF_MASK is enabled. gpud has
	 * not enabled SMU-managed GFXOFF; do not silently accept that feature. */
	BUG_ON(adev->pm.pp_feature & PP_GFXOFF_MASK);
}

u32 gpud_rreg_no_kiq(struct amdgpu_device *adev, u32 reg)
{
	BUG_ON(adev->gfx.kiq[0].ring.sched.ready || adev->enable_mes);
	return amdgpu_device_rreg(adev, reg, 0);
}

void amdgpu_mm_wdoorbell64(struct amdgpu_device *adev, u32 index, u64 value)
{
	BUG_ON(!adev->doorbell.cpu_addr || (index & 1) || (u64)index * 4 + 8 > adev->doorbell.size);
	writeq(value, &adev->doorbell.cpu_addr[index]);
}

void amdgpu_mm_wdoorbell(struct amdgpu_device *adev, u32 index, u32 value)
{
	BUG_ON(!adev->doorbell.cpu_addr || (u64)index * 4 + 4 > adev->doorbell.size);
	writel(value, &adev->doorbell.cpu_addr[index]);
}

/* amdgpu_reg_access.c: NBIO's port namespace is indexed in bytes. */
u32 amdgpu_device_pcie_port_rreg(struct amdgpu_device *adev, u32 reg)
{
	u32 index = adev->nbio.funcs->get_pcie_port_index_offset(adev);
	u32 data = adev->nbio.funcs->get_pcie_port_data_offset(adev), value;
	spin_lock(&adev->reg.pcie.lock);
	WREG32(index, reg * 4); RREG32(index);
	value = RREG32(data);
	spin_unlock(&adev->reg.pcie.lock);
	return value;
}

void amdgpu_device_pcie_port_wreg(struct amdgpu_device *adev, u32 reg, u32 value)
{
	u32 index = adev->nbio.funcs->get_pcie_port_index_offset(adev);
	u32 data = adev->nbio.funcs->get_pcie_port_data_offset(adev);
	spin_lock(&adev->reg.pcie.lock);
	WREG32(index, reg * 4); RREG32(index);
	WREG32(data, value); RREG32(data);
	spin_unlock(&adev->reg.pcie.lock);
}

/* amdgpu_rlc.c's safe-mode protocol, with no register access when all GFX
 * gating features are disabled (the current Van Gogh bring-up policy). */
void amdgpu_gfx_rlc_enter_safe_mode(struct amdgpu_device *adev, int xcc)
{
	u64 gating = AMD_CG_SUPPORT_GFX_CGCG | AMD_CG_SUPPORT_GFX_MGCG | AMD_CG_SUPPORT_GFX_3D_CGCG;
	if (!(adev->cg_flags & gating) || adev->gfx.rlc.in_safe_mode[xcc]) return;
	BUG_ON(!adev->gfx.rlc.funcs || !adev->gfx.rlc.funcs->is_rlc_enabled);
	if (!adev->gfx.rlc.funcs->is_rlc_enabled(adev)) return;
	adev->gfx.rlc.funcs->set_safe_mode(adev, xcc);
	adev->gfx.rlc.in_safe_mode[xcc] = true;
}

void amdgpu_gfx_rlc_exit_safe_mode(struct amdgpu_device *adev, int xcc)
{
	u64 gating = AMD_CG_SUPPORT_GFX_CGCG | AMD_CG_SUPPORT_GFX_MGCG | AMD_CG_SUPPORT_GFX_3D_CGCG;
	if (!(adev->cg_flags & gating) || !adev->gfx.rlc.in_safe_mode[xcc]) return;
	BUG_ON(!adev->gfx.rlc.funcs || !adev->gfx.rlc.funcs->is_rlc_enabled);
	if (!adev->gfx.rlc.funcs->is_rlc_enabled(adev)) return;
	adev->gfx.rlc.funcs->unset_safe_mode(adev, xcc);
	adev->gfx.rlc.in_safe_mode[xcc] = false;
}

void amdgpu_ring_reset_helper_begin(struct amdgpu_ring *ring, struct amdgpu_fence *fence)
{
	/* Queue reset/replay is not advertised or enabled by the native path. */
	dev_err(ring->adev->dev, "queue reset/replay is unavailable\n");
	abort();
}
int amdgpu_ring_reset_helper_end(struct amdgpu_ring *ring, struct amdgpu_fence *fence) { return -EOPNOTSUPP; }
