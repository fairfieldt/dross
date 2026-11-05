/* SPDX-License-Identifier: MIT */
/* GMC helpers for fixed BO placement. Register/allocation algorithms below
 * follow amdgpu_gmc.c (Linux 7.3, Copyright Advanced Micro Devices, Inc.). */
#include "amdgpu.h"
#include "amdgpu_atomfirmware.h"
#include "soc15_common.h"
#include <uapi/linux/kfd_ioctl.h>

/* Linux amdgpu_hdp.c. NBIO programs the remap before GMC enables the GART. */
void amdgpu_hdp_generic_flush(struct amdgpu_device *adev, struct amdgpu_ring *ring)
{
	u32 reg = (adev->rmmio_remap.reg_offset + KFD_MMIO_REMAP_HDP_MEM_FLUSH_CNTL) >> 2;
	if (!ring || !ring->funcs->emit_wreg) {
		WREG32(reg, 0);
		if (adev->nbio.funcs->get_memsize) adev->nbio.funcs->get_memsize(adev);
	} else amdgpu_ring_emit_wreg(ring, reg, 0);
}

/* gpud tracks jobs by its capability clients, without Linux task-info objects. */
struct amdgpu_task_info *amdgpu_vm_get_task_info_pasid(struct amdgpu_device *adev, u32 pasid) { return NULL; }
void amdgpu_vm_print_task_info(struct amdgpu_device *adev, struct amdgpu_task_info *info) { BUG_ON(info); }
void amdgpu_vm_put_task_info(struct amdgpu_task_info *info) { BUG_ON(info); }

int amdgpu_gmc_handle_retry_fault(struct amdgpu_device *adev, struct amdgpu_iv_entry *entry,
				u64 addr, u32 cam, u32 node, bool write)
{
	/* gpud uses pinned, resident mappings. Faults cannot demand-page memory. */
	dev_err(adev->dev, "unexpected retry fault: VMID %u at %#llx\n", entry->vmid, (unsigned long long)addr);
	return -EOPNOTSUPP;
}

int amdgpu_umc_process_ecc_irq(struct amdgpu_device *adev, struct amdgpu_irq_src *source,
			    struct amdgpu_iv_entry *entry)
{
	dev_err(adev->dev, "unsupported UMC ECC interrupt\n");
	return -EOPNOTSUPP;
}

int amdgpu_gmc_ras_sw_init(struct amdgpu_device *adev)
{
	/* The accepted Van Gogh path has no RAS blocks. Do not advertise a
	 * successful RAS initialization for an ASIC with one. */
	return (adev->umc.ras || adev->mmhub.ras) ? -EOPNOTSUPP : 0;
}

int amdgpu_gmc_get_vram_info(struct amdgpu_device *adev, int *width, int *type, int *vendor)
{
	if (adev->flags & AMD_IS_APU)
		return amdgpu_atomfirmware_get_integrated_system_info(adev, width, type, vendor);
	return amdgpu_atomfirmware_get_vram_info(adev, width, type, vendor);
}

void amdgpu_gmc_fw_reg_write_reg_wait(struct amdgpu_device *adev,
				    u32 reg0, u32 reg1, u32 ref, u32 mask, u32 inst)
{
	BUG_ON(inst || adev->enable_mes);
	struct amdgpu_kiq *kiq = &adev->gfx.kiq[inst];
	struct amdgpu_ring *ring = &kiq->ring;
	unsigned long flags;
	u32 seq;
	spin_lock_irqsave(&kiq->ring_lock, flags);
	if (!ring->sched.ready || amdgpu_ring_alloc(ring, 32)) abort();
	amdgpu_ring_emit_reg_write_reg_wait(ring, reg0, reg1, ref, mask);
	seq = ++ring->fence_drv.sync_seq;
	amdgpu_ring_emit_fence(ring, ring->fence_drv.gpu_addr, seq, 0);
	amdgpu_ring_commit(ring);
	/* Keep the lock while polling: no later KIQ fence can overwrite the
	 * completion before this synchronous register operation observes it. */
	u64 deadline = lkpi_ktime_ns() + 100000000;
	while ((s32)(le32_to_cpu(READ_ONCE(*ring->fence_drv.cpu_addr)) - seq) < 0) {
		if (lkpi_ktime_ns() >= deadline) {
			dev_err(adev->dev, "KIQ register wait timed out: %#x / %#x\n", reg0, reg1);
			abort();
		}
		udelay(1);
	}
	spin_unlock_irqrestore(&kiq->ring_lock, flags);
}

