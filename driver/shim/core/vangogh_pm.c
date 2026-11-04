/* SPDX-License-Identifier: MIT */
/*
 * Copyright 2020 Advanced Micro Devices, Inc.
 *
 * Permission is hereby granted, free of charge, to any person obtaining a
 * copy of this software and associated documentation files (the "Software"),
 * to deal in the Software without restriction, including without limitation
 * the rights to use, copy, modify, merge, publish, distribute, sublicense,
 * and/or sell copies of the Software, and to permit persons to whom the
 * Software is furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in
 * all copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.  IN NO EVENT SHALL
 * THE COPYRIGHT HOLDER(S) OR AUTHOR(S) BE LIABLE FOR ANY CLAIM, DAMAGES OR
 * OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE,
 * ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR
 * OTHER DEALINGS IN THE SOFTWARE.
 *
 */

/*
 * Van Gogh's platform firmware owns voltage, fan and thermal control. This
 * adapter uses the Linux 7.3-rc7 SMU v1 mailbox protocol, firmware table
 * definitions and vangogh_ppt.c AUTO limits. No firmware-defined power or
 * thermal limits are increased. GFXOFF remains disabled: direct register
 * access and the current queue lifetime do not implement its wake protocol.
 */
#include "amdgpu.h"
#include "vangogh_pm.h"
#include "soc15_common.h"
#include "mp/mp_11_0_offset.h"
#include "smu_v11_5_ppsmc.h"
#include "smu_v11_5_pmfw.h"

struct vangogh_pm {
	struct amdgpu_device *adev;
	struct amdgpu_bo *table_bo;
	u64 table_addr;
	void *table_cpu;
	DpmClocks_t clocks;
	SmuMetrics_t metrics;
	SmuMetrics_legacy_t legacy;
	u32 interface_version;
	u64 features, metrics_time;
	bool transfer_pending;
	bool suspended;
};

_Static_assert(sizeof(DpmClocks_t) <= PAGE_SIZE, "SMU clock table exceeds BO");
_Static_assert(sizeof(SmuMetrics_t) <= PAGE_SIZE, "SMU metrics table exceeds BO");
_Static_assert(sizeof(SmuMetrics_legacy_t) <= PAGE_SIZE, "legacy SMU metrics exceeds BO");

/* Callers hold pm.mutex for the entire multi-message operation, including the
 * shared transfer buffer. A timed-out command is never followed by another
 * write until firmware acknowledges it. Each mailbox wait is at most 100 ms.
 */
static u32 wait_response(struct amdgpu_device *adev)
{
	u32 response;
	u64 deadline = lkpi_ktime_ns() + 100000000;
	do {
		response = RREG32_SOC15(MP1, 0, mmMP1_SMN_C2PMSG_90);
		if (response) break;
		udelay(1);
	} while (lkpi_ktime_ns() < deadline);
	return response;
}

static int message(struct amdgpu_device *adev, u32 msg, u32 arg, u32 *value)
{
	u32 response = wait_response(adev);
	if (!response) return -ETIMEDOUT;
	WREG32_SOC15(MP1, 0, mmMP1_SMN_C2PMSG_90, 0);
	WREG32_SOC15(MP1, 0, mmMP1_SMN_C2PMSG_82, arg);
	WREG32_SOC15(MP1, 0, mmMP1_SMN_C2PMSG_66, msg);
	response = wait_response(adev);
	if (response != PPSMC_Result_OK) {
		dev_err(adev->dev, "SMU: message %#x argument %#x response %#x\n", msg, arg, response);
		if (!response) return -ETIMEDOUT;
		if (response == PPSMC_Result_UnknownCmd) return -EOPNOTSUPP;
		if (response == PPSMC_Result_CmdRejectedBusy) return -EBUSY;
		return -EIO;
	}
	if (value) *value = RREG32_SOC15(MP1, 0, mmMP1_SMN_C2PMSG_82);
	return 0;
}

