/* SPDX-License-Identifier: MIT */
/* The kernel configuration Display Core sees, force-included into each of its files. */
#ifndef GPUD_DC_CONFIG_H
#define GPUD_DC_CONFIG_H
/* gpud is a userspace process: SSE is always usable, so the FPU sections are empty (dc_dm_services.c). */
#define CONFIG_DRM_AMD_DC_FP 1
/* From display/Makefile. */
#define BUILD_FEATURE_TIMING_SYNC 0
/* The kernel checks this after optimization, and bw_fixed.h depends on that. */
#define BUILD_BUG_ON(c) ((void)sizeof(c))
#endif
