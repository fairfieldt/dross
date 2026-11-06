/* SPDX-License-Identifier: MIT */
/*
 * The native display manager for the LCD Deck: creates Display Core, hands it the running DMUB service, detects the
 * eDP link and takes over the mode and surface UEFI's GOP left running. Follows the order of Linux 7.3-rc7
 * amdgpu_dm_init and of the first atomic commit, without DRM. Nothing here tears Display Core down: on any failure it
 * stays allocated and idle, and the firmware surface path (dcn.rs) keeps working.
 */
#include "amdgpu.h"
#include "dm_services.h"
#include "dc.h"
#include "dc_dmub_srv.h"
#include "dc_state.h"
#include "dcn20/dcn20_hubp.h"
#include "dc_bios_types.h"
#include "dcn301/dcn301_panel_cntl.h"
#include "dm_helpers.h"
#include "gpud_core.h"
#include "gpud_edid.h"
#include "inc/core_types.h"
#include "mp/mp_11_5_0_offset.h"
#include "vangogh_ip_offset.h"
#include "modules/power/power_helpers.h"
#include "timing_generator.h"
#include <pthread.h>

extern struct cgs_device gpud_dc_cgs;

/* Firmware's only surface on this panel. dcn.rs decodes the same registers. */
#define PANEL_WIDTH 800
#define PANEL_HEIGHT 1280
#define PANEL_PITCH 832
#define PIXEL_FORMAT_ARGB8888 8
/* Everything here is bounded by DC's own loops; these also bound what the rest of gpud waits for. A wake has less, since
 * the caller of GPU resume gives up after 10 s (system-pmcheck). Suspend takes about 50 ms and panel-on about 100 ms. */
#define DC_START_TIMEOUT_MS 10000
#define DC_TEST_TIMEOUT_MS 10000
#define DC_SUSPEND_TIMEOUT_MS 2000
#define DC_WAKE_TIMEOUT_MS 4000
#define DC_WAKE_RETRY_TIMEOUT_MS 3000
#define STACK_BYTES (16 << 20) /* DML keeps big structures on the stack. */
#define FRAME_WAIT_MS 100
/* How long the test holds each state, long enough for a 5 fps camera to see it. */
#define HOLD_MS 2000
#define HOLD_OFF_MS 3000
/* DPCD after training: clock recovery, equalization and symbol lock on both lanes, and lane alignment. */
#define TWO_LANES_TRAINED 0x77

static struct {
	struct amdgpu_device *adev;
	bool enabled, test;
	struct dc *dc;
	struct dc_link *link;
	struct dc_sink *sink;
	struct dc_stream_state *stream;
	struct dc_plane_state *plane;
	struct gpud_edid edid;
	u64 surface;
	unsigned firmware_pipe, firmware_pitch;
	unsigned backlight_percent;
	const char *volatile stage;
	pthread_t thread;
	pthread_mutex_t lock;
	pthread_cond_t wake;
	int (*volatile call)(void);
	bool owner_started, taken;
	volatile bool wedged;
	volatile int result;
	volatile bool done, active, programmed, panel_off;
	bool started;
} dm = { .lock = PTHREAD_MUTEX_INITIALIZER, .wake = PTHREAD_COND_INITIALIZER };

struct amdgpu_device *gpud_dc_adev(void) { return dm.adev; }

void gpud_dc_set_mode(bool enabled, bool test)
{
	dm.enabled = enabled;
	dm.test = test;
}

/* Set from the first plane commit on, even if it or anything later fails: the pitch field may then be Display Core's. */
bool gpud_dc_programmed(void) { return dm.programmed; }

/* What is left on the panel if Display Core stops here. */
static const char *fallback(void)
{
	return dm.panel_off ? "panel is off; a reboot restores it" : "firmware display kept";
}

/* Called instead of code for other ASICs (dc_other_asics.c). On the owner thread, ends it and Display Core with it. */
void gpud_dc_unexpected(const char *name)
{
	lkpi_log(LKPI_ERR, "DC: unexpected call to %s at stage %s\n", name, dm.stage ? dm.stage : "none");
	if (dm.owner_started && pthread_equal(pthread_self(), dm.thread)) {
		lkpi_log(LKPI_ERR, "DC: failed at stage %s; %s\n", dm.stage, fallback());
		dm.wedged = true;
		dm.result = -EIO;
		dm.done = true;
		pthread_exit(NULL);
	}
	abort();
}

static int fail(const char *why)
{
	lkpi_log(LKPI_ERR, "DC: failed at stage %s: %s; %s\n", dm.stage, why, fallback());
	return -EIO;
}

