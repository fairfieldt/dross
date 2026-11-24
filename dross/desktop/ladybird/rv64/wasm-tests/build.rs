use std::{env, fs, path::PathBuf};
fn main() {
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../../target/upstream/Libraries/LibWasm/Engine/tests");
    let path = root.join("execution.rs");
    println!("cargo:rerun-if-changed={}", path.display());
    let original = fs::read_to_string(&path).unwrap();
    let mut text = original
        .replace(
            "#![cfg(any(target_arch = \"x86_64\", all(target_arch = \"aarch64\", not(windows))))]",
            "",
        )
        .replace("#[test]", "");
    text = text.replace("std::fs::read(path).unwrap()", "embedded_fixture(path)");
    let mut entries = String::new();
    for entry in fs::read_dir(root.join("fixtures")).unwrap() {
        let p = entry.unwrap().path();
        if p.extension().is_none_or(|x| x != "wasm") {
            continue;
        }
        println!("cargo:rerun-if-changed={}", p.display());
        entries += &format!(
            "{:?} => include_bytes!({:?}).as_slice(),\n",
            p.file_name().unwrap().to_str().unwrap(),
            p.to_str().unwrap()
        );
    }
    text += &format!(
        "\nfn embedded_fixture(path:impl AsRef<std::path::Path>)->&'static [u8]{{match path.as_ref().file_name().unwrap().to_str().unwrap(){{{entries}_=>panic!(\"unknown fixture\")}}}}\n"
    );
    text += "pub fn run(){\n";
    for after in original.split("#[test]\nfn ").skip(1) {
        let name = after.split('(').next().unwrap();
        if name == "another_thread_interrupts_a_compiled_loop" {
            text += "#[cfg(not(target_arch=\"riscv64\"))]\n";
        }
        text += &format!("{{println!(\"wasm execution: {name}\");{name}();}}\n");
    }
    text += "println!(\"ladybird-wasm: upstream execution suite passed\");}\n";
    fs::write(
        PathBuf::from(env::var("OUT_DIR").unwrap()).join("execution.rs"),
        text,
    )
    .unwrap();
    let interpreter = root.join("../../Interpreter/interpreter.flap");
    println!("cargo:rerun-if-changed={}", interpreter.display());
    let mut opcodes = String::from("const VECTOR_OPS:&[(&str,u32)]=&[\n");
    for line in fs::read_to_string(interpreter).unwrap().lines() {
        let Some(handler) = line.strip_prefix("handler ") else {
            continue;
        };
        let Some((name, definition)) = handler.split_once("() @opcode(0xfd, ") else {
            continue;
        };
        if ["Load", "Store", "Lane", "Const", "Shuffle", "Relaxed"]
            .iter()
            .any(|part| name.contains(part))
        {
            continue;
        }
        let code = definition.split(')').next().unwrap();
        opcodes += &format!("({name:?},{code}),\n");
    }
    opcodes += "];\n";
    fs::write(
        PathBuf::from(env::var("OUT_DIR").unwrap()).join("opcodes.rs"),
        opcodes,
    )
    .unwrap();
}
