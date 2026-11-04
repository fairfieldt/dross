/* SPDX-License-Identifier: MIT */
/* Read-only bridge to Linux's unmodified NBIO block. Engine setup is separate. */
#include "amdgpu.h"
#include "gpud_core.h"
#include "nbio_v7_2.h"
#include "nbio/nbio_7_2_0_offset.h"

struct probe_context { bool failed; };

static u32 probe_read(struct amdgpu_device *adev, u32 reg, u32 flags, u32 hwip, u32 instance)
{
	struct probe_context *ctx = adev->gpud;
	u64 offset = (u64)reg * 4;
	if (flags || hwip != NBIO_HWIP || instance || offset + 4 > adev->rmmio_size) {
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
	struct probe_context ctx = { 0 };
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
