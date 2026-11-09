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
        ("evergreen_dma", &[][..], &["evergreen_dma_fence_ring_emit", "evergreen_copy_dma", "evergreen_dma_ring_ib_execute"][..]),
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
                "evergreen_tiling_fields",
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
            selected.push_str("void cedar_gfx_init(struct radeon_device *rdev) {\n    radeon_program_register_sequence(rdev, cedar_golden_registers, ARRAY_SIZE(cedar_golden_registers));\n    radeon_program_register_sequence(rdev, evergreen_golden_registers2, ARRAY_SIZE(evergreen_golden_registers2));\n    radeon_program_register_sequence(rdev, cedar_mgcg_init, ARRAY_SIZE(cedar_mgcg_init));\n    evergreen_gpu_init(rdev);\n}\nint cedar_cp_start(struct radeon_device *rdev) {\n    int r = evergreen_cp_load_microcode(rdev);\n    return r ? r : evergreen_cp_resume(rdev);\n}\n");
        }
        fs::write(out.join(format!("{file}.c")), selected).unwrap();
        println!("cargo:rerun-if-changed={}", path.display());
    }
    // The checker's register tables, as Linux's mkregtable generates them.
    for name in ["evergreen", "cayman"] {
        let list = fs::read_to_string(upstream.join("reg_srcs").join(name)).unwrap();
        let mut lines = list.lines();
        let mut last = u32::from_str_radix(lines.next().unwrap().split_whitespace().nth(1).unwrap().trim_start_matches("0x"), 16).unwrap();
        let offsets: Vec<u32> = lines
            .filter_map(|line| line.split_whitespace().next()?.strip_prefix("0x"))
            .map(|hex| u32::from_str_radix(hex, 16).unwrap())
            .collect();
        last = offsets.iter().copied().fold(last, u32::max);
        let mut bits = vec![u32::MAX; (((last >> 2) + 31) / 32) as usize];
        for offset in offsets {
            let register = offset >> 2;
            bits[(register >> 5) as usize] ^= 1 << (register & 31);
        }
        let values: Vec<String> = bits.iter().map(|v| format!("{v:#010x}")).collect();
        fs::write(
            out.join(format!("{name}_reg_safe.h")),
            format!("static const unsigned {name}_reg_safe_bm[{}] = {{\n{}\n}};\n", bits.len(), values.join(",\n")),
        )
        .unwrap();
        println!("cargo:rerun-if-changed={}", upstream.join("reg_srcs").join(name).display());
    }
    // The whole checker, with Linux's includes replaced by this adapter's.
    let checker = fs::read_to_string(upstream.join("evergreen_cs.c")).unwrap();
    let checker: Vec<&str> = checker.lines().filter(|line| !line.starts_with("#include")).collect();
    fs::write(
        out.join("evergreen_cs.c"),
        format!("#include \"cs.h\"\n#include \"r600_cs_formats.h\"\n#include \"evergreen_reg.h\"\n#include \"evergreend.h\"\n#include \"evergreen_reg_safe.h\"\n#include \"cayman_reg_safe.h\"\n{}\n", checker.join("\n")),
    )
    .unwrap();
    println!("cargo:rerun-if-changed={}", upstream.join("evergreen_cs.c").display());
    let formats = fs::read_to_string(upstream.join("r600_cs.c")).unwrap();
    let mut selected = String::from("/* Selected verbatim from Linux v6.12 r600_cs.c. */\n#include \"cs.h\"\n#include \"r600_cs_formats.h\"\n#include \"r600d.h\"\n");
    for line in formats.lines().filter(|line| line.starts_with("#define ")) {
        selected.push_str(line);
        selected.push('\n');
    }
    selected.push_str(&formats[formats.find("struct gpu_formats {").unwrap()..formats.find("static const struct gpu_formats color_formats_table").unwrap()]);
    selected.push_str(&table(&formats, "color_formats_table"));
    for symbol in [
        "r600_fmt_is_valid_color", "r600_fmt_is_valid_texture", "r600_fmt_get_blocksize", "r600_fmt_get_nblocksx",
        "r600_fmt_get_nblocksy", "r600_mip_minify", "r600_dma_cs_next_reloc",
    ] {
        selected.push_str(&select(&formats, symbol));
        selected.push('\n');
    }
    fs::write(out.join("r600_cs.c"), selected).unwrap();
    println!("cargo:rerun-if-changed={}", upstream.join("r600_cs.c").display());
    let parser = fs::read_to_string(upstream.join("radeon_cs.c")).unwrap();
    let mut selected = String::from("/* Selected verbatim from Linux v6.12 radeon_cs.c. */\n#include \"cs.h\"\n");
    for symbol in ["radeon_cs_packet_parse", "radeon_cs_packet_next_is_pkt3_nop", "radeon_cs_dump_packet", "radeon_cs_packet_next_reloc"] {
        selected.push_str(&select(&parser, symbol));
        selected.push('\n');
    }
    fs::write(out.join("radeon_cs.c"), selected).unwrap();
    println!("cargo:rerun-if-changed={}", upstream.join("radeon_cs.c").display());
    let mut cc = cc::Build::new();
    if env::var("CARGO_CFG_TARGET_OS").unwrap()=="dross" {
        println!("cargo:rerun-if-changed={}", root.join("../../dross/toolchain/c-runtime/include").display());
        println!("cargo:rerun-if-changed={}", root.join("../../dross/toolchain/c-runtime/cc").display());
        let arch=env::var("CARGO_CFG_TARGET_ARCH").unwrap();
        cc.target(&format!("{arch}-unknown-linux-musl"))
            .compiler(root.join("../../dross/toolchain/c-runtime/cc"))
            .archiver(root.join("../../dross/toolchain/c-runtime/ar"))
            .ranlib(root.join("../../dross/toolchain/c-runtime/ranlib"));
    }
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
        .include(&out)
        .file(root.join("c/core.c"))
        .file(root.join("c/cs.c"));
    for f in ["r600_dma", "evergreen_dma", "r600", "rv770", "evergreen", "rs600", "evergreen_cs", "r600_cs", "radeon_cs"] {
        cc.file(out.join(format!("{f}.c")));
    }
    cc.compile("cedar_radeon");
    println!("cargo:rerun-if-changed=c");
    println!("cargo:rerun-if-changed={}", upstream.join("r600d.h").display());
    println!("cargo:rerun-if-changed={}", upstream.join("evergreend.h").display());
}