int gpud_vangogh_smu_probe(struct amdgpu_device *adev)
{
	u32 clock;
	int r;
	if (amdgpu_ip_version(adev, MP1_HWIP, 0) != IP_VERSION(11, 5, 0)) return -EINVAL;
	mutex_lock(&adev->pm.mutex);
	r = message(adev, PPSMC_MSG_GetSmuVersion, 0, &adev->pm.fw_version);
	if (!r) r = message(adev, PPSMC_MSG_GetGfxclkFrequency, 0, &clock);
	if (!r) dev_info(adev->dev, "SMU: firmware %#x, GFX %u MHz; power status %#x\n",
		adev->pm.fw_version, clock, RREG32(adev->reg_offset[SMUIO_HWIP][0][0] + 0xc5));
	mutex_unlock(&adev->pm.mutex);
	return r;
}

static int read_table(struct vangogh_pm *pm, u32 id, void *dst, size_t bytes)
{
	pm->transfer_pending = true;
	int r = message(pm->adev, PPSMC_MSG_TransferTableSmu2Dram, id, NULL);
	/* On timeout the firmware may still own the buffer. Keep it pinned
	 * until an acknowledgement is observed or the machine is reset. */
	if (r != -ETIMEDOUT) pm->transfer_pending = false;
	if (r) return r;
	amdgpu_device_invalidate_hdp(pm->adev, NULL);
	memcpy(dst, pm->table_cpu, bytes);
	return 0;
}

static void free_table(struct vangogh_pm *pm)
{
	if (pm->transfer_pending && !wait_response(pm->adev)) {
		dev_err(pm->adev->dev, "SMU: transfer still pending; refusing to release its buffer\n");
		abort();
	}
	amdgpu_bo_free_kernel(&pm->table_bo, &pm->table_addr, &pm->table_cpu);
}

static int read_metrics(struct vangogh_pm *pm)
{
	u64 now = lkpi_ktime_ns();
	int r;
	if (pm->metrics_time && now - pm->metrics_time < 10000000) return 0;
	/* Firmware interface v3 replaced the legacy eight-core metrics layout. */
	if (pm->interface_version < SMU13_DRIVER_IF_VERSION)
		r = read_table(pm, TABLE_SMU_METRICS, &pm->legacy, sizeof(pm->legacy));
	else
		r = read_table(pm, TABLE_SMU_METRICS, &pm->metrics, sizeof(pm->metrics));
	if (!r) pm->metrics_time = now;
	return r;
}

/* Values and units match vangogh_read_sensor. The caller holds pm.mutex. */
static int read_sensor(void *handle, int idx, void *data, int *size)
{
	struct vangogh_pm *pm = handle;
	u32 value;
	int r;
	if (!data || !size || *size < sizeof(value)) return -EINVAL;
	r = read_metrics(pm);
	if (r) return r;
	if (pm->interface_version < SMU13_DRIVER_IF_VERSION) {
		SmuMetrics_legacy_t *m = &pm->legacy;
		switch (idx) {
		case AMDGPU_PP_SENSOR_GFX_SCLK: value = m->GfxclkFrequency * 100; break;
		case AMDGPU_PP_SENSOR_GFX_MCLK: value = m->MemclkFrequency * 100; break;
		case AMDGPU_PP_SENSOR_GPU_TEMP: value = m->GfxTemperature * 10; break;
		case AMDGPU_PP_SENSOR_GPU_LOAD: value = m->GfxActivity / 100; break;
		case AMDGPU_PP_SENSOR_GPU_AVG_POWER: value = m->CurrentSocketPower; break;
		case AMDGPU_PP_SENSOR_VDDGFX: value = m->Voltage[2]; break;
		case AMDGPU_PP_SENSOR_VDDNB: value = m->Voltage[1]; break;
		default: return -EOPNOTSUPP;
		}
	} else {
		SmuMetricsTable_t *m = &pm->metrics.Current;
		switch (idx) {
		case AMDGPU_PP_SENSOR_GFX_SCLK: value = m->GfxclkFrequency * 100; break;
		case AMDGPU_PP_SENSOR_GFX_MCLK: value = m->MemclkFrequency * 100; break;
		case AMDGPU_PP_SENSOR_GPU_TEMP: value = m->GfxTemperature * 10; break;
		case AMDGPU_PP_SENSOR_GPU_LOAD: value = m->GfxActivity; break;
		case AMDGPU_PP_SENSOR_GPU_AVG_POWER: value = pm->metrics.Average.CurrentSocketPower; break;
		case AMDGPU_PP_SENSOR_GPU_INPUT_POWER: value = m->CurrentSocketPower; break;
		case AMDGPU_PP_SENSOR_VDDGFX: value = m->Voltage[2]; break;
		case AMDGPU_PP_SENSOR_VDDNB: value = m->Voltage[1]; break;
		default: return -EOPNOTSUPP;
		}
	}
	memcpy(data, &value, sizeof(value));
	*size = sizeof(value);
	return 0;
}