/* Find firmware's surface while its registers are untouched. All four HUBPs are readable: gated ones read as blank. */
static int read_firmware_surface(void)
{
	struct dc *dc = dm.dc;
	unsigned active = 0;
	for (unsigned i = 0; i < dc->res_pool->pipe_count; i++) {
		struct hubp *hubp = dc->res_pool->hubps[i];
		struct dcn20_hubp *regs = TO_DCN20_HUBP(hubp);
		hubp->funcs->hubp_read_state(hubp);
		struct dcn_hubp_state *s = &regs->state;
		if (s->blank_en || !s->viewport_width || !s->viewport_height) continue;
		active++;
		dm.firmware_pipe = i;
		dm.firmware_pitch = dm_read_reg(dc->ctx, regs->hubp_regs->DCSURF_SURFACE_PITCH) & 0x3fff;
		dm.surface = (u64)s->inuse_addr_hi << 32 | s->inuse_addr_lo;
		lkpi_log(LKPI_INFO, "DC: firmware surface: pipe %u, %ux%u pitch field %u, format %u, tiling %u, "
			"rotation %u, mirror %u, DCC %u, address %#llx\n", i, s->viewport_width, s->viewport_height,
			dm.firmware_pitch, s->pixel_format, s->sw_mode, s->rotation_angle, s->h_mirror_en, s->dcc_en,
			(unsigned long long)dm.surface);
		if (s->viewport_width != PANEL_WIDTH || s->viewport_height != PANEL_HEIGHT ||
		    s->pixel_format != PIXEL_FORMAT_ARGB8888 || s->sw_mode || s->dcc_en || s->rotation_angle ||
		    s->h_mirror_en || !dm.surface)
			return fail("unsupported firmware surface");
	}
	if (active != 1) return fail("expected one active firmware surface");
	return 0;
}

/* mmhub_read_system_context, for gpud's GMC (no AGP aperture). */
static void setup_system_context(void)
{
	struct amdgpu_device *adev = dm.adev;
	struct dc_phy_addr_space_config pa = { 0 };
	u64 agp_bot = adev->gmc.agp_start >> 24, agp_top = adev->gmc.agp_end >> 24;
	u64 low, high;
	PHYSICAL_ADDRESS_LOC start, end, base;
	if (agp_bot > agp_top) {
		low = adev->gmc.fb_start >> 18;
		high = adev->gmc.fb_end >> 18;
	} else {
		low = min(adev->gmc.fb_start, adev->gmc.agp_start) >> 18;
		high = max(adev->gmc.fb_end, adev->gmc.agp_end) >> 18;
	}
	u64 pt_base = amdgpu_gmc_pd_addr(adev->gart.bo);
	start.quad_part = adev->gmc.gart_start >> AMDGPU_GPU_PAGE_SHIFT;
	end.quad_part = adev->gmc.gart_end >> AMDGPU_GPU_PAGE_SHIFT;
	base.quad_part = pt_base;
	pa.system_aperture.start_addr = low << 18;
	pa.system_aperture.end_addr = high << 18;
	pa.system_aperture.agp_base = 0;
	pa.system_aperture.agp_bot = agp_bot << 24;
	pa.system_aperture.agp_top = agp_top << 24;
	pa.system_aperture.fb_base = adev->gmc.fb_start;
	pa.system_aperture.fb_offset = adev->vm_manager.vram_base_offset;
	pa.system_aperture.fb_top = adev->gmc.fb_end;
	pa.gart_config.page_table_start_addr = start.quad_part << 12;
	pa.gart_config.page_table_end_addr = end.quad_part << 12;
	pa.gart_config.page_table_base_addr = base.quad_part;
	pa.is_hvm_enabled = true;
	dc_setup_system_context(dm.dc, &pa);
}

