/* SPDX-License-Identifier: MIT */
/* Read-only bridge to Linux's unmodified NBIO block. Engine setup is separate. */
#include "amdgpu.h"
#include "gpud_core.h"
#include "nbio_v7_2.h"
#include "nbio/nbio_7_2_0_offset.h"
#include "gfxhub_v2_1.h"
#include "mmhub_v2_3.h"
#include "gc/gc_10_3_0_offset.h"
#include "mmhub/mmhub_2_3_0_offset.h"

struct probe_context { bool failed; u64 allowed; };

static u32 probe_read(struct amdgpu_device *adev, u32 reg, u32 flags, u32 hwip, u32 instance)
{
	struct probe_context *ctx = adev->gpud;
	u64 offset = (u64)reg * 4;
	if (flags || hwip >= 64 || !(ctx->allowed & (1ULL << hwip)) || instance || offset + 4 > adev->rmmio_size) {
		ctx->failed = true;
		return ~0U;
	}
	return readl((u8 *)adev->rmmio + offset);
}

static void probe_write(struct amdgpu_device *adev, u32 reg, u32 value, u32 flags, u32 hwip, u32 instance)
{
	/* An unexpected write fails the probe without touching hardware. */
	((struct probe_context *)adev->gpud)->failed = true;
}

static const struct amdgpu_rlc_reg_funcs probe_access = { probe_read, probe_write };

int gpud_nbio_probe(void *mmio, size_t length, const u32 *bases, size_t count,
		   u32 version, struct gpud_nbio_info *out)
{
	struct amdgpu_device *adev;
	struct probe_context ctx = { .allowed = 1ULL << NBIO_HWIP };
	const struct amdgpu_nbio_funcs *f = &nbio_v7_2_funcs;
	if (!mmio || ((uintptr_t)mmio & 3) || !bases || !out || count < 6 || count > 16 ||
	    version != IP_VERSION(7, 2, 0))
		return -EINVAL;
	/* Validate the two direct-read sums in 64 bits before the hardware macros
	 * add their 32-bit segment/register operands. Offset queries do no I/O. */
	if (((u64)bases[regRCC_DEV0_EPF0_0_RCC_CONFIG_MEMSIZE_BASE_IDX] + regRCC_DEV0_EPF0_0_RCC_CONFIG_MEMSIZE) * 4 + 4 > length ||
	    ((u64)bases[regRCC_STRAP0_RCC_DEV0_EPF0_STRAP0_BASE_IDX] + regRCC_STRAP0_RCC_DEV0_EPF0_STRAP0) * 4 + 4 > length)
		return -ERANGE;
	adev = calloc(1, sizeof(*adev));
	if (!adev)
		return -ENOMEM;
	adev->rmmio = mmio;
	adev->rmmio_size = length;
	adev->reg_offset[NBIO_HWIP][0] = (u32 *)bases;
	adev->ip_versions[NBIO_HWIP][0] = version;
	adev->gfx.rlc.reg_funcs = &probe_access;
	adev->gpud = &ctx;
	*out = (struct gpud_nbio_info) {
		.memsize = f->get_memsize(adev), .revision = f->get_rev_id(adev),
		.hdp_request = f->get_hdp_flush_req_offset(adev), .hdp_done = f->get_hdp_flush_done_offset(adev),
		.pcie_index = f->get_pcie_index_offset(adev), .pcie_data = f->get_pcie_data_offset(adev),
		.port_index = f->get_pcie_port_index_offset(adev), .port_data = f->get_pcie_port_data_offset(adev),
	};
	free(adev);
	return ctx.failed ? -EIO : 0;
}

int gpud_vangogh_hub_probe(void *mmio, size_t length,
	const u32 *gc, size_t gc_count, const u32 *mm, size_t mm_count,
	struct gpud_hub_info *out)
{
	struct amdgpu_device *adev;
	struct probe_context ctx = { .allowed = 1ULL << GC_HWIP };
	struct amdgpu_vmhub *g, *m;
	if (!mmio || ((uintptr_t)mmio & 3) || !gc || !mm || !out || gc_count != 3 || mm_count != 3)
		return -EINVAL;
#define FITS(bases, reg) (((u64)(bases)[reg##_BASE_IDX] + (reg)) * 4 + 4 <= length)
	if (!FITS(gc, mmGCMC_VM_FB_LOCATION_BASE) || !FITS(gc, mmGCMC_VM_FB_OFFSET) ||
	    !FITS(gc, mmGCVM_CONTEXT0_PAGE_TABLE_BASE_ADDR_LO32) ||
	    !FITS(mm, mmMMVM_CONTEXT0_PAGE_TABLE_BASE_ADDR_LO32))
		return -ERANGE;
#undef FITS
	adev = calloc(1, sizeof(*adev));
	if (!adev)
		return -ENOMEM;
	adev->rmmio = mmio;
	adev->rmmio_size = length;
	adev->reg_offset[GC_HWIP][0] = (u32 *)gc;
	adev->reg_offset[MMHUB_HWIP][0] = (u32 *)mm;
	adev->ip_versions[GC_HWIP][0] = IP_VERSION(10, 3, 1);
	adev->ip_versions[MMHUB_HWIP][0] = IP_VERSION(2, 3, 0);
	adev->gfx.rlc.reg_funcs = &probe_access;
	adev->gpud = &ctx;
	/* These init methods populate CPU-side offsets and fault masks only. The
	 * read/write callbacks make any future unexpected hardware write fail. */
	gfxhub_v2_1_funcs.init(adev);
	mmhub_v2_3_funcs.init(adev);
	g = &adev->vmhub[AMDGPU_GFXHUB(0)];
	m = &adev->vmhub[AMDGPU_MMHUB0(0)];
	*out = (struct gpud_hub_info) {
		.framebuffer = gfxhub_v2_1_funcs.get_fb_location(adev),
		.physical = gfxhub_v2_1_funcs.get_mc_fb_offset(adev),
		.gfx_pt = g->ctx0_ptb_addr_lo32, .mm_pt = m->ctx0_ptb_addr_lo32,
		.gfx_req = g->vm_inv_eng0_req, .mm_req = m->vm_inv_eng0_req,
		.gfx_fault = g->vm_l2_pro_fault_status, .mm_fault = m->vm_l2_pro_fault_status,
	};
	free(adev);
	return ctx.failed ? -EIO : 0;
}