static const struct amd_pm_funcs pm_funcs = { .read_sensor = read_sensor };

static void dump_metric(struct amdgpu_device *adev, const char *tag,
			const SmuMetricsTable_t *m)
{
	/* Clock/voltage units and raw metrics follow vangogh_get_gpu_metrics_v2_4.
	 * Leave activity/power/sample fields raw rather than inventing conversions. */
	dev_info(adev->dev, "SMU snapshot %s: gfx_MHz=%u soc_MHz=%u mem_MHz=%u activity_raw=%u vddgfx_mV=%u vddsoc_mV=%u socket_power_raw=%u gfx_power_raw=%u gfx_current_raw=%u temp_mC=%u throttler_raw=%#x\n",
		tag, m->GfxclkFrequency, m->SocclkFrequency, m->MemclkFrequency,
		m->GfxActivity, m->Voltage[2], m->Voltage[1], m->CurrentSocketPower,
		m->Power[2], m->Current[2], m->GfxTemperature * 10, m->ThrottlerStatus);
}

/* Diagnostic queries only: Linux vangogh_emit_clk_levels uses 0x1b for its
 * current GFX clock while the sensor uses Current.GfxclkFrequency. Compare
 * both without assuming either reports an independently measured clock.
 * The existing mutex covers four mailbox requests and their shared table.
 * Each response wait is bounded to 100 ms; abort this snapshot on any error.
 */
void gpud_vangogh_pm_dump(struct amdgpu_device *adev)
{
	struct vangogh_pm *pm = adev->powerplay.pp_handle;
	u32 clock, low, high;
	const char *stage = "GFX frequency query";
	int r;
	if (adev->asic_type != CHIP_VANGOGH || !pm || !adev->pm.dpm_enabled) return;
	mutex_lock(&adev->pm.mutex);
	if (pm->suspended) goto done;
	r = message(adev, PPSMC_MSG_GetGfxclkFrequency, 0, &clock); if (r) goto failed;
	stage = "feature low query";
	r = message(adev, PPSMC_MSG_GetEnabledSmuFeatures, 0, &low); if (r) goto failed;
	stage = "feature high query";
	r = message(adev, PPSMC_MSG_GetEnabledSmuFeatures, 1, &high); if (r) goto failed;
	stage = "metrics query";
	pm->metrics_time = 0;
	r = read_metrics(pm); if (r) goto failed;
	dev_info(adev->dev, "SMU snapshot: gfx_query_MHz=%u features=%#llx interface=%u host_monotonic_ns=%llu\n",
		clock, (unsigned long long)(((u64)high << 32) | low), pm->interface_version,
		(unsigned long long)pm->metrics_time);
	if (pm->interface_version < SMU13_DRIVER_IF_VERSION) {
		const SmuMetrics_legacy_t *m = &pm->legacy;
		dev_info(adev->dev, "SMU snapshot legacy: gfx_MHz=%u soc_MHz=%u mem_MHz=%u activity_raw=%u vddgfx_mV=%u vddsoc_mV=%u socket_power_raw=%u gfx_power_raw=%u gfx_current_raw=%u temp_mC=%u throttler_raw=%#x; no average table\n",
			m->GfxclkFrequency, m->SocclkFrequency, m->MemclkFrequency,
			m->GfxActivity, m->Voltage[2], m->Voltage[1], m->CurrentSocketPower,
			m->Power[2], m->Current[2], m->GfxTemperature * 10, m->ThrottlerStatus);
	} else {
		dump_metric(adev, "current", &pm->metrics.Current);
		dump_metric(adev, "average", &pm->metrics.Average);
		dev_info(adev->dev, "SMU snapshot: sample_start_raw=%u sample_stop_raw=%u\n",
			pm->metrics.SampleStartTime, pm->metrics.SampleStopTime);
	}
	goto done;
failed:
	dev_err(adev->dev, "SMU snapshot unavailable at %s: %d\n", stage, r);
done:
	mutex_unlock(&adev->pm.mutex);
}

