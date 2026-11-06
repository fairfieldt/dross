/* SPDX-License-Identifier: MIT */
/*
 * What Display Core calls in its display manager (dc/dm_services.h, dc/dm_helpers.h) for the LCD Deck's one eDP link.
 * Follows Linux 7.3-rc7 amdgpu_dm_helpers.c and amdgpu_dm_services.c where those do real work on this path. MST,
 * audio, HDCP, tests and DPIA are not used here and report failure or do nothing, as DC allows for a plain eDP panel.
 */
#include "amdgpu.h"
#include "dm_services.h"
#include "dm_helpers.h"
#include "dc.h"
#include "dc_dmub_srv.h"
#include "gpud_core.h"
#include "gpud_edid.h"
#include "inc/link_service.h"

/* ---- registers ---- */

static uint32_t cgs_read(struct cgs_device *cgs, unsigned offset)
{
	struct amdgpu_device *adev = gpud_dc_adev();
	(void)cgs;
	return RREG32(offset);
}

static void cgs_write(struct cgs_device *cgs, unsigned offset, uint32_t value)
{
	struct amdgpu_device *adev = gpud_dc_adev();
	(void)cgs;
	WREG32(offset, value);
}

/* Only other ASICs' audio and SMC paths use the indirect spaces. */
static uint32_t cgs_read_ind(struct cgs_device *cgs, enum cgs_ind_reg space, unsigned index)
{
	lkpi_log(LKPI_ERR, "DC: indirect read %d:%#x\n", space, index);
	return 0;
}

static void cgs_write_ind(struct cgs_device *cgs, enum cgs_ind_reg space, unsigned index, uint32_t value)
{
	lkpi_log(LKPI_ERR, "DC: indirect write %d:%#x\n", space, index);
}

static const struct cgs_ops cgs_ops = {
	.read_register = cgs_read,
	.write_register = cgs_write,
	.read_ind_register = cgs_read_ind,
	.write_ind_register = cgs_write_ind,
};
struct cgs_device gpud_dc_cgs = { .ops = &cgs_ops };

uint32_t dm_read_reg_func(const struct dc_context *ctx, uint32_t address, const char *func_name)
{
	return cgs_read_register(ctx->cgs_device, address);
}

void dm_write_reg_func(const struct dc_context *ctx, uint32_t address, uint32_t value, const char *func_name)
{
	cgs_write_register(ctx->cgs_device, address, value);
}

/* ---- floating point: always usable in a process, so these only count ---- */

static __thread int fpu_depth;

void dc_fpu_begin(const char *function_name, const int line) { fpu_depth++; }
void dc_fpu_end(const char *function_name, const int line) { fpu_depth--; }
bool dc_is_fp_enabled(void) { return fpu_depth > 0; }
void dc_assert_fp_enabled(void) { WARN_ON(fpu_depth < 1); }

/* ---- memory ---- */

struct allocation {
	struct allocation *next;
	struct amdgpu_bo *bo;
	void *cpu;
};
static struct allocation *allocations;

void *dm_helpers_allocate_gpu_mem(struct dc_context *ctx, enum dc_gpu_mem_alloc_type type, size_t size, long long *addr)
{
	struct allocation *a = calloc(1, sizeof(*a));
	u64 gpu = 0;
	if (!a) return NULL;
	if (amdgpu_bo_create_kernel(ctx->driver_context, size, PAGE_SIZE,
			type == DC_MEM_ALLOC_TYPE_GART ? AMDGPU_GEM_DOMAIN_GTT : AMDGPU_GEM_DOMAIN_VRAM,
			&a->bo, &gpu, &a->cpu)) {
		free(a);
		return NULL;
	}
	a->next = allocations;
	allocations = a;
	*addr = gpu;
	return a->cpu;
}

