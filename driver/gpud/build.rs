// Compiles Linux's Southern Islands amdgpu files (driver/linux, unmodified) and gpud's C core (driver/shim) into one
// static library. Native dross uses its C runtime; Linux uses libc. Other targets test the mock platform.
use std::path::PathBuf;

const IMPORTED: &[&str] = &[
    "amdgpu/si",
    "amdgpu/gmc_v6_0",
    "amdgpu/gfx_v6_0",
    "amdgpu/si_ih",
    "amdgpu/si_dma",
    "amdgpu/amdgpu_ih",
    "amdgpu/amdgpu_wb",
    "amdgpu/atom",
    "amdgpu/amdgpu_atombios",
    "amdgpu/nbio_v7_2",
    "amdgpu/gfxhub_v2_1",
    "amdgpu/mmhub_v2_3",
    "amdgpu/gmc_v10_0",
    "amdgpu/gfxhub_v2_0",
    "amdgpu/mmhub_v2_0",
    "amdgpu/athub_v2_0",
    "amdgpu/athub_v2_1",
    "amdgpu/amdgpu_atomfirmware",
    "amdgpu/hdp_v5_0",
    "amdgpu/sdma_v5_2",
    "amdgpu/navi10_ih",
    "amdgpu/gfx_v10_0",
    "amdgpu/amdgpu_rlc",
    "amdgpu/psp_v11_0",
    "pm/legacy-dpm/si_dpm",
    "pm/legacy-dpm/si_smc",
    "pm/legacy-dpm/legacy_dpm",
    "display/dmub/src/dmub_srv",
    "display/dmub/src/dmub_reg",
    "display/dmub/src/dmub_dcn20",
    "display/dmub/src/dmub_dcn30",
    "display/dmub/src/dmub_dcn301",
];
const CORE: &[&str] = &["lkpi", "device", "mem", "ring", "vm", "info", "pm", "display", "soc15", "gmc", "vangogh", "vangogh_pm", "sdma", "gfx", "psp", "dmub", "dmub_other_asics", "stall"];

