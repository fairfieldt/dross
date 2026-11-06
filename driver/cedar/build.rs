use std::{env, fs, path::PathBuf};

// Keep the imported files unchanged. Only these upstream definitions enter the
// freestanding library; unsupported Linux services never become stubs.
fn select(source: &str, name: &str) -> String {
    let needle = format!("{name}(");
    for (pos, _) in source.match_indices(&needle) {
        if pos != 0 && (source.as_bytes()[pos - 1].is_ascii_alphanumeric() || source.as_bytes()[pos - 1] == b'_') {
            continue;
        }
        let start = source[..pos].rfind('\n').map_or(0, |i| i + 1);
        // Definitions start in column 0 and reach `{` before any `;`.
        if source[start..pos].starts_with(|c: char| c.is_whitespace()) {
            continue;
        }
        let open = source[pos..].find('{').unwrap() + pos;
        if source[pos..open].contains(';') {
            continue;
        }
        let mut depth = 0;
        for (i, byte) in source.as_bytes().iter().enumerate().skip(open) {
            match byte {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return source[start..=i].to_string();
                    }
                }
                _ => {}
            }
        }
    }
    panic!("missing {name}");
}
// A file-scope `static const` register table, by name.
fn table(source: &str, name: &str) -> String {
    let needle = format!("{name}[");
    let pos = source.find(&needle).unwrap_or_else(|| panic!("missing table {name}"));
    let start = source[..pos].rfind('\n').map_or(0, |i| i + 1);
    let end = source[pos..].find("};").unwrap() + pos;
    format!("{};\n", &source[start..end + 1])
}
fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let upstream = root.join("../linux/drivers/gpu/drm/radeon");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for (file, tables, symbols) in [
        (
            "r600_dma",
            &[][..],
            &[
                "r600_dma_get_rptr",
                "r600_dma_get_wptr",
                "r600_dma_set_wptr",
                "r600_dma_stop",
                "r600_dma_resume",
                "r600_dma_ring_test",
            ][..],
        ),
        ("evergreen_dma", &[][..], &["evergreen_dma_fence_ring_emit", "evergreen_copy_dma"][..]),
        (
            "r600",
            &[][..],
            &[
                "r600_rlc_stop",
                "r600_ih_ring_init",
                "r600_enable_interrupts",
                "r600_disable_interrupts",
                "r600_irq_init",
                "r600_count_pipe_bits",
                "r6xx_remap_render_backend",
                "r600_gfx_get_rptr",
                "r600_gfx_set_wptr",
                "r600_ring_test",
                "r600_fence_ring_emit",
            ][..],
        ),
        ("rv770", &[][..], &["r700_cp_stop"][..]),
        (
            "evergreen",
            &[
                "crtc_offsets",
                "evergreen_disp_int_status",
                "evergreen_golden_registers2",
                "cedar_golden_registers",
                "cedar_mgcg_init",
            ][..],
            &[
                "evergreen_agp_enable",
                "evergreen_pcie_gart_tlb_flush",
                "evergreen_pcie_gart_enable",
                "evergreen_rlc_start",
                "evergreen_rlc_resume",
                "evergreen_disable_interrupt_state",
                "evergreen_irq_set",
                "evergreen_irq_ack",
                "evergreen_irq_disable",
                "evergreen_irq_suspend",
                "evergreen_get_ih_wptr",
                "evergreen_cp_load_microcode",
                "evergreen_cp_start",
                "evergreen_cp_resume",
                "evergreen_gpu_init",
                "evergreen_ring_ib_execute",
            ][..],
        ),
        ("rs600", &[][..], &["rs600_gart_get_page_entry", "rs600_gart_set_page"][..]),
    ] {
        let path = upstream.join(format!("{file}.c"));
        let source = fs::read_to_string(&path).unwrap();
        let mut selected = String::from(
            "/* Selected verbatim from Linux v6.12; upstream copyright/license in original. */\n#include \"radeon.h\"\n",
        );
        selected.push_str(if matches!(file, "r600_dma" | "r600") { "#include \"r600d.h\"\n" } else { "#include \"evergreend.h\"\n" });
        if file == "evergreen" {
            selected.push_str("#include \"evergreen_reg.h\"\n#include \"evergreen_blit_shaders.h\"\n");
            // Upstream's file-scope macros for the selected definitions.
            for line in source.lines().filter(|line| line.starts_with("#define ")) {
                selected.push_str(line);
                selected.push('\n');
            }
        }
        for name in tables {
            selected.push_str(&table(&source, name));
        }
        for symbol in symbols {
            selected.push_str(&select(&source, symbol));
            selected.push('\n');
        }
        // The selected setup functions have no external linkage upstream.
        if file == "evergreen" {
            selected.push_str("void cedar_local_vm(struct radeon_device *rdev) { evergreen_agp_enable(rdev); }\nint cedar_upstream_gart_enable(struct radeon_device *rdev) { return evergreen_pcie_gart_enable(rdev); }\nu32 cedar_ih_wptr(struct radeon_device *rdev) { return evergreen_get_ih_wptr(rdev); }\n");
            selected.push_str("int cedar_cp_start(struct radeon_device *rdev) {\n    radeon_program_register_sequence(rdev, cedar_golden_registers, ARRAY_SIZE(cedar_golden_registers));\n    radeon_program_register_sequence(rdev, evergreen_golden_registers2, ARRAY_SIZE(evergreen_golden_registers2));\n    radeon_program_register_sequence(rdev, cedar_mgcg_init, ARRAY_SIZE(cedar_mgcg_init));\n    evergreen_gpu_init(rdev);\n    int r = evergreen_cp_load_microcode(rdev);\n    return r ? r : evergreen_cp_resume(rdev);\n}\n");
        }
        fs::write(out.join(format!("{file}.c")), selected).unwrap();
        println!("cargo:rerun-if-changed={}", path.display());
    }
    let mut cc = cc::Build::new();
    if env::var("TARGET").unwrap() == "riscv64gc-unknown-none-elf" {
        cc.compiler(
            env::var("CC_riscv64gc_unknown_none_elf")
                .or_else(|_| env::var("TARGET_CC"))
                .or_else(|_| env::var("CC"))
                .unwrap_or_else(|_| "clang".into()),
        )
        .flag("--target=riscv64-unknown-none-elf")
        .flag("-march=rv64gc")
        .flag("-mabi=lp64d");
    }
    cc.std("gnu11")
        .flag("-ffreestanding")
        .flag("-fno-builtin")
        .flag("-fno-strict-aliasing")
        .flag("-Wno-unused-parameter")
        .flag("-ferror-limit=0")
        .flag("-Werror=implicit-function-declaration")
        .include(root.join("c"))
        .include(&upstream)
        .file(root.join("c/core.c"));
    for f in ["r600_dma", "evergreen_dma", "r600", "rv770", "evergreen", "rs600"] {
        cc.file(out.join(format!("{f}.c")));
    }
    cc.compile("cedar_radeon");
    println!("cargo:rerun-if-changed=c");
    println!("cargo:rerun-if-changed={}", upstream.join("r600d.h").display());
    println!("cargo:rerun-if-changed={}", upstream.join("evergreend.h").display());
}
