"""Native Wasm VM operations with upstream explicit bounds-check quickening."""
from pathlib import Path
import json
HERE = Path(__file__).resolve().parent

def install(source):
    source = Path(source)
    engine = source/'Libraries/LibWasm/Engine'
    def edit(path, before, after, count=1):
        text = path.read_text()
        if after in text:
            return
        if text.count(before) != count:
            raise ValueError(f'native Wasm overlay drift: {path}: {before[:80]}')
        path.write_text(text.replace(before, after))
    manifest = engine/'Cargo.toml'
    if 'ladybird-dross-platform' not in manifest.read_text():
        manifest.write_text(manifest.read_text()+"\n[target.'cfg(target_os = \"dross\")'.dependencies]\nladybird-dross-platform = { path = "+json.dumps(str(HERE/'platform'))+' }\n')
    validator = source/'Libraries/LibWasm/Module/src/validator.rs'
    edit(validator, '''        let is_plain =
            memory_bytes.is_none() && alignment_end - alignment_start == 1 && address_type == AddressType::I32;''', '''        // Native processes use the existing checked core/SIMD instruction forms.
        // Bounds failures enter the engine's trap path without a host signal ABI.
        let is_plain = !cfg!(target_os = "dross")
            && memory_bytes.is_none() && alignment_end - alignment_start == 1 && address_type == AddressType::I32;''')
    memory = engine/'src/runtime/memory.rs'
    native_memory = '''
#[cfg(target_os = "dross")]
mod platform {
    use ladybird_dross_platform::*;
    pub unsafe fn reserve(size: usize) -> *mut u8 {
        unsafe { dross_vm_reserve(core::ptr::null_mut(), size).cast() }
    }
    pub unsafe fn commit(address: *mut u8, size: usize) -> bool {
        unsafe { dross_vm_commit(address.cast(), size, READ | WRITE) == 0 }
    }
    pub unsafe fn release(address: *mut u8, size: usize) {
        unsafe { assert_eq!(dross_vm_release(address.cast(), size), 0); }
    }
}
'''
    if native_memory not in memory.read_text():
        memory.write_text(memory.read_text()+native_memory)
    edit(memory, '(maximum_pages, capacity, GUARDED_RESERVATION_SIZE - capacity)', '''if cfg!(target_os = "dross") {
                    // Every native access is checked, including memory 0 and SIMD.
                    (maximum_pages, capacity.max(PAGE_SIZE), 0)
                } else {
                    (maximum_pages, capacity, GUARDED_RESERVATION_SIZE - capacity)
                }''')
    edit(engine/'src/runtime/mod.rs', '        interpreter::install_fault_handler();', '''        // Dross validates all memory accesses to the checked instruction forms.
        // The interpreter and JIT therefore enter Wasm traps directly.
        #[cfg(not(target_os = "dross"))]
        interpreter::install_fault_handler();''')
    edit(engine/'src/runtime/interpreter.rs', 'pub fn install_fault_handler() {', '#[cfg(not(target_os = "dross"))]\npub fn install_fault_handler() {')
    interpreter = engine/'src/runtime/interpreter.rs'
    edit(interpreter, '#[cfg(target_arch = "aarch64")]\nuse std::arch::is_aarch64_feature_detected as is_cpu_feature_detected;', '''#[cfg(all(target_arch = "aarch64", not(target_os = "dross")))]
use std::arch::is_aarch64_feature_detected as is_cpu_feature_detected;
#[cfg(all(target_arch = "aarch64", target_os = "dross"))]
macro_rules! is_cpu_feature_detected {
    ($feature:literal) => { ladybird_dross_platform::aarch64_cpu_feature($feature) };
}''')
    jit = engine/'src/runtime/jit.rs'
    edit(jit, 'any(target_os = "linux", target_os = "macos", windows),\n                target_arch = "x86_64"', 'any(target_os = "linux", target_os = "macos", target_os = "dross", windows),\n                target_arch = "x86_64"')
    edit(jit, 'all(any(target_os = "linux", target_os = "macos"), target_arch = "aarch64")\n        ));', 'all(any(target_os = "linux", target_os = "macos", target_os = "dross"), target_arch = "aarch64")\n        ));')
    for signature in ['fn page_size() -> usize {', 'fn map_chunk(size: usize) -> Option<*mut u8> {', 'unsafe fn unmap_chunk(base: *mut u8, size: usize) {']:
        edit(jit, '    #[cfg(not(windows))]\n    '+signature, '    #[cfg(all(not(windows), not(target_os = "dross")))]\n    '+signature)
    edit(jit, '    const CODE_ALIGNMENT: usize = 64;', '''    const CODE_ALIGNMENT: usize = 64;
    #[cfg(target_os = "dross")]
    fn page_size() -> usize { ladybird_dross_platform::PAGE_SIZE }
    #[cfg(target_os = "dross")]
    fn map_chunk(size: usize) -> Option<*mut u8> {
        let base = ladybird_dross_platform::map_zeroed(size, 1 | 4);
        (!base.is_null()).then_some(base)
    }
    #[cfg(target_os = "dross")]
    unsafe fn unmap_chunk(base: *mut u8, size: usize) {
        unsafe { assert_eq!(ladybird_dross_platform::dross_vm_release(base.cast(), size), 0); }
    }''')
    edit(jit, '            #[cfg(not(any(target_os = "macos", windows)))]\n            unsafe {', '            #[cfg(not(any(target_os = "macos", target_os = "dross", windows)))]\n            unsafe {')
    edit(jit, '            self.used = start + code.len();', '''            #[cfg(target_os = "dross")]
            unsafe {
                use ladybird_dross_platform::*;
                let first = start / PAGE_SIZE * PAGE_SIZE;
                let length = (start + code.len()).next_multiple_of(PAGE_SIZE) - first;
                let region = self.base.add(first);
                if dross_vm_protect(region.cast(), length, READ | WRITE) != 0 { return None; }
                core::ptr::copy_nonoverlapping(code.as_ptr(), self.base.add(start), code.len());
                assert_eq!(dross_vm_protect(region.cast(), length, READ | EXECUTE), 0);
                assert_eq!(dross_vm_sync_instruction_cache(self.base.add(start).cast(), code.len()), 0);
                assert_eq!(dross_vm_sync_execution(), 0);
            }
            self.used = start + code.len();''')

    # The portable interpreter has the same runtime ABI on RV64. Upstream has
    # machine-code generators only for x86/ARM; retain compiler IR while making
    # unsupported compilation an explicit CodeGeneration failure.
    arch = 'any(target_arch = "x86_64", target_arch = "aarch64")'
    jit_library = source/'Libraries/LibWasm/JIT/src/lib.rs'
    for module in ['asm', 'codegen', 'convention', 'regalloc']:
        edit(jit_library, f'pub mod {module};', f'#[cfg({arch})]\npub mod {module};')
    for field in ['    allocator: regalloc::Allocator,', '    pub allocation: regalloc::Allocation,']:
        edit(jit_library, field, f'    #[cfg({arch})]\n'+field)
    signature = 'pub fn compile(context: &mut CompileContext, request: &CompileRequest) -> Result<CompiledFunction, CompileFailure> {'
    edit(jit_library, signature, f'#[cfg({arch})]\n'+signature)
    unsupported = f'''
#[cfg(not({arch}))]
pub fn compile(_context: &mut CompileContext, _request: &CompileRequest) -> Result<CompiledFunction, CompileFailure> {{
    Err(CompileFailure::CodeGeneration)
}}
'''
    if unsupported not in jit_library.read_text():
        jit_library.write_text(jit_library.read_text()+unsupported)
    edit(jit, '#[cfg(wasm_interpreter)]', f'#[cfg(all(wasm_interpreter, {arch}))]', count=3)
    edit(jit, '#[cfg(not(wasm_interpreter))]\n#[allow(dead_code)]\nmod native', f'#[cfg(not(all(wasm_interpreter, {arch})))]\n#[allow(dead_code)]\nmod native')
    for signature in ['fn ir_type(', 'pub struct NativeShapes {', 'pub struct CallShape {', '#[derive(Clone, Copy)]\nstruct ValueShape {', 'impl CallShape {', 'fn shapes(', 'fn slot_bits(', 'unsafe fn call_from_native(']:
        edit(jit, signature, f'#[cfg({arch})]\n'+signature)
    unsupported_shapes = f'''
// No machine-code calling convention exists on this architecture.
#[cfg(not({arch}))]
pub enum NativeShapes {{}}
#[cfg(not({arch}))]
unsafe fn call_from_native(_context: *mut ExecutionContext) -> u64 {{
    unreachable!("there is no compiled Wasm code on this architecture")
}}
'''
    if unsupported_shapes not in jit.read_text():
        jit.write_text(jit.read_text()+unsupported_shapes)

if __name__ == '__main__':
    import argparse
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('source', type=Path)
    install(parser.parse_args().source)
