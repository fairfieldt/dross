// SPDX-License-Identifier: MIT
/* What Van Gogh's graphics engine is doing, for a ring that has stopped finishing work. The offsets are GC 10.3's. */
#include "amdgpu.h"
#include "soc15_common.h"
#include "soc15.h"
#include "gc/gc_10_3_0_offset.h"

void gpud_vangogh_stall_status(struct amdgpu_device *adev)
{
#define REG(name) { #name, SOC15_REG_OFFSET(GC, 0, mm##name) }
	const struct { const char *name; u32 reg; } regs[] = {
		REG(GRBM_STATUS), REG(GRBM_STATUS2), REG(GRBM_STATUS_SE0), REG(GRBM_STATUS_SE1),
		REG(CP_STAT), REG(CP_BUSY_STAT), REG(CP_STALLED_STAT1), REG(CP_STALLED_STAT2), REG(CP_STALLED_STAT3),
		REG(CP_ME_CNTL), REG(CP_ME_HEADER_DUMP), REG(CP_PFP_HEADER_DUMP), REG(CP_CE_HEADER_DUMP),
		REG(CP_RB0_RPTR), REG(CP_RB0_WPTR), REG(CP_RB_VMID),
		REG(CP_IB1_BASE_HI), REG(CP_IB1_BASE_LO), REG(CP_IB1_BUFSZ),
		REG(CP_IB2_BASE_HI), REG(CP_IB2_BASE_LO), REG(CP_IB2_BUFSZ), REG(CP_IB2_OFFSET),
		REG(COMPUTE_PGM_HI), REG(COMPUTE_PGM_LO), REG(COMPUTE_DISPATCH_INITIATOR),
		REG(GCVM_L2_PROTECTION_FAULT_STATUS), REG(GCVM_L2_PROTECTION_FAULT_ADDR_HI32),
		REG(GCVM_L2_PROTECTION_FAULT_ADDR_LO32), REG(RLC_STAT),
	};
#undef REG

	for (unsigned i = 0; i < ARRAY_SIZE(regs); i++)
		lkpi_log(LKPI_WARN, "  %-36s %#010x\n", regs[i].name, RREG32(regs[i].reg));
}