// Display Core for DCN 3.0.1: the link closure from dc_create, with the rest behind shim/core/dc_other_asics.c.
const DC_IMPORTED: &[&str] = &[
    "display/dc/basics/conversion",
    "display/dc/basics/custom_float",
    "display/dc/basics/dc_common",
    "display/dc/basics/fixpt31_32",
    "display/dc/basics/vector",
    "display/dc/bios/bios_parser2",
    "display/dc/bios/bios_parser_common",
    "display/dc/bios/bios_parser_helper",
    "display/dc/bios/bios_parser_interface",
    "display/dc/bios/command_table2",
    "display/dc/bios/command_table_helper",
    "display/dc/bios/command_table_helper2",
    "display/dc/bios/dce112/command_table_helper2_dce112",
    "display/dc/clk_mgr/clk_mgr",
    "display/dc/clk_mgr/dce100/dce_clk_mgr",
    "display/dc/clk_mgr/dce110/dce110_clk_mgr",
    "display/dc/clk_mgr/dcn20/dcn20_clk_mgr",
    "display/dc/clk_mgr/dcn301/dcn301_smu",
    "display/dc/clk_mgr/dcn301/vg_clk_mgr",
    "display/dc/core/dc",
    "display/dc/core/dc_debug",
    "display/dc/core/dc_hw_sequencer",
    "display/dc/core/dc_link_enc_cfg",
    "display/dc/core/dc_link_exports",
    "display/dc/core/dc_resource",
    "display/dc/core/dc_sink",
    "display/dc/core/dc_stat",
    "display/dc/core/dc_state",
    "display/dc/core/dc_stream",
    "display/dc/core/dc_surface",
    "display/dc/core/dc_vm_helper",
    "display/dc/dc_dmub_srv",
    "display/dc/dc_helper",
    "display/dc/dccg/dcn20/dcn20_dccg",
    "display/dc/dccg/dcn301/dcn301_dccg",
    "display/dc/dce/dce_abm",
    "display/dc/dce/dce_audio",
    "display/dc/dce/dce_aux",
    "display/dc/dce/dce_clock_source",
    "display/dc/dce/dce_i2c",
    "display/dc/dce/dce_i2c_hw",
    "display/dc/dce/dce_i2c_sw",
    "display/dc/dce/dce_scl_filters",
    "display/dc/dce/dmub_abm",
    "display/dc/dce/dmub_abm_cacp",
    "display/dc/dce/dmub_abm_lcd",
    "display/dc/dce/dmub_hw_lock_mgr",
    "display/dc/dce/dmub_outbox",
    "display/dc/dce/dmub_psr",
    "display/dc/dcn10/dcn10_cm_common",
    "display/dc/dcn10/dcn10_hw_sequencer_debug",
    "display/dc/dcn20/dcn20_vmid",
    "display/dc/dcn30/dcn30_afmt",
    "display/dc/dcn30/dcn30_cm_common",
    "display/dc/dcn30/dcn30_mmhubbub",
    "display/dc/dcn30/dcn30_vpg",
    "display/dc/dcn301/dcn301_panel_cntl",
    "display/dc/dio/dcn10/dcn10_dio",
    "display/dc/dio/dcn10/dcn10_link_encoder",
    "display/dc/dio/dcn10/dcn10_stream_encoder",
    "display/dc/dio/dcn20/dcn20_link_encoder",
    "display/dc/dio/dcn20/dcn20_stream_encoder",
    "display/dc/dio/dcn30/dcn30_dio_link_encoder",
    "display/dc/dio/dcn30/dcn30_dio_stream_encoder",
    "display/dc/dio/dcn301/dcn301_dio_link_encoder",
    "display/dc/dio/virtual/virtual_link_encoder",
    "display/dc/dio/virtual/virtual_stream_encoder",
    "display/dc/dml/calcs/dcn_calc_math",
    "display/dc/dml/calcs/dcn_calcs",
    "display/dc/dml/dcn20/dcn20_fpu",
    "display/dc/dml/dcn30/dcn30_fpu",
    "display/dc/dml/dcn30/display_mode_vba_30",
    "display/dc/dml/dcn30/display_rq_dlg_calc_30",
    "display/dc/dml/dcn301/dcn301_fpu",
    "display/dc/dml/display_mode_lib",
    "display/dc/dml/display_mode_vba",
    "display/dc/dml/display_rq_dlg_helpers",
    "display/dc/dml/dml1_frl_cap_chk",
    "display/dc/dml/dsc/rc_calc_fpu",
    "display/dc/dpp/dcn10/dcn10_dpp",
    "display/dc/dpp/dcn10/dcn10_dpp_cm",
    "display/dc/dpp/dcn10/dcn10_dpp_dscl",
    "display/dc/dpp/dcn20/dcn20_dpp",
    "display/dc/dpp/dcn20/dcn20_dpp_cm",
    "display/dc/dpp/dcn30/dcn30_dpp",
    "display/dc/dpp/dcn30/dcn30_dpp_cm",
    "display/dc/dsc/dc_dsc",
    "display/dc/dsc/dcn20/dcn20_dsc",
    "display/dc/dsc/rc_calc",
    "display/dc/dsc/rc_calc_dpi",
    "display/dc/dwb/dcn30/dcn30_dwb",
    "display/dc/dwb/dcn30/dcn30_dwb_cm",
    "display/dc/gpio/dcn30/hw_factory_dcn30",
    "display/dc/gpio/dcn30/hw_translate_dcn30",
    "display/dc/gpio/gpio_base",
    "display/dc/gpio/gpio_service",
    "display/dc/gpio/hw_ddc",
    "display/dc/gpio/hw_factory",
    "display/dc/gpio/hw_generic",
    "display/dc/gpio/hw_gpio",
    "display/dc/gpio/hw_hpd",
    "display/dc/gpio/hw_translate",
    "display/dc/hdcp/hdcp_msg",
    "display/dc/hubbub/dcn10/dcn10_hubbub",
    "display/dc/hubbub/dcn20/dcn20_hubbub",
    "display/dc/hubbub/dcn21/dcn21_hubbub",
    "display/dc/hubbub/dcn30/dcn30_hubbub",
    "display/dc/hubbub/dcn301/dcn301_hubbub",
    "display/dc/hubp/dcn10/dcn10_hubp",
    "display/dc/hubp/dcn20/dcn20_hubp",
    "display/dc/hubp/dcn21/dcn21_hubp",
    "display/dc/hubp/dcn30/dcn30_hubp",
    "display/dc/hwss/dce/dce_hwseq",
    "display/dc/hwss/dce100/dce100_hwseq",
    "display/dc/hwss/dce110/dce110_hwseq",
    "display/dc/hwss/dcn10/dcn10_hwseq",
    "display/dc/hwss/dcn20/dcn20_hwseq",
    "display/dc/hwss/dcn21/dcn21_hwseq",
    "display/dc/hwss/dcn30/dcn30_hwseq",
    "display/dc/hwss/dcn301/dcn301_init",
    "display/dc/irq/dce110/irq_service_dce110",
    "display/dc/irq/dcn30/irq_service_dcn30",
    "display/dc/irq/irq_service",
    "display/dc/link/accessories/link_dp_cts",
    "display/dc/link/accessories/link_dp_trace",
    "display/dc/link/hwss/link_hwss_dio",
    "display/dc/link/hwss/link_hwss_dio_fixed_vs_pe_retimer",
    "display/dc/link/hwss/link_hwss_dpia",
    "display/dc/link/hwss/link_hwss_hpo_dp",
    "display/dc/link/hwss/link_hwss_hpo_fixed_vs_pe_retimer_dp",
    "display/dc/link/hwss/link_hwss_hpo_frl",
    "display/dc/link/hwss/link_hwss_virtual",
    "display/dc/link/link_detection",
    "display/dc/link/link_dpms",
    "display/dc/link/link_factory",
    "display/dc/link/link_resource",
    "display/dc/link/link_validation",
    "display/dc/link/protocols/link_ddc",
    "display/dc/link/protocols/link_dp_capability",
    "display/dc/link/protocols/link_dp_dpia",
    "display/dc/link/protocols/link_dp_dpia_bw",
    "display/dc/link/protocols/link_dp_irq_handler",
    "display/dc/link/protocols/link_dp_panel_replay",
    "display/dc/link/protocols/link_dp_phy",
    "display/dc/link/protocols/link_dp_training",
    "display/dc/link/protocols/link_dp_training_128b_132b",
    "display/dc/link/protocols/link_dp_training_8b_10b",
    "display/dc/link/protocols/link_dp_training_auxless",
    "display/dc/link/protocols/link_dp_training_dpia",
    "display/dc/link/protocols/link_dp_training_fixed_vs_pe_retimer",
    "display/dc/link/protocols/link_dpcd",
    "display/dc/link/protocols/link_edp_panel_control",
    "display/dc/link/protocols/link_hdmi_frl",
    "display/dc/link/protocols/link_hpd",
    "display/dc/mmhubbub/dcn20/dcn20_mmhubbub",
    "display/dc/mpc/dcn10/dcn10_mpc",
    "display/dc/mpc/dcn20/dcn20_mpc",
    "display/dc/mpc/dcn30/dcn30_mpc",
    "display/dc/opp/dcn10/dcn10_opp",
    "display/dc/opp/dcn20/dcn20_opp",
    "display/dc/optc/dcn10/dcn10_optc",
    "display/dc/optc/dcn20/dcn20_optc",
    "display/dc/optc/dcn30/dcn30_optc",
    "display/dc/optc/dcn301/dcn301_optc",
    "display/dc/resource/dce112/dce112_resource",
    "display/dc/resource/dcn10/dcn10_resource",
    "display/dc/resource/dcn20/dcn20_resource",
    "display/dc/resource/dcn30/dcn30_resource",
    "display/dc/resource/dcn301/dcn301_resource",
    "display/dc/soc_and_ip_translator/soc_and_ip_translator",
    "display/modules/power/power_abm",
];
const DC_CORE: &[&str] = &["dc_dm", "dc_dm_services", "dc_edid", "dc_other_asics"];