static int create(void)
{
	struct amdgpu_device *adev = dm.adev;
	struct dc_init_data init = { 0 };
	struct dc_bios *bios;
	struct dmub_srv *dmub = gpud_dmub_service();
	if (!dmub) return fail("DMUB is not running");
	init.asic_id.chip_family = adev->family;
	init.asic_id.pci_revision_id = adev->pdev->revision;
	init.asic_id.hw_internal_rev = adev->external_rev_id;
	init.asic_id.chip_id = adev->pdev->device;
	init.asic_id.vram_width = adev->gmc.vram_width;
	init.asic_id.atombios_base_address = adev->bios;
	init.driver = adev;
	init.cgs_device = &gpud_dc_cgs;
	init.dce_environment = DCE_ENV_PRODUCTION_DRV;
	init.flags.gpu_vm_support = true;
	/* amdgpu_device_seamless_boot_supported covers this APU. */
	init.flags.seamless_boot_edp_requested = true;
	init.flags.allow_seamless_boot_optimization = true;
	init.flags.enable_mipi_converter_optimization = true;
	/*
	 * This avoids a fault without explaining it. dcn21_dchvm_init's rIOMMU prefetch makes 04:00.0 fault at 12 1 GiB-aligned
	 * IOVAs, and the IOMMU's next command fetch then fails with a target abort, which panics the kernel:
	 * results/deck-20261105-power/dc-c. Skipping it leaves the same load clean: results/deck-20261105-power/dc-d. Linux
	 * 7.3-rc7 never sets this flag, and stock SteamOS shows no AMD-Vi errors on this hardware, for a reason not yet known.
	 * It costs scanout from IOMMU-mapped GTT (DML sees hostvm off); gpud's surfaces are in VRAM.
	 */
	init.flags.skip_riommu_prefetch_wa = true;
	init.flags.disable_ips = DMUB_IPS_DISABLE_ALL;
	init.dcn_reg_offsets = adev->reg_offset[DCE_HWIP][0];
	init.nbio_reg_offsets = adev->reg_offset[NBIO_HWIP][0];
	init.clk_reg_offsets = adev->reg_offset[CLK_HWIP][0];
	dm.dc = dc_create(&init);
	if (!dm.dc) return fail("dc_create returned nothing");
	lkpi_log(LKPI_INFO, "DC: created, version %s on %s, %u pipes, %u links\n", DC_VER,
		dce_version_to_string(dm.dc->ctx->dce_version), dm.dc->res_pool->pipe_count, dm.dc->link_count);
	if (dm.dc->ctx->dce_version != DCN_VERSION_3_01) return fail("not DCN 3.0.1");
	/* One pipe: dcn.rs reads a single surface, and the default dynamic split would use more. */
	dm.dc->debug.pipe_split_policy = MPC_SPLIT_AVOID;
	dm.dc->debug.force_single_disp_pipe_split = false;
	dm.dc->debug.ignore_cable_id = true;
	bios = dm.dc->ctx->dc_bios;
	dm.stage = "firmware surface";
	int r = read_firmware_surface();
	if (r) return r;
	/* Set by an earlier gpud in this boot. It would make dcn10_init_hw tear the mode down instead of keeping it. */
	if (bios->funcs->is_accelerated_mode(bios)) return fail("accelerated mode is set; reboot to test again");
	dm.stage = "DMUB service";
	dm.dc->ctx->dmub_srv = dc_dmub_srv_create(dm.dc, dmub);
	if (!dm.dc->ctx->dmub_srv) return fail("dc_dmub_srv_create returned nothing");
	dm.stage = "hardware init";
	dc_hardware_init(dm.dc);
	setup_system_context();
	lkpi_log(LKPI_INFO, "DC: hardware init done\n");
	return 0;
}

/* What DC calls before ABM takes backlight commands (dm_late_init). */
static int setup_abm(void)
{
	static unsigned int linear[16];
	struct dmcu_iram_parameters params = {
		.set = 0,
		.backlight_ramping_override = false,
		.backlight_ramping_start = 0xcccc,
		.backlight_ramping_reduction = 0xcccccccc,
		.backlight_lut_array_size = 16,
		.backlight_lut_array = linear,
		.min_abm_backlight = 0x28f,
	};
	for (unsigned i = 0; i < 16; i++) linear[i] = 0xffff * i / 15;
	if (!dmub_init_abm_config(dm.dc->res_pool, params, 0)) return fail("ABM configuration");
	return 0;
}

static const char *link_rate_name(enum dc_link_rate rate)
{
	switch (rate) {
	case LINK_RATE_LOW: return "RBR";
	case LINK_RATE_HIGH: return "HBR";
	case LINK_RATE_HIGH2: return "HBR2";
	case LINK_RATE_HIGH3: return "HBR3";
	default: return "other";
	}
}

static int detect(void)
{
	struct dc_link *links[MAX_NUM_EDP];
	enum dc_connection_type connection = dc_connection_none;
	const char *difference = NULL;
	int edp = 0;
	dc_get_edp_links(dm.dc, links, &edp);
	if (edp != 1) return fail("expected one eDP link");
	dm.link = links[0];
	if (!dc_link_detect_connection_type(dm.link, &connection)) return fail("connection type");
	if (connection == dc_connection_none) return fail("no panel on the eDP link");
	if (!dc_link_detect(dm.link, DETECT_REASON_BOOT)) lkpi_log(LKPI_WARN, "DC: detection reports no change\n");
	dm.sink = dm.link->local_sink;
	if (!dm.sink) return fail("no sink");
	/* abm_feature_support drops ABM commands for any other type, and only the display manager sets it. Linux's
	 * amdgpu_dm_set_panel_type defaults to LCD. Without it the backlight never changed: results/deck-20261105-power/dc-h */
	dm.link->panel_type = PANEL_TYPE_LCD;
	const struct dc_link_settings *reported = &dm.link->reported_link_cap, *verified = &dm.link->verified_link_cap;
	lkpi_log(LKPI_INFO, "DC: link: signal %d, active %d; reported %u lanes %s spread %d, verified %u lanes %s, "
		"expected 2 lanes RBR\n", dm.link->connector_signal, dm.link->link_status.link_active,
		reported->lane_count, link_rate_name(reported->link_rate), reported->link_spread,
		verified->lane_count, link_rate_name(verified->link_rate));
	lkpi_log(LKPI_INFO, "DC: DPCD: revision %#x, max lane count register %#x, sink count %d\n",
		dm.link->dpcd_caps.dpcd_rev.raw, dm.link->dpcd_caps.max_ln_count.raw, dm.link->dpcd_sink_count);
	int r = gpud_edid_parse(dm.sink->dc_edid.raw_edid, dm.sink->dc_edid.length, &dm.edid);
	if (r) return fail("EDID does not parse");
	lkpi_log(LKPI_INFO, "DC: EDID: \"%s\" %ux%u, totals %ux%u, %u.%02u MHz, %u bpc; expected \"ANX7530 U\" 800x1280, "
		"totals 872x1324, 69.27 MHz, 8 bpc: %s\n", dm.edid.name, dm.edid.h_active, dm.edid.v_active, dm.edid.h_total,
		dm.edid.v_total, dm.edid.pixel_clock_10khz / 100, dm.edid.pixel_clock_10khz % 100, dm.edid.bpc,
		gpud_edid_is_deck_lcd(&dm.edid, &difference) ? "match" : "different");
	if (difference) return fail(difference);
	return 0;
}

