// Compiles Linux's Southern Islands amdgpu files (driver/linux, unmodified) and gpud's C core (driver/shim) into one
// static library. Linux targets only: elsewhere gpud builds without the hardware code (tests use the mock platform).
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
const CORE: &[&str] = &["lkpi", "device", "mem", "ring", "vm", "info", "pm", "display", "soc15", "gmc", "vangogh", "vangogh_pm", "sdma", "gfx", "psp", "dmub", "dmub_other_asics"];

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() != "linux" {
        return;
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let amd = root.join("linux/drivers/gpu/drm/amd");
    let mut build = cc::Build::new();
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
    for f in IMPORTED {
        build.file(amd.join(format!("{f}.c")));
    }
    for f in CORE {
        build.file(root.join(format!("shim/core/{f}.c")));
    }
    build.compile("gpud_amdgpu");
    println!("cargo:rerun-if-changed={}", root.join("linux").display());
    println!("cargo:rerun-if-changed={}", root.join("shim").display());
}