void dm_helpers_free_gpu_mem(struct dc_context *ctx, enum dc_gpu_mem_alloc_type type, void *mem)
{
	for (struct allocation **p = &allocations; *p; p = &(*p)->next) {
		struct allocation *a = *p;
		if (a->cpu != mem) continue;
		*p = a->next;
		amdgpu_bo_free_kernel(&a->bo, NULL, NULL);
		free(a);
		return;
	}
	lkpi_log(LKPI_ERR, "DC: free of unknown GPU memory %p\n", mem);
}

/* ---- AUX ---- */

/* One bus transaction carries at most 16 bytes. DC bounds the retries inside each one. */
#define AUX_CHUNK 16

static bool dpcd_transfer(const struct dc_link *link, uint32_t address, uint8_t *data, uint32_t size, bool write)
{
	while (size) {
		uint32_t n = min_t(uint32_t, size, AUX_CHUNK);
		struct aux_payload payload = { .write = write, .address = address, .length = n, .data = data };
		if (!link->dc->link_srv->aux_transfer_with_retries_no_mutex(link->ddc, &payload)) return false;
		address += n;
		data += n;
		size -= n;
	}
	return true;
}

bool dm_helpers_dp_read_dpcd(struct dc_context *ctx, const struct dc_link *link, uint32_t address, uint8_t *data,
	uint32_t size)
{
	return dpcd_transfer(link, address, data, size, false);
}

bool dm_helpers_dp_write_dpcd(struct dc_context *ctx, const struct dc_link *link, uint32_t address,
	const uint8_t *data, uint32_t size)
{
	return dpcd_transfer(link, address, (uint8_t *)data, size, true);
}

bool dm_helpers_is_dp_sink_present(struct dc_link *link)
{
	return dc_link_is_dp_sink_present(link);
}

/* ---- EDID ---- */

#define EDID_I2C_ADDRESS 0x50
#define EDID_BLOCK 128
#define EDID_READS 5

static bool read_edid_block(struct dc_link *link, unsigned block, uint8_t *data)
{
	uint8_t offset = block * EDID_BLOCK;
	return link->dc->link_srv->query_ddc_data(link->ddc, EDID_I2C_ADDRESS, &offset, 1, data, EDID_BLOCK);
}

enum dc_edid_status dm_helpers_read_local_edid(struct dc_context *ctx, struct dc_link *link, struct dc_sink *sink)
{
	enum dc_edid_status status = EDID_NO_RESPONSE;
	if (!link->aux_mode) return EDID_NO_RESPONSE;
	if (link->dc->hwss.prepare_ddc) link->dc->hwss.prepare_ddc(link);
	/* As in Linux, a bad read is tried again; the panel has only the base block. */
	for (unsigned i = 0; i < EDID_READS; i++) {
		if (!read_edid_block(link, 0, sink->dc_edid.raw_edid)) {
			status = EDID_NO_RESPONSE;
			continue;
		}
		sink->dc_edid.length = EDID_BLOCK;
		status = dm_helpers_parse_edid_caps(link, &sink->dc_edid, &sink->edid_caps);
		if (status != EDID_BAD_CHECKSUM && status != EDID_NO_RESPONSE) break;
	}
	if (status != EDID_OK) lkpi_log(LKPI_ERR, "DC: EDID read status %d\n", status);
	return status;
}

enum dc_edid_status dm_helpers_parse_edid_caps(struct dc_link *link, const struct dc_edid *edid,
	struct dc_edid_caps *caps)
{
	struct gpud_edid parsed;
	int r;
	if (!caps || !edid) return EDID_BAD_INPUT;
	r = gpud_edid_parse(edid->raw_edid, edid->length, &parsed);
	if (r == -1 || r == -2) return EDID_BAD_CHECKSUM;
	caps->manufacturer_id = parsed.manufacturer;
	caps->product_id = parsed.product;
	caps->serial_number = parsed.serial;
	caps->manufacture_week = parsed.week;
	caps->manufacture_year = parsed.year;
	caps->analog = !parsed.digital;
	strscpy((char *)caps->display_name, parsed.name, sizeof(caps->display_name));
	caps->speaker_flags = DEFAULT_SPEAKER_LOCATION;
	return EDID_OK;
}