int amdgpu_gmc_allocate_vm_inv_eng(struct amdgpu_device *adev)
{
	u32 engines[AMDGPU_MAX_VMHUBS] = {0};
	unsigned i;
	if (adev->enable_mes || adev->sdma.has_page_queue)
		return -EOPNOTSUPP;
	for_each_set_bit(i, adev->vmhubs_mask, AMDGPU_MAX_VMHUBS)
		engines[i] = 0x1fff3; /* Linux: firmware owns 2/3; GART owns 17. */
	for (i = 0; i < adev->num_rings; i++) {
		struct amdgpu_ring *ring = adev->rings[i];
		if (ring->vm_hub >= AMDGPU_MAX_VMHUBS || !engines[ring->vm_hub])
			return -EINVAL;
		ring->vm_inv_eng = __builtin_ctz(engines[ring->vm_hub]);
		engines[ring->vm_hub] &= ~(1U << ring->vm_inv_eng);
	}
	return 0;
}

void amdgpu_gmc_set_vm_fault_masks(struct amdgpu_device *adev, int type, bool enable)
{
	struct amdgpu_vmhub *hub = &adev->vmhub[type];
	u32 i, tmp, reg;
	for (i = 0; i < 16; i++) {
		reg = hub->vm_context0_cntl + hub->ctx_distance * i;
		tmp = type == AMDGPU_GFXHUB(0) ? RREG32_SOC15_IP(GC, reg) : RREG32_SOC15_IP(MMHUB, reg);
		tmp = enable ? tmp | hub->vm_cntx_cntl_vm_fault : tmp & ~hub->vm_cntx_cntl_vm_fault;
		if (type == AMDGPU_GFXHUB(0)) WREG32_SOC15_IP(GC, reg, tmp);
		else WREG32_SOC15_IP(MMHUB, reg, tmp);
	}
}

void amdgpu_gmc_agp_location(struct amdgpu_device *adev, struct amdgpu_gmc *mc)
{
	const u64 align = 1ULL << 34, mask = ~(align - 1);
	u64 before, after;
	if (mc->fb_start > mc->gart_start) {
		before = (mc->fb_start & mask) - ALIGN(mc->gart_end + 1, align);
		after = mc->mc_mask + 1 - ALIGN(mc->fb_end + 1, align);
	} else {
		before = mc->fb_start & mask;
		after = (mc->gart_start & mask) - ALIGN(mc->fb_end + 1, align);
	}
	if (before > after) {
		mc->agp_start = (mc->fb_start - before) & mask;
		mc->agp_size = before;
	} else {
		mc->agp_start = ALIGN(mc->fb_end + 1, align);
		mc->agp_size = after;
	}
	mc->agp_end = mc->agp_start + mc->agp_size - 1;
}

/* Linux amdgpu_irq.c client names, indexed by the hardware's five-bit ID. */
const char *soc15_ih_clientid_name[] = {
	"IH", "SDMA2 or ACP", "ATHUB", "BIF", "SDMA3 or DCE", "SDMA4 or ISP", "VMC1 or PCIE0", "RLC",
	"SDMA0", "SDMA1", "SE0SH", "SE1SH", "SE2SH", "SE3SH", "VCN1 or UVD1", "THM",
	"VCN or UVD", "SDMA5 or VCE0", "VMC", "SDMA6 or XDMA", "GRBM_CP", "ATS", "ROM_SMUIO", "DF",
	"SDMA7 or VCE1", "PWR", "reserved", "UTCL2", "EA", "UTCL2LOG", "MP0", "MP1"
};
