use std::{env, fs, path::PathBuf};

// Keep the imported files unchanged. Only these upstream function bodies enter
// the freestanding library; unsupported Linux services never become stubs.
fn select(source: &str, name: &str) -> String {
    let needle = format!("{name}(");
    let pos = source.find(&needle).unwrap_or_else(|| panic!("missing {name}"));
    let start = source[..pos].rfind('\n').map_or(0, |i| i + 1);
    let open = source[pos..].find('{').unwrap() + pos;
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
    panic!("unterminated {name}");
}
fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let upstream = root.join("../linux/drivers/gpu/drm/radeon");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for (file, symbols) in [
        (
            "r600_dma",
            &[
                "r600_dma_get_rptr",
                "r600_dma_get_wptr",
                "r600_dma_set_wptr",
                "r600_dma_stop",
                "r600_dma_resume",
                "r600_dma_ring_test",
            ][..],
        ),
        ("evergreen_dma", &["evergreen_dma_fence_ring_emit", "evergreen_copy_dma"][..]),
        ("evergreen", &["evergreen_agp_enable", "evergreen_pcie_gart_tlb_flush", "evergreen_pcie_gart_enable"][..]),
        ("rs600", &["rs600_gart_get_page_entry", "rs600_gart_set_page"][..]),
    ] {
        let path = upstream.join(format!("{file}.c"));
        let source = fs::read_to_string(&path).unwrap();
        let mut selected = String::from(
            "/* Selected verbatim from Linux v6.12; upstream copyright/license in original. */\n#include \"radeon.h\"\n",
        );
        selected.push_str(if file == "r600_dma" { "#include \"r600d.h\"\n" } else { "#include \"evergreend.h\"\n" });
        for symbol in symbols {
            selected.push_str(&select(&source, symbol));
            selected.push('\n');
        }
        // The selected cache/TLB setup has no external linkage upstream.
        if file == "evergreen" {
            selected.push_str("void cedar_local_vm(struct radeon_device *rdev) { evergreen_agp_enable(rdev); }\nint cedar_upstream_gart_enable(struct radeon_device *rdev) { return evergreen_pcie_gart_enable(rdev); }\n");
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
        .flag("-Werror=implicit-function-declaration")
        .include(root.join("c"))
        .include(&upstream)
        .file(root.join("c/core.c"));
    for f in ["r600_dma", "evergreen_dma", "evergreen", "rs600"] {
        cc.file(out.join(format!("{f}.c")));
    }
    cc.compile("cedar_radeon");
    println!("cargo:rerun-if-changed=c");
    println!("cargo:rerun-if-changed={}", upstream.join("r600d.h").display());
    println!("cargo:rerun-if-changed={}", upstream.join("evergreend.h").display());
}
