/* SPDX-License-Identifier: MIT */
/* MMIO page offsets used by Linux's NBIO hardware code; no KFD API is exposed. */
#ifndef GPUD_KFD_MMIO_OFFSETS_H
#define GPUD_KFD_MMIO_OFFSETS_H
enum {
	KFD_MMIO_REMAP_HDP_MEM_FLUSH_CNTL = 0,
	KFD_MMIO_REMAP_HDP_REG_FLUSH_CNTL = 4,
};
#endif