static int validate_clocks(const DpmClocks_t *c)
{
	if (!c->MinGfxClk || c->MinGfxClk > c->MaxGfxClk || c->MaxGfxClk > 10000 ||
	    !c->NumDfPstatesEnabled || c->NumDfPstatesEnabled > NUM_FCLK_DPM_LEVELS ||
	    !c->NumSocClkLevelsEnabled || c->NumSocClkLevelsEnabled > NUM_SOCCLK_DPM_LEVELS)
		return -EINVAL;
	for (unsigned i = 0; i < c->NumDfPstatesEnabled; i++)
		if (!c->DfPstateTable[i].memclk || !c->DfPstateTable[i].fclk) return -EINVAL;
	return 0;
}

void gpud_vangogh_pm_clock_info(struct amdgpu_device *adev, struct drm_amdgpu_info_device *d)
{
	struct vangogh_pm *pm = adev->powerplay.pp_handle;
	if (!adev->pm.dpm_enabled || !pm) return;
	d->min_engine_clock = (u64)pm->clocks.MinGfxClk * 1000;
	d->max_engine_clock = (u64)pm->clocks.MaxGfxClk * 1000;
	d->min_memory_clock = UINT64_MAX;
	d->max_memory_clock = 0;
	for (unsigned i = 0; i < pm->clocks.NumDfPstatesEnabled; i++) {
		u64 clock = (u64)pm->clocks.DfPstateTable[i].memclk * 1000;
		d->min_memory_clock = min(d->min_memory_clock, clock);
		d->max_memory_clock = max(d->max_memory_clock, clock);
	}
}

int gpud_vangogh_pm_init(struct amdgpu_device *adev)
{
	struct vangogh_pm *pm = calloc(1, sizeof(*pm));
	u32 low, high, clock, temp;
	int r, size = sizeof(u32);
	if (!pm) return -ENOMEM;
	pm->adev = adev;
	mutex_lock(&adev->pm.mutex);
	r = message(adev, PPSMC_MSG_GetDriverIfVersion, 0, &pm->interface_version);
	if (r) goto fail;
	r = message(adev, PPSMC_MSG_GetEnabledSmuFeatures, 0, &low); if (r) goto fail;
	r = message(adev, PPSMC_MSG_GetEnabledSmuFeatures, 1, &high); if (r) goto fail;
	pm->features = ((u64)high << 32) | low;
	dev_info(adev->dev, "SMU: driver interface %u, enabled features %#llx\n",
		pm->interface_version, (unsigned long long)pm->features);
	/* Van Gogh has no EnableAllSmuFeatures message: the platform starts DPM.
	 * Reject disabled firmware rather than marking a fixed clock as DPM. */
	if (!(pm->features & (1ULL << FEATURE_GFX_DPM_BIT))) { r = -EOPNOTSUPP; goto fail; }
	r = amdgpu_bo_create_kernel(adev, PAGE_SIZE, PAGE_SIZE, AMDGPU_GEM_DOMAIN_VRAM,
		&pm->table_bo, &pm->table_addr, &pm->table_cpu);
	if (r) goto fail;
	r = message(adev, PPSMC_MSG_SetDriverDramAddrHigh, upper_32_bits(pm->table_addr), NULL);
	if (r) goto fail;
	r = message(adev, PPSMC_MSG_SetDriverDramAddrLow, lower_32_bits(pm->table_addr), NULL);
	if (r) goto fail;
	r = read_table(pm, TABLE_DPMCLOCKS, &pm->clocks, sizeof(pm->clocks)); if (r) goto fail;
	r = validate_clocks(&pm->clocks); if (r) goto fail;
	/* Restore AUTO GFX bounds from the board's own table. Firmware still
	 * chooses voltage/frequency and enforces the platform power budget. */
	r = message(adev, PPSMC_MSG_SetHardMinGfxClk, pm->clocks.MinGfxClk, NULL); if (r) goto fail;
	r = message(adev, PPSMC_MSG_SetSoftMaxGfxClk, pm->clocks.MaxGfxClk, NULL); if (r) goto fail;
	r = read_sensor(pm, AMDGPU_PP_SENSOR_GFX_SCLK, &clock, &size); if (r) goto fail;
	r = read_sensor(pm, AMDGPU_PP_SENSOR_GPU_TEMP, &temp, &size); if (r) goto fail;
	dev_info(adev->dev, "SMU: AUTO GFX %u-%u MHz; current %u MHz, %u mC\n",
		pm->clocks.MinGfxClk, pm->clocks.MaxGfxClk, clock / 100, temp);
	adev->powerplay.pp_handle = pm;
	adev->powerplay.pp_funcs = &pm_funcs;
	adev->pm.dpm_enabled = true;
	mutex_unlock(&adev->pm.mutex);
	return 0;
fail:
	dev_err(adev->dev, "SMU: power management initialization failed %d\n", r);
	free_table(pm);
	mutex_unlock(&adev->pm.mutex);
	free(pm);
	return r;
}