void dm_helpers_init_panel_settings(struct dc_context *ctx, struct dc_panel_config *config, struct dc_sink *sink)
{
	config->pps.extra_t3_ms = sink->edid_caps.panel_patch.extra_t3_ms;
	config->pps.extra_t7_ms = sink->edid_caps.panel_patch.extra_t7_ms;
	config->pps.extra_delay_backlight_off = sink->edid_caps.panel_patch.extra_delay_backlight_off;
	config->pps.extra_post_t7_ms = 0;
	config->pps.extra_pre_t11_ms = 0;
	config->pps.extra_t12_ms = sink->edid_caps.panel_patch.extra_t12_ms;
	config->pps.extra_post_OUI_ms = 0;
	config->dsc.disable_dsc_edp = false;
	config->dsc.force_dsc_edp_policy = 0;
}

void dm_helpers_override_panel_settings(struct dc_context *ctx, struct dc_link *link) {}
void dm_helpers_read_mccs_caps(struct dc_context *ctx, struct dc_link *link, struct dc_sink *sink) {}
void dm_helpers_dp_update_branch_info(struct dc_context *ctx, const struct dc_link *link) {}

/* ---- DMUB ---- */

bool dm_execute_dmub_cmd(const struct dc_context *ctx, union dmub_rb_cmd *cmd, enum dm_dmub_wait_type wait_type)
{
	return dc_dmub_srv_cmd_run(ctx->dmub_srv, cmd, wait_type);
}

bool dm_execute_dmub_cmd_list(const struct dc_context *ctx, unsigned int count, union dmub_rb_cmd *cmd,
	enum dm_dmub_wait_type wait_type)
{
	return dc_dmub_srv_cmd_run_list(ctx->dmub_srv, count, cmd, wait_type);
}

/* gpud polls: the only DMUB users on this path wait for their replies. */
bool dm_helpers_dmub_outbox_interrupt_control(struct dc_context *ctx, bool enable) { return false; }

void dm_helpers_dmu_timeout(struct dc_context *ctx)
{
	lkpi_log(LKPI_ERR, "DC: DMUB command timed out\n");
}

void dm_helpers_smu_timeout(struct dc_context *ctx, unsigned int msg_id, unsigned int param, unsigned int timeout_us)
{
	lkpi_log(LKPI_ERR, "DC: SMU message %#x (%#x) timed out after %u us\n", msg_id, param, timeout_us);
}

/* ---- power play: Linux has no table for DCN 3.0.1 either; clocks go through DC's own SMU mailbox ---- */

void dm_pp_get_funcs(struct dc_context *ctx, struct pp_smu_funcs *funcs) {}

bool dm_pp_get_clock_levels_by_type(const struct dc_context *ctx, enum dm_pp_clock_type type,
	struct dm_pp_clock_levels *levels) { return false; }
bool dm_pp_get_clock_levels_by_type_with_latency(const struct dc_context *ctx, enum dm_pp_clock_type type,
	struct dm_pp_clock_levels_with_latency *levels) { return false; }
bool dm_pp_get_clock_levels_by_type_with_voltage(const struct dc_context *ctx, enum dm_pp_clock_type type,
	struct dm_pp_clock_levels_with_voltage *levels) { return false; }
bool dm_pp_notify_wm_clock_changes(const struct dc_context *ctx, struct dm_pp_wm_sets_with_clock_ranges *ranges)
	{ return false; }
bool dm_pp_apply_display_requirements(const struct dc_context *ctx, const struct dm_pp_display_configuration *cfg)
	{ return false; }
bool dm_pp_apply_clock_for_voltage_request(const struct dc_context *ctx, struct dm_pp_clock_for_voltage_req *request)
	{ return false; }

void dm_set_dcn_clocks(struct dc_context *ctx, struct dc_clocks *clks) {}