static void fill_timing(struct dc_crtc_timing *t)
{
	const struct gpud_edid *e = &dm.edid;
	memset(t, 0, sizeof(*t));
	t->h_total = e->h_total;
	t->h_addressable = e->h_active;
	t->h_front_porch = e->h_front;
	t->h_sync_width = e->h_sync;
	t->v_total = e->v_total;
	t->v_addressable = e->v_active;
	t->v_front_porch = e->v_front;
	t->v_sync_width = e->v_sync;
	t->pix_clk_100hz = e->pixel_clock_10khz * 100;
	t->pixel_encoding = PIXEL_ENCODING_RGB;
	t->display_color_depth = COLOR_DEPTH_888;
	t->timing_3d_format = TIMING_3D_FORMAT_NONE;
	t->scan_type = SCANNING_TYPE_NODATA;
	t->flags.HSYNC_POSITIVE_POLARITY = e->h_positive;
	t->flags.VSYNC_POSITIVE_POLARITY = e->v_positive;
}

/* Say which fields differ, since dc_validate_boot_timing only logs at debug level. */
static void log_boot_timing(const struct dc_crtc_timing *want)
{
	struct dc *dc = dm.dc;
	for (unsigned i = 0; i < dc->res_pool->timing_generator_count; i++) {
		struct timing_generator *tg = dc->res_pool->timing_generators[i];
		struct dc_crtc_timing hw = { 0 };
		struct clock_source *dp = dc->res_pool->dp_clock_source;
		unsigned int pixel_clock_100hz = 0;
		if (!tg->funcs->is_tg_enabled(tg) || !tg->funcs->get_hw_timing(tg, &hw)) continue;
		if (dp) dp->funcs->get_dp_dto_frequency_100hz(dp, i, &pixel_clock_100hz);
		lkpi_log(LKPI_INFO, "DC: OTG %u: h %u/%u front %u sync %u, v %u/%u front %u sync %u, clock %u; EDID: h %u/%u "
			"front %u sync %u, v %u/%u front %u sync %u, clock %u (100 Hz)\n", i, hw.h_addressable, hw.h_total,
			hw.h_front_porch, hw.h_sync_width, hw.v_addressable, hw.v_total, hw.v_front_porch, hw.v_sync_width,
			pixel_clock_100hz, want->h_addressable, want->h_total, want->h_front_porch, want->h_sync_width,
			want->v_addressable, want->v_total, want->v_front_porch, want->v_sync_width, want->pix_clk_100hz);
	}
}

static int create_stream(void)
{
	struct dc_stream_state *stream = dc_create_stream_for_sink(dm.sink);
	if (!stream) return fail("dc_create_stream_for_sink");
	dm.stream = stream;
	fill_timing(&stream->timing);
	stream->src = (struct rect){ 0, 0, dm.edid.h_active, dm.edid.v_active };
	stream->dst = stream->src;
	stream->output_color_space = COLOR_SPACE_SRGB;
	stream->out_transfer_func.type = TF_TYPE_BYPASS;
	stream->out_transfer_func.tf = TRANSFER_FUNCTION_LINEAR;
	return 0;
}

static int validate_stream(void)
{
	enum dc_status status = dc_validate_stream(dm.dc, dm.stream);
	lkpi_log(LKPI_INFO, "DC: stream validation: %s\n", dc_status_to_str(status));
	if (status != DC_OK) return fail("stream validation");
	return 0;
}