void gpud_vangogh_pm_fini(struct amdgpu_device *adev)
{
	struct vangogh_pm *pm = adev->powerplay.pp_handle;
	if (!pm) return;
	mutex_lock(&adev->pm.mutex);
	adev->pm.dpm_enabled = false;
	adev->powerplay.pp_handle = NULL;
	adev->powerplay.pp_funcs = NULL;
	/* The SMU only writes this buffer in response to a table request. */
	free_table(pm);
	mutex_unlock(&adev->pm.mutex);
	free(pm);
}

int gpud_vangogh_pm_suspend(struct amdgpu_device *adev)
{
	struct vangogh_pm *pm = adev->powerplay.pp_handle;
	int r = 0;
	if (!pm || pm->suspended) return -EINVAL;
	mutex_lock(&adev->pm.mutex);
	if (pm->transfer_pending && !wait_response(adev)) { r = -ETIMEDOUT; goto done; }
	pm->transfer_pending = false;
	/* vangogh_notify_rlc_state: prevent SMU from talking to a halted RLC.
	 * The resume autoload restores RLC; Linux sends no matching ON message. */
	if (adev->pm.fw_version >= 0x043f1700)
		r = message(adev, PPSMC_MSG_RlcPowerNotify, 0, NULL);
	if (!r) {
		pm->suspended = true;
		pm->metrics_time = 0;
		adev->pm.dpm_enabled = false;
	}
done:
	mutex_unlock(&adev->pm.mutex);
	return r;
}

int gpud_vangogh_pm_resume(struct amdgpu_device *adev)
{
	struct vangogh_pm *pm = adev->powerplay.pp_handle;
	u32 low, high;
	int r;
	if (!pm || !pm->suspended) return -EINVAL;
	mutex_lock(&adev->pm.mutex);
	r = message(adev, PPSMC_MSG_GetEnabledSmuFeatures, 0, &low); if (r) goto done;
	r = message(adev, PPSMC_MSG_GetEnabledSmuFeatures, 1, &high); if (r) goto done;
	pm->features = ((u64)high << 32) | low;
	if (!(pm->features & (1ULL << FEATURE_GFX_DPM_BIT))) { r = -EOPNOTSUPP; goto done; }
	r = message(adev, PPSMC_MSG_SetDriverDramAddrHigh, upper_32_bits(pm->table_addr), NULL); if (r) goto done;
	r = message(adev, PPSMC_MSG_SetDriverDramAddrLow, lower_32_bits(pm->table_addr), NULL); if (r) goto done;
	r = read_table(pm, TABLE_DPMCLOCKS, &pm->clocks, sizeof(pm->clocks)); if (r) goto done;
	r = validate_clocks(&pm->clocks); if (r) goto done;
	r = message(adev, PPSMC_MSG_SetHardMinGfxClk, pm->clocks.MinGfxClk, NULL); if (r) goto done;
	r = message(adev, PPSMC_MSG_SetSoftMaxGfxClk, pm->clocks.MaxGfxClk, NULL); if (r) goto done;
	pm->metrics_time = 0;
	r = read_metrics(pm); if (r) goto done;
	pm->suspended = false;
	adev->pm.dpm_enabled = true;
	dev_info(adev->dev, "SMU: resumed AUTO GFX %u-%u MHz\n", pm->clocks.MinGfxClk, pm->clocks.MaxGfxClk);
done:
	mutex_unlock(&adev->pm.mutex);
	return r;
}