bool dm_query_extended_brightness_caps(struct dc_context *ctx, enum dm_acpi_display_type display,
	struct dm_acpi_atif_backlight_caps *caps) { return false; }

/* ---- tracing and the rest ---- */

unsigned long long dm_get_elapse_time_in_ns(struct dc_context *ctx, unsigned long long now, unsigned long long then)
{
	return now - then;
}

void dm_perf_trace_timestamp(const char *func_name, unsigned int line, struct dc_context *ctx) {}
void dm_trace_smu_enter(uint32_t msg_id, uint32_t param_in, unsigned int delay, struct dc_context *ctx) {}
void dm_trace_smu_exit(bool success, uint32_t response, struct dc_context *ctx) {}
void dm_dtn_log_begin(struct dc_context *ctx, struct dc_log_buffer_ctx *log_ctx) {}
void dm_dtn_log_append_v(struct dc_context *ctx, struct dc_log_buffer_ctx *log_ctx, const char *msg, ...) {}
void dm_dtn_log_end(struct dc_context *ctx, struct dc_log_buffer_ctx *log_ctx) {}
void dm_acpi_process_phy_transition_interlock(const struct dc_context *ctx,
	struct dm_process_phy_transition_init_params params) {}

/* ---- not used on an eDP link: no MST, I2C-only sinks, DPIA, DSC or compliance tests ---- */

bool dm_helpers_dp_mst_write_payload_allocation_table(struct dc_context *ctx, const struct dc_stream_state *stream,
	struct dc_dp_mst_stream_allocation_table *table, bool enable) { return false; }
void dm_helpers_dp_mst_poll_pending_down_reply(struct dc_context *ctx, const struct dc_link *link) {}
void dm_helpers_dp_mst_clear_payload_allocation_table(struct dc_context *ctx, const struct dc_link *link) {}
enum act_return_status dm_helpers_dp_mst_poll_for_allocation_change_trigger(struct dc_context *ctx,
	const struct dc_stream_state *stream) { return ACT_FAILED; }
void dm_helpers_dp_mst_send_payload_allocation(struct dc_context *ctx, const struct dc_stream_state *stream) {}
void dm_helpers_dp_mst_update_mst_mgr_for_deallocation(struct dc_context *ctx, const struct dc_stream_state *stream) {}
bool dm_helpers_dp_mst_start_top_mgr(struct dc_context *ctx, const struct dc_link *link, bool boot) { return false; }
bool dm_helpers_dp_mst_stop_top_mgr(struct dc_context *ctx, struct dc_link *link) { return false; }
void dm_helpers_dp_mst_update_branch_bandwidth(struct dc_context *ctx, struct dc_link *link) {}
void dm_helpers_mst_enable_stream_features(const struct dc_stream_state *stream) {}
bool dm_helpers_submit_i2c(struct dc_context *ctx, const struct dc_link *link, struct i2c_command *cmd) { return false; }
bool dm_helpers_submit_i2c_over_aux(struct ddc_service *ddc, uint32_t address, uint8_t offset, uint8_t *buffer,
	uint32_t length, bool read) { return false; }
bool dm_helpers_dp_write_dsc_enable(struct dc_context *ctx, const struct dc_stream_state *stream, bool enable)
	{ return false; }
bool dm_helpers_dp_write_hblank_reduction(struct dc_context *ctx, const struct dc_stream_state *stream) { return false; }
bool dm_helpers_dp_handle_test_pattern_request(struct dc_context *ctx, const struct dc_link *link,
	union link_test_pattern pattern, union test_misc params) { return false; }
int dm_helper_dmub_aux_transfer_sync(struct dc_context *ctx, const struct dc_link *link, struct aux_payload *payload,
	enum aux_return_code_type *result) { return -1; }
int dm_helpers_dmub_set_config_sync(struct dc_context *ctx, const struct dc_link *link,
	struct set_config_cmd_payload *payload, enum set_config_status *result) { return -1; }