static void fill_plane_info(struct dc_plane_info *info)
{
	struct amdgpu_gfx_config *gfx = &dm.adev->gfx.config;
	memset(info, 0, sizeof(*info));
	info->plane_size.surface_size = (struct rect){ 0, 0, PANEL_WIDTH, PANEL_HEIGHT };
	info->plane_size.surface_pitch = PANEL_PITCH;
	info->tiling_info.gfxversion = DcGfxVersion9;
	info->tiling_info.gfx9.swizzle = DC_SW_LINEAR;
	info->tiling_info.gfx9.num_pipes = gfx->gb_addr_config_fields.num_pipes;
	info->tiling_info.gfx9.num_banks = gfx->gb_addr_config_fields.num_banks;
	info->tiling_info.gfx9.pipe_interleave = gfx->gb_addr_config_fields.pipe_interleave_size;
	info->tiling_info.gfx9.num_shader_engines = gfx->gb_addr_config_fields.num_se;
	info->tiling_info.gfx9.max_compressed_frags = gfx->gb_addr_config_fields.max_compress_frags;
	info->tiling_info.gfx9.num_rb_per_se = gfx->gb_addr_config_fields.num_rb_per_se;
	info->tiling_info.gfx9.num_pkrs = gfx->gb_addr_config_fields.num_pkrs;
	info->tiling_info.gfx9.shaderEnable = 1;
	info->format = SURFACE_PIXEL_FORMAT_GRPH_ARGB8888;
	info->rotation = ROTATION_ANGLE_0;
	info->stereo_format = PLANE_STEREO_FORMAT_NONE;
	info->color_space = COLOR_SPACE_SRGB;
	info->visible = true;
	info->global_alpha_value = 0xff;
}

static int commit(void)
{
	struct dc *dc = dm.dc;
	struct dc_stream_state *streams[] = { dm.stream };
	struct dc_commit_streams_params params = { .streams = streams, .stream_count = 1 };
	struct rect rect = { 0, 0, PANEL_WIDTH, PANEL_HEIGHT };
	static struct dc_plane_info info;
	static struct dc_flip_addrs flip;
	static struct dc_scaling_info scaling;
	dm.stage = "plane";
	dm.plane = dc_create_plane_state(dc);
	if (!dm.plane) return fail("dc_create_plane_state");
	fill_plane_info(&info);
	flip.address.type = PLN_ADDR_TYPE_GRAPHICS;
	flip.address.grph.addr.quad_part = dm.surface;
	flip.flip_timestamp_in_us = ktime_to_us(ktime_get());
	scaling.src_rect = scaling.dst_rect = scaling.clip_rect = rect;
	struct dc_plane_state *p = dm.plane;
	p->format = info.format;
	p->plane_size = info.plane_size;
	p->tiling_info = info.tiling_info;
	p->rotation = info.rotation;
	p->stereo_format = info.stereo_format;
	p->color_space = info.color_space;
	p->visible = true;
	p->global_alpha_value = info.global_alpha_value;
	p->src_rect = p->dst_rect = p->clip_rect = rect;
	p->address = flip.address;
	p->in_transfer_func.type = TF_TYPE_BYPASS;
	p->in_transfer_func.tf = TRANSFER_FUNCTION_LINEAR;
	enum dc_status status = dc_validate_plane(dc, p);
	lkpi_log(LKPI_INFO, "DC: plane validation: %s\n", dc_status_to_str(status));
	if (status != DC_OK) return fail("plane validation");
	dm.stage = "stream commit";
	status = dc_commit_streams(dc, &params);
	lkpi_log(LKPI_INFO, "DC: stream commit: %s; seamless %d\n", dc_status_to_str(status),
		dm.stream->apply_seamless_boot_optimization);
	if (status != DC_OK) return fail("dc_commit_streams");
	dm.stage = "plane commit";
	struct dc_surface_update update = { .surface = p, .flip_addr = &flip, .plane_info = &info, .scaling_info = &scaling };
	dm.programmed = true;
	if (!dc_update_planes_and_stream(dc, &update, 1, dm.stream, NULL)) return fail("dc_update_planes_and_stream");
	return 0;
}

/* The firmware surface is still in use and the timing generator still runs. */
static int verify(void)
{
	struct dc_stream_status *status = dc_stream_get_status(dm.stream);
	if (!status) return fail("no stream status");
	struct pipe_ctx *pipe = NULL;
	unsigned pipes = 0;
	for (unsigned i = 0; i < dm.dc->res_pool->pipe_count; i++) {
		struct pipe_ctx *p = &dm.dc->current_state->res_ctx.pipe_ctx[i];
		if (p->stream != dm.stream || !p->plane_state) continue;
		pipes++;
		pipe = p;
	}
	if (pipes != 1) return fail("expected one pipe");
	struct hubp *hubp = pipe->plane_res.hubp;
	struct dcn20_hubp *regs = TO_DCN20_HUBP(hubp);
	u64 deadline = lkpi_ktime_ns() + FRAME_WAIT_MS * NSEC_PER_MSEC;
	u32 before = dc_stream_get_vblank_counter(dm.stream), frames = 0;
	while (lkpi_ktime_ns() < deadline) {
		frames = dc_stream_get_vblank_counter(dm.stream) - before;
		if (frames >= 2) break;
		udelay(500);
	}
	hubp->funcs->hubp_read_state(hubp);
	u64 in_use = (u64)regs->state.inuse_addr_hi << 32 | regs->state.inuse_addr_lo;
	lkpi_log(LKPI_INFO, "DC: after commit: pipe %d OTG %d, plane count %d, address in use %#llx, pitch field %u, "
		"underflow %u, %u frames in %u ms\n", hubp->inst, pipe->stream_res.tg->inst, status->plane_count,
		(unsigned long long)in_use, dm_read_reg(dm.dc->ctx, regs->hubp_regs->DCSURF_SURFACE_PITCH) & 0x3fff,
		regs->state.underflow_status, frames, FRAME_WAIT_MS);
	if (in_use != dm.surface) return fail("surface address changed");
	if (regs->state.blank_en) return fail("HUBP is blanked");
	if (frames < 2) return fail("timing generator is not running");
	return 0;
}

