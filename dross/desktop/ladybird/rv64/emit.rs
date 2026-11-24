// SPDX-License-Identifier: MIT
// Cargo example installed by prepare.py for native-code verification.
fn main() {
    let args: Vec<_> = std::env::args().collect();
    assert!(
        args.len() >= 4,
        "usage: portable INPUT LAYOUT OUTPUT [--profiling]"
    );
    let source = std::fs::read_to_string(&args[1]).unwrap();
    let layout = std::fs::read_to_string(&args[2]).unwrap();
    let compiler = flapc::Compiler::new(flapc::CompileOptions {
        target: flapc::Target {
            architecture: flapc::Architecture::Aarch64,
            object_format: flapc::ObjectFormat::Elf,
        },
        has_jscvt: false,
        has_lzcnt: false,
        has_bmi1: false,
        enable_assertions: true,
        profiling: args.iter().any(|a| a == "--profiling"),
        profile: if args.iter().any(|a| a == "--wasm") {
            flapc::Profile::WebAssembly
        } else {
            flapc::Profile::JavaScript
        },
    });
    let prepared = compiler
        .prepare(flapc::CompilationUnit {
            source: flapc::SourceInput {
                name: &args[1],
                contents: &source,
            },
            constants: Some(flapc::SourceInput {
                name: &args[2],
                contents: &layout,
            }),
        })
        .unwrap();
    let code = compiler.compile_portable(&prepared).unwrap();
    std::fs::write(&args[3], code.as_str()).unwrap();
    if args.iter().any(|a| a == "--wasm") {
        return;
    }
    use std::fmt::Write;
    let mut header = String::new();
    let mut ops = flapc::metadata::parse_flap_metadata(&args[1], &source).unwrap();
    let specializations = flapc::metadata::parse_specializations(&args[1], &source).unwrap();
    let specialized =
        flapc::metadata::derive_specialized_instructions(&ops, &specializations).unwrap();
    ops.extend(specialized.into_iter().map(|op| op.definition));
    for (opcode, op) in ops.iter().enumerate() {
        writeln!(header, "#define OP_{} {}", op.name, opcode).unwrap();
        if let Some(size) = op.layout.size {
            writeln!(header, "#define SIZE_{} {}", op.name, size).unwrap();
        }
        for (name, offset) in &op.layout.field_offsets {
            writeln!(header, "#define FIELD_{}_{} {}", op.name, name, offset).unwrap();
        }
    }
    for line in layout.lines() {
        if let Some(constant) = line.strip_prefix("const ") {
            if let Some((name, value)) = constant.split_once(" = ") {
                writeln!(header, "#define {} UINT64_C({})", name, value).unwrap();
            }
        }
    }
    std::fs::write(format!("{}.h", args[3]), header).unwrap();
}
