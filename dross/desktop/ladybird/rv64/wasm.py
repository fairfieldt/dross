#!/usr/bin/env python3
"""Install RV64 portable WebAssembly code generation and explicit frame storage."""
from pathlib import Path

def replace(path,before,after):
    text=path.read_text()
    if after in text:return
    if text.count(before)!=1:raise ValueError('portable Wasm overlay drifted: '+str(path))
    path.write_text(text.replace(before,after))

def install(source):
    source=Path(source)
    build=source/'Libraries/LibWasm/Engine/build.rs'
    replace(build,'    let architecture = match architecture.as_str() {','''    let portable = architecture == "riscv64" && os == "dross";
    println!("cargo::rustc-check-cfg=cfg(wasm_portable)");
    if portable { println!("cargo:rustc-cfg=wasm_portable"); }
    let architecture = match architecture.as_str() {''')
    replace(build,'        _ => return,','        "riscv64" if portable => flapc::Architecture::Aarch64,\n        _ => return,')
    replace(build,'    let assembly = compiler\n        .compile(flapc::CompilationUnit {','    let prepared = compiler\n        .prepare(flapc::CompilationUnit {')
    replace(build,'    let assembly_path = output_directory.join("interpreter.S");','''    let assembly = if portable { compiler.compile_portable(&prepared) } else { compiler.compile_prepared(&prepared) }
        .unwrap_or_else(|error| panic!("flapc failed to emit the interpreter:\\n{error}"));
    let assembly_path = output_directory.join(if portable { "interpreter.c" } else { "interpreter.S" });''')
    replace(build,'    build.file(&assembly_path);','''    build.file(&assembly_path);
    if portable { build.define("_GNU_SOURCE", None).flag("-std=c11").flag("-fno-strict-aliasing").flag("-ffp-contract=off"); }''')
    interpreter=source/'Libraries/LibWasm/Engine/src/runtime/interpreter.rs'
    replace(interpreter,'#[cfg(all(wasm_interpreter, not(all(target_arch = "x86_64", windows))))]', '#[cfg(all(wasm_interpreter, not(wasm_portable), not(all(target_arch = "x86_64", windows))))]')
    replace(interpreter,'    static wasm_interpreter_end: u8;','    #[cfg(not(wasm_portable))]\n    static wasm_interpreter_end: u8;')
    replace(interpreter,'    #[cfg(wasm_interpreter)]\n    unsafe {\n        wasm_interpreter', '    #[cfg(all(wasm_interpreter, not(wasm_portable)))]\n    unsafe {\n        wasm_interpreter')
    replace(interpreter,'    #[cfg(not(wasm_interpreter))]\n    {', '''    #[cfg(wasm_portable)]
    unsafe { enter_portable(record); }
    #[cfg(not(wasm_interpreter))]
    {''')
    replace(interpreter,'#[cfg(wasm_interpreter)]\nfn interpreter_code_range()', '#[cfg(all(wasm_interpreter, not(wasm_portable)))]\nfn interpreter_code_range()')
    marker='/// The handler of a primary opcode.'
    implementation='''// Portable handlers use explicit, aligned frames; the live context links every frame for GC.
// The arena is bounded like the machine stack, and each call's checked frame allocation traps on exhaustion.
#[cfg(wasm_portable)]
unsafe fn enter_portable(record: &mut EntryRecord) {
    use std::sync::atomic::Ordering;
    unsafe extern "C" {
        fn wasm_interpreter_portable(ip: *const u8, argument: u64, top: usize);
    }
    unsafe extern "C" {
        fn dross_thread_stack_bounds(low: *mut *mut core::ffi::c_void, high: *mut *mut core::ffi::c_void) -> i32;
    }
    // Reentrant calls through host functions also consume the real native stack.
    // Keep the same reserve as Store::invoke before entering another portable frame arena.
    let (mut low, mut high) = (core::ptr::null_mut(), core::ptr::null_mut());
    let marker = 0u8;
    if unsafe { dross_thread_stack_bounds(&raw mut low, &raw mut high) } != 0
        || low.addr() >= high.addr()
        || (&raw const marker).addr() < low.addr().saturating_add(256 * 1024) {
        record.trap = crate::abi::TRAP_STACK_EXHAUSTED;
        return;
    }
    const FRAME_ARENA_BYTES: usize = 1024 * 1024;
    let mut arena = Vec::<u128>::new();
    if arena.try_reserve_exact(FRAME_ARENA_BYTES / 16).is_err() {
        record.trap = crate::abi::TRAP_STACK_EXHAUSTED;
        return;
    }
    // All allocated bytes are readable for the upstream stack probing instructions.
    arena.resize(FRAME_ARENA_BYTES / 16, 0);
    let bottom = arena.as_mut_ptr() as u64;
    let top = bottom as usize + FRAME_ARENA_BYTES;
    let limit = unsafe { &(*record.context).stack_limit };
    let previous = limit.load(Ordering::Acquire);
    if previous == crate::abi::STACK_LIMIT_INTERRUPTED || limit.compare_exchange(
        previous, bottom, Ordering::AcqRel, Ordering::Acquire).is_err() {
        // Preserve the interrupt marker for the same trap path the assembly interpreter uses.
        record.trap = crate::abi::TRAP_STACK_EXHAUSTED;
        return;
    }
    unsafe { wasm_interpreter_portable(ENTRY_CODE.as_ptr(), record as *mut EntryRecord as u64, top); }
    // An interrupt arriving during execution must remain set until the runtime clears it.
    let _ = limit.compare_exchange(bottom, previous, Ordering::AcqRel, Ordering::Acquire);
}

'''
    text=interpreter.read_text()
    if implementation not in text:interpreter.write_text(text.replace(marker,implementation+marker))
if __name__=='__main__':
    import argparse
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('source',type=Path);install(p.parse_args().source)