/* The PWM itself: dc_link_get_backlight_level returns an ABM register, which says nothing about the panel. */
static unsigned log_panel(const char *when)
{
	struct dcn301_panel_cntl *panel = container_of(dm.link->panel_cntl, struct dcn301_panel_cntl, base);
	struct dc_context *ctx = dm.dc->ctx;
	u32 cntl = dm_read_reg(ctx, panel->regs->BL_PWM_CNTL), period = dm_read_reg(ctx, panel->regs->BL_PWM_PERIOD_CNTL);
	unsigned permille = gpud_pwm_duty_permille(cntl, period);
	lkpi_log(LKPI_INFO, "DC: panel %s: duty %u.%u%% (PWM %#x period %#x), ABM level %d, sequencer %#x state %#x, link "
		"active %d\n", when, permille / 10, permille % 10, cntl, period, dc_link_get_backlight_level(dm.link),
		dm_read_reg(ctx, panel->regs->PWRSEQ_CNTL), dm_read_reg(ctx, panel->regs->PWRSEQ_STATE),
		dm.link->link_status.link_active);
	return permille;
}

static int set_backlight(void)
{
	dm.stage = "backlight";
	struct set_backlight_level_params params = {
		.backlight_pwm_u16_16 = dm.backlight_percent * 0xffff / 100,
		.control_type = BACKLIGHT_CONTROL_PWM,
	};
	if (!dc_link_set_backlight_level(dm.link, &params)) return fail("dc_link_set_backlight_level");
	return 0;
}

static int take_over(void)
{
	u64 start = lkpi_ktime_ns();
	dm.stage = "create";
	if (create()) return -EIO;
	dm.stage = "detect";
	if (detect()) return -EIO;
	dm.stage = "boot timing";
	if (create_stream()) return -EIO;
	log_boot_timing(&dm.stream->timing);
	bool boot = dc_validate_boot_timing(dm.dc, dm.sink, &dm.stream->timing);
	lkpi_log(LKPI_INFO, "DC: boot timing validation: %s\n", boot ? "pass" : "FAIL");
	if (!boot) return fail("boot timing");
	if (validate_stream()) return -EIO;
	dm.stage = "ABM";
	if (setup_abm()) return -EIO;
	/* Keep the firmware's level. Nothing initializes ABM's own on this ASIC: dcn10_init_hw looks only at res_pool->abm,
	 * and DCN 3.0.1 has multiple_abms. So set it after each commit, as amdgpu_dm_commit_streams does. */
	dm.backlight_percent = (log_panel("from firmware") + 5) / 10;
	if (commit()) return -EIO;
	dm.stage = "verify";
	if (verify()) return -EIO;
	dm.active = true;
	set_backlight();
	lkpi_log(LKPI_INFO, "DC: takeover done in %llu ms\n",
		(unsigned long long)((lkpi_ktime_ns() - start) / NSEC_PER_MSEC));
	return 0;
}

/* Remove the stream, as Linux's suspend does through drm_atomic_helper_suspend: link off, panel power off. */
static int panel_off(void)
{
	struct dc_stream_state *none[1];
	struct dc_commit_streams_params params = { .streams = none, .stream_count = 0 };
	dm.stage = "panel off";
	dm.active = false;
	dm.panel_off = true;
	enum dc_status status = dc_commit_streams(dm.dc, &params);
	lkpi_log(LKPI_INFO, "DC: panel off: %s\n", dc_status_to_str(status));
	if (dm.plane) dc_plane_state_release(dm.plane);
	if (dm.stream) dc_stream_release(dm.stream);
	dm.plane = NULL;
	dm.stream = NULL;
	if (status != DC_OK) return fail("dc_commit_streams");
	return 0;
}

/* A new stream with nothing to keep: panel power, HPD wait and link training, then the same surface. */
static int panel_on(void)
{
	u64 start = lkpi_ktime_ns();
	u8 lanes = 0, align = 0;
	dm.stage = "panel on";
	if (create_stream() || validate_stream() || commit()) return -EIO;
	dm.stage = "panel on, verify";
	if (verify()) return -EIO;
	if (!dm_helpers_dp_read_dpcd(dm.dc->ctx, dm.link, DP_LANE0_1_STATUS, &lanes, 1) ||
	    !dm_helpers_dp_read_dpcd(dm.dc->ctx, dm.link, DP_LANE_ALIGN_STATUS_UPDATED, &align, 1))
		return fail("no AUX reply");
	const struct dc_link_settings *cur = &dm.link->cur_link_settings;
	lkpi_log(LKPI_INFO, "DC: panel on in %llu ms: %u lanes %s, lane status %#x (want %#x), alignment %#x\n",
		(unsigned long long)((lkpi_ktime_ns() - start) / NSEC_PER_MSEC), cur->lane_count,
		link_rate_name(cur->link_rate), lanes, TWO_LANES_TRAINED, align);
	if (lanes != TWO_LANES_TRAINED || !(align & DP_INTERLANE_ALIGN_DONE)) return fail("link is not trained");
	dm.panel_off = false;
	dm.active = true;
	set_backlight();
	return 0;
}