fn main() {
    let native = std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "dross";
    if !native && std::env::var("CARGO_CFG_TARGET_OS").unwrap() != "linux" {
        return;
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let amd = root.join("linux/drivers/gpu/drm/amd");
    let mut build = cc::Build::new();
    if native {
        println!("cargo:rerun-if-changed={}", root.join("../dross/toolchain/c-runtime/include").display());
        println!("cargo:rerun-if-changed={}", root.join("../dross/toolchain/c-runtime/cc").display());
        let arch=std::env::var("CARGO_CFG_TARGET_ARCH").unwrap();
        build.target(&format!("{arch}-unknown-linux-musl"))
            .compiler(root.join("../dross/toolchain/c-runtime/cc"))
            .archiver(root.join("../dross/toolchain/c-runtime/ar"))
            .ranlib(root.join("../dross/toolchain/c-runtime/ranlib"));
    }
    build
        .std("gnu11")
        .define("_GNU_SOURCE", None)
        // the kernel's own: char is unsigned (Linux 6.2+), pointer signedness and empty printk formats are fine
        .flag("-funsigned-char")
        .flag("-Wno-pointer-sign")
        .flag("-Wno-format-zero-length")
        .flag("-fno-strict-aliasing")
        .flag("-fno-common")
        .flag("-Wno-unused-function")
        .flag("-Wno-unused-variable")
        .flag("-Wno-unused-but-set-variable")
        .flag("-Wno-missing-braces")
        .flag("-Wno-missing-field-initializers")
        .flag("-Wno-sign-compare")
        .flag("-Wno-unused-parameter")
        .include(root.join("shim/include"))
        .include(amd.join("amdgpu"))
        .include(amd.join("pm/inc"))
        .include(amd.join("pm/swsmu/inc/pmfw_if"))
        .include(amd.join("pm/legacy-dpm"))
        .include(amd.join("include"))
        .include(amd.join("include/asic_reg"))
        .include(amd.join("display"))
        .include(amd.join("display/dc"))
        .include(amd.join("display/include"))
        .include(amd.join("display/dmub"))
        .include(amd.join("display/dmub/inc"))
        .include(amd.join("display/dmub/src"))
        .include(root.join("linux/include"))
        .include(root.join("linux/include/uapi"));
    if native {
        let mut check=build.clone();
        check.flag("-UNDEBUG").define("DROSS_NATIVE_RUNTIME_CHECK", None).define("main", "dross_gpud_memory_check").file(root.join("shim/tests/memory-addresses.c"));
        check.compile("gpud_native_check");
    }
    for f in IMPORTED {
        build.file(amd.join(format!("{f}.c")));
    }
    for f in CORE {
        build.file(root.join(format!("shim/core/{f}.c")));
    }
    build.compile("gpud_amdgpu");

    // Display Core has its own include order and kernel configuration, from display/Makefile.
    let display = amd.join("display");
    let mut dc = cc::Build::new();
    if native {
        let arch=std::env::var("CARGO_CFG_TARGET_ARCH").unwrap();
        dc.target(&format!("{arch}-unknown-linux-musl"))
            .compiler(root.join("../dross/toolchain/c-runtime/cc"))
            .archiver(root.join("../dross/toolchain/c-runtime/ar"))
            .ranlib(root.join("../dross/toolchain/c-runtime/ranlib"));
    }
    dc.std("gnu11")
        .define("_GNU_SOURCE", None)
        .flag("-funsigned-char")
        .flag("-fno-strict-aliasing")
        .flag("-fno-common")
        .flag("-include")
        .flag("gpud_dc_config.h")
        .include(root.join("shim/include/dc"))
        .include(display.join("dc"))
        .include(root.join("shim/include"));
    for d in [
        "dc/inc", "dc/inc/hw", "dc/clk_mgr", "dc/hwss", "dc/resource", "dc/dsc", "dc/optc", "dc/dpp", "dc/hubbub",
        "dc/dccg", "dc/hubp", "dc/dio", "dc/dwb", "dc/hpo", "dc/mmhubbub", "dc/mpc", "dc/opp", "dc/pg",
        "dc/soc_and_ip_translator", "modules/inc", "modules/power", "dmub/inc", "dmub", "dmub/src", "include",
        "dc/dml2_0", "dc/dml2_0/dml21", "dc/dml2_0/dml21/inc", "dc/dml2_0/dml21/src/inc",
    ] {
        dc.include(display.join(d));
    }
    dc.include(&display)
        .include(amd.join("amdgpu"))
        .include(amd.join("pm/inc"))
        .include(amd.join("include"))
        .include(amd.join("include/asic_reg"))
        .include(root.join("linux/include"))
        .include(root.join("linux/include/uapi"));
    let mut native = dc.clone();
    native
        .flag("-Wno-pointer-sign")
        .flag("-Wno-unused-parameter")
        .flag("-Wno-missing-field-initializers")
        .flag("-Wno-sign-compare")
        .flag("-Wno-format")
        .flag("-Wno-gnu-variable-sized-type-not-at-end");
    for f in DC_CORE {
        native.file(root.join(format!("shim/core/{f}.c")));
    }
    native.compile("gpud_dc_native");
    // Upstream's own warnings say nothing about gpud.
    dc.flag("-w");
    for f in DC_IMPORTED {
        dc.file(amd.join(format!("{f}.c")));
    }
    dc.compile("gpud_dc");
    println!("cargo:rerun-if-changed={}", root.join("linux").display());
    println!("cargo:rerun-if-changed={}", root.join("shim").display());
}
