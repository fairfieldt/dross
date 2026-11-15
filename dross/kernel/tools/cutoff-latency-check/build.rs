use std::{fs, path::PathBuf};
fn item(text: &str, needle: &str) -> String {
    let start = text.find(needle).expect(needle);
    let brace = start + text[start..].find('{').unwrap();
    let mut end = brace + 1;
    let mut depth = 1;
    while depth > 0 {
        depth += (text.as_bytes()[end] == b'{') as usize;
        depth -= (text.as_bytes()[end] == b'}') as usize;
        end += 1;
    }
    text[start..end].into()
}
fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../../src")
        .canonicalize()
        .unwrap();
    let override_root = std::env::var_os("CUTOFF_LATENCY_SOURCES").map(PathBuf::from);
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let source = |relative: &str| -> PathBuf {
        if let Some(base) = &override_root {
            let p = base.join(relative);
            if p.is_file() {
                return p;
            }
        }
        root.join(relative)
    };
    let mut modules = String::new();
    for (name, relative) in [
        ("core", "platform/aarch64/audio_cutoff/core.rs"),
        ("low", "platform/aarch64/audio_cutoff/low.rs"),
        ("gate", "platform/aarch64/audio_cutoff/gate.rs"),
        ("admission", "platform/aarch64/audio_cutoff/admission.rs"),
        ("control", "platform/aarch64/audio_cutoff/control.rs"),
        ("pending", "platform/aarch64/audio_cutoff/pending.rs"),
        ("fiq", "platform/aarch64/fiq.rs"),
    ] {
        let path = source(relative);
        modules += &format!("#[path={path:?}]pub mod {name};\n");
        println!("cargo:rerun-if-changed={}", path.display());
    }
    fs::write(out.join("modules.rs"), modules).unwrap();
    let aic = source("platform/aarch64/aic.rs");
    fs::write(
        out.join("dispatch.rs"),
        item(&fs::read_to_string(&aic).unwrap(), "fn dispatch_fiq_inner("),
    )
    .unwrap();
    let irq = source("platform/aarch64/irq.rs");
    let text = fs::read_to_string(&irq).unwrap();
    let start = text.find("pub struct CutoffWindow").unwrap();
    let end = text[start..].find("#[inline(always)]\nfn read_stack(").unwrap() + start;
    fs::write(out.join("window.rs"), &text[start..end]).unwrap();
    let timer = source("platform/aarch64/generic_timer.rs");
    let text = fs::read_to_string(&timer).unwrap();
    let projected = [
        "pub fn arm_by(",
        "pub fn arm(",
        "pub fn disarm(",
        "pub fn fired(",
    ]
    .map(|n| item(&text, n))
    .join("\n");
    fs::write(out.join("timer.rs"), projected).unwrap();
    let memory = source("memory.rs");
    let text = fs::read_to_string(&memory).unwrap();
    let methods = [
        "pub fn read(&self, offset: u64, buf: &mut [u8])",
        "pub fn copy_from(&self, off: u64, src: &Memory, src_off: u64, len: u64)",
        "pub fn write(&self, offset: u64, data: &[u8])",
    ]
    .map(|n| item(&text, n))
    .join("\n");
    // The model is the AArch64 kernel on any host: keep each method's cutoff window, which production compiles
    // only for AArch64 (one per method; an x86-64 host would otherwise drop them and copy with F never opened).
    let gate = "#[cfg(target_arch=\"aarch64\")]\n                let _cutoff=";
    assert_eq!(methods.matches(gate).count(), 3, "memory.rs cutoff windows");
    let methods = methods.replace(gate, "let _cutoff=");
    assert!(!methods.contains("target_arch"), "memory.rs copy methods gained another arch gate");
    fs::write(out.join("memory.rs"), format!("impl Memory{{{methods}}}")).unwrap();
    let address_space = source("mem/address_space.rs");
    let text = fs::read_to_string(&address_space).unwrap();
    fs::write(
        out.join("address_space.rs"),
        format!(
            "impl AddressSpace{{{}}}",
            item(&text, "pub fn with_user<R>(")
        ),
    )
    .unwrap();
    for p in [aic, irq, timer, memory, address_space] {
        println!("cargo:rerun-if-changed={}", p.display());
    }
    println!("cargo:rerun-if-env-changed=CUTOFF_LATENCY_SOURCES");
}