/* The one thread that runs Display Core, from the first start on: DML needs its big stack, and a wake must not depend on
 * creating a thread. It only runs while gpud is starting or holds the request gate for a power transition. */
static int panel_off_and_on(void)
{
	return panel_off() ? -EIO : panel_on();
}

static void *owner(void *unused)
{
	for (;;) {
		pthread_mutex_lock(&dm.lock);
		while (!dm.call) pthread_cond_wait(&dm.wake, &dm.lock);
		int (*call)(void) = dm.call;
		dm.call = NULL;
		pthread_mutex_unlock(&dm.lock);
		dm.result = call();
		dm.done = true;
	}
	return NULL;
}

static int start_owner(void)
{
	pthread_attr_t attr;
	if (pthread_attr_init(&attr) || pthread_attr_setstacksize(&attr, STACK_BYTES)) return -ENOMEM;
	int r = pthread_create(&dm.thread, &attr, owner, NULL);
	pthread_attr_destroy(&attr);
	if (r) return -r;
	dm.owner_started = true;
	return 0;
}

/* Runs one Display Core operation on the owner thread and waits a bounded time. A call that does not come back may still
 * be using the hardware, so nothing here calls Display Core again; gpud keeps serving the GPU either way. */
static int dc_call(int (*call)(void), unsigned timeout_ms)
{
	if (dm.wedged) return -EIO;
	if (!dm.owner_started) {
		int r = start_owner();
		if (r) {
			lkpi_log(LKPI_ERR, "DC: no thread (%d); %s\n", r, fallback());
			return r;
		}
	}
	dm.done = false;
	dm.result = -EIO;
	pthread_mutex_lock(&dm.lock);
	dm.call = call;
	pthread_cond_signal(&dm.wake);
	pthread_mutex_unlock(&dm.lock);
	u64 deadline = lkpi_ktime_ns() + timeout_ms * NSEC_PER_MSEC;
	while (!dm.done && lkpi_ktime_ns() < deadline) lkpi_msleep(1);
	if (!dm.done) {
		dm.wedged = true;
		lkpi_log(LKPI_ERR, "DC: still at stage %s after %u ms; %s\n", dm.stage, timeout_ms, fallback());
		return -ETIMEDOUT;
	}
	return dm.result;
}

static int test_backlight(unsigned percent, unsigned *permille)
{
	dm.backlight_percent = percent;
	lkpi_log(LKPI_INFO, "DC test: backlight %u%%\n", percent);
	int r = dc_call(set_backlight, DC_TEST_TIMEOUT_MS);
	if (r) return r;
	lkpi_msleep(HOLD_MS);
	unsigned duty = log_panel("held");
	if (permille) *permille = duty;
	return 0;
}

/* Backlight, then the panel off and on with retraining, then the backlight again. Runs before gpud serves, so whoever
 * starts it has to wait: about 16 s, or more if a step fails. */
static void test_panel(void)
{
	unsigned high = 0, low = 0, original = dm.backlight_percent;
	if (test_backlight(100, &high) || test_backlight(10, &low) || test_backlight(original, NULL)) goto failed;
	lkpi_log(LKPI_INFO, "DC test: backlight duty %u at 100%%, %u at 10%%: %s\n", high, low,
		high > low ? "control works" : "NO CONTROL");
	lkpi_log(LKPI_INFO, "DC test: panel off\n");
	if (dc_call(panel_off, DC_TEST_TIMEOUT_MS)) goto failed;
	lkpi_msleep(HOLD_OFF_MS);
	log_panel("off");
	lkpi_log(LKPI_INFO, "DC test: panel on\n");
	int r = dc_call(panel_on, DC_TEST_TIMEOUT_MS);
	if (r && !dm.wedged) {
		lkpi_log(LKPI_ERR, "DC test: retrying the panel\n");
		r = dc_call(panel_off_and_on, DC_TEST_TIMEOUT_MS);
	}
	if (r) goto failed;
	if (test_backlight(original, NULL) || test_backlight(10, &low) || test_backlight(original, NULL)) goto failed;
	lkpi_log(LKPI_INFO, "DC test: passed\n");
	return;
failed:
	lkpi_log(LKPI_ERR, "DC test: FAILED at stage %s; %s\n", dm.stage, fallback());
}

/* Before DMUB stops, under the request gate, with firmware scanout restored: display_live is false, so the plane is back
 * on the address Display Core knows. dm_suspend removes the stream and goes to D3 in the same order. */
static int suspend_display(void)
{
	dm.stage = "suspend";
	log_panel("before suspend");
	int r = dm.stream ? panel_off() : 0;
	dc_set_power_state(dm.dc, DC_ACPI_CM_POWER_STATE_D3);
	dc_dmub_srv_set_power_state(dm.dc->ctx->dmub_srv, DC_ACPI_CM_POWER_STATE_D3);
	lkpi_log(LKPI_INFO, "DC: suspended\n");
	return r;
}

/*
 * DC's SMU mailbox waits for a nonzero response before each message, and gives up after 2 s (dcn301_smu.c). The GOP leaves
 * it nonzero at cold boot, but nothing here shows it survives S3, and gpud does not run ASIC_Init on wake as Linux would
 * if scratch7 asks. Nothing is outstanding on it now. The log line says whether this was needed.
 */
static void prepare_smu_mailbox(void)
{
	u32 reg = MP0_BASE.instance[0].segment[mmMP1_SMN_C2PMSG_91_BASE_IDX] + mmMP1_SMN_C2PMSG_91;
	u32 response = dm_read_reg(dm.dc->ctx, reg);
	u32 base = 0, scratch[2] = { 0 };
	struct dc_bios *bios = dm.dc->ctx->dc_bios;
	int r = gpud_vangogh_bios_scratch(dm.adev, &base, scratch);
	lkpi_log(LKPI_INFO, "DC: wake: SMU mailbox response %#x, accelerated mode %d, scratch6 %#x, scratch7 %#x (%d)\n",
		response, bios->funcs->is_accelerated_mode(bios), scratch[0], scratch[1], r);
	if (!response) dm_write_reg(dm.dc->ctx, reg, 1);
}

/* dm_resume's order: DMUB is already running. DC's D0 also restores the system context, with the rIOMMU prefetch still
 * skipped, and panel_cntl's hw_init restores the PWM registers it stored at first start. */
static int wake_display(void)
{
	u64 start = lkpi_ktime_ns();
	enum dc_connection_type connection = dc_connection_none;
	dm.stage = "wake";
	prepare_smu_mailbox();
	dc_dmub_srv_set_power_state(dm.dc->ctx->dmub_srv, DC_ACPI_CM_POWER_STATE_D0);
	dc_set_power_state(dm.dc, DC_ACPI_CM_POWER_STATE_D0);
	dc_resume(dm.dc);
	dm.stage = "wake, detect";
	if (!dc_link_detect_connection_type(dm.link, &connection)) return fail("connection type");
	if (connection == dc_connection_none) return fail("no panel on the eDP link");
	dc_link_detect(dm.link, DETECT_REASON_RESUMEFROMS3S4);
	if (dm.link->local_sink != dm.sink) return fail("the sink changed");
	/* DMUB restarted, so ABM lost its configuration. */
	dm.stage = "wake, ABM";
	if (setup_abm()) return -EIO;
	int r = panel_on();
	if (r) return r;
	lkpi_msleep(50); /* the firmware applies the level on its next pass */
	log_panel("after wake");
	lkpi_log(LKPI_INFO, "DC: wake done in %llu ms\n", (unsigned long long)((lkpi_ktime_ns() - start) / NSEC_PER_MSEC));
	return 0;
}

/* After DMUB starts. Failure here never fails the device: the firmware surface path keeps working. */
void gpud_dc_start(struct amdgpu_device *adev)
{
	if (!dm.enabled || dm.started) return;
	dm.started = true;
	dm.adev = adev;
	lkpi_log(LKPI_INFO, "DC: starting\n");
	if (dc_call(take_over, DC_START_TIMEOUT_MS)) return;
	dm.taken = true;
	if (dm.test) test_panel();
}

/* The panel going dark or staying dark never fails the GPU transition. */
void gpud_dc_suspend(void)
{
	if (!dm.taken || dm.wedged) return;
	int r = dc_call(suspend_display, DC_SUSPEND_TIMEOUT_MS);
	if (r) lkpi_log(LKPI_ERR, "DC: suspend failed (%d) at stage %s\n", r, dm.stage);
}

void gpud_dc_resume(int dmub_status)
{
	if (!dm.taken) return;
	if (dmub_status) {
		lkpi_log(LKPI_ERR, "DC: wake skipped: DMUB did not start (%d); %s; GPU keeps serving\n", dmub_status, fallback());
		return;
	}
	int r = dc_call(wake_display, DC_WAKE_TIMEOUT_MS);
	if (r && !dm.wedged) {
		lkpi_log(LKPI_ERR, "DC: wake failed (%d) at stage %s; retrying the panel\n", r, dm.stage);
		r = dc_call(panel_off_and_on, DC_WAKE_RETRY_TIMEOUT_MS);
	}
	if (r) lkpi_log(LKPI_ERR, "DC: wake failed (%d) at stage %s; %s; GPU keeps serving\n", r, dm.stage, fallback());
}
