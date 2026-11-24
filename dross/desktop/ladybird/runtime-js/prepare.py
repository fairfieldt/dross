#!/usr/bin/env python3
"""Prepare the authenticated native LibGC/LibJS Rust source with checked overlays."""
import importlib.util
import json
import os
from pathlib import Path
import shutil
import tempfile
import tomllib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
WORK = ROOT / 'target/runtime-js'

def replace(path, before, after, count=1):
    text = path.read_text()
    if text.count(before) != count:
        raise ValueError(f'overlay no longer matches {path}: {before[:80]!r}')
    path.write_text(text.replace(before, after))

def verify_upstream():
    spec = importlib.util.spec_from_file_location('ladybird_source', ROOT/'prepare.py')
    source_module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(source_module)
    return source_module.prepare()

def prepare():
    source = verify_upstream()
    WORK.mkdir(parents=True, exist_ok=True)
    spec = importlib.util.spec_from_file_location('ladybird_dependencies', ROOT/'dependencies.py')
    dependencies = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(dependencies)
    with tempfile.TemporaryDirectory(prefix='prepare-', dir=WORK) as temporary:
        destination = prepare_source(source, Path(temporary))
        return dependencies.publish_tree(destination, WORK/'source')

def prepare_source(source, destination):
    destination.mkdir(parents=True, exist_ok=True)
    for name in ['AK', 'Libraries', 'Meta', 'Services']:
        shutil.copytree(source/name, destination/name, dirs_exist_ok=True)
    for name in ['Cargo.lock', 'LICENSE']:
        shutil.copy2(source/name, destination/name)
    original = (source/'Cargo.toml').read_text()
    lints = original[original.index('[workspace.lints.rust]'):]
    members = [m for m in tomllib.loads(original)['workspace']['members'] if m.startswith(('AK/', 'Libraries/', 'Services/'))]
    (destination/'Cargo.toml').write_text('[workspace]\nmembers = '+json.dumps(members)+'''
exclude = ["Libraries/LibJS/Flap"]
resolver = "2"
[profile.release]
panic = "abort"
[profile.release.package.flapc]
opt-level = 3
''' + lints)
    region = destination/'AK/Rust/src/region.rs'
    region.write_text(region.read_text()+'\n'+(ROOT/'runtime/ak-region.rs').read_text())
    stack = destination/'AK/Rust/src/stack.rs'
    replace(stack, '#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]',
            '#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "dross", windows)))]')
    stack.write_text(stack.read_text()+'\n'+(ROOT/'runtime/ak-stack.rs').read_text())
    for package in ['LibGC', 'LibJS', 'LibIPC']:
        path = destination/f'Libraries/{package}/Rust/Cargo.toml'
        path.write_text(path.read_text()+f'\n[target.\'cfg(target_os = "dross")\'.dependencies]\nladybird-dross-platform = {{ path = {json.dumps(str(HERE/"platform"))} }}\n')
    gc = destination/'Libraries/LibGC/Rust/src/os.rs'
    gc.write_text(gc.read_text()+'\n'+(HERE/'gc-os.rs').read_text())
    # The embedding library retains its complete engine and JIT. Standalone
    # command-line tools have separate process/terminal policies from a browser.
    js = destination/'Libraries/LibJS/Rust'
    replace(js/'Cargo.toml', 'default = ["jit"]', 'default = ["jit", "cli"]\ncli = []')
    for name in ['contrib', 'utilities']:
        replace(js/'src/lib.rs', f'#[cfg(not(test))]\npub mod {name};', f'#[cfg(all(not(test), feature = "cli"))]\npub mod {name};')
    replace(js/'src/standard_output.rs', 'impl Write for UnbufferedWriter {', '''impl Write for UnbufferedWriter {
    #[cfg(target_os = "dross")]
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self.stream {
            StandardStream::Output => io::stdout().write(bytes),
            StandardStream::Error => io::stderr().write(bytes),
        }
    }
''')
    memory = js/'src/gc/shared_memory.rs'
    memory.write_text(memory.read_text()+'''
#[cfg(target_os = "dross")]
pub type OwnedSharedMemory = ladybird_dross_platform::OwnedHandle;
#[cfg(target_os = "dross")]
pub type BorrowedSharedMemory<'a> = ladybird_dross_platform::BorrowedHandle<'a>;
#[cfg(target_os = "dross")]
impl AsSharedMemory for OwnedSharedMemory {
    fn as_shared_memory(&self) -> BorrowedSharedMemory<'_> { self.borrow() }
}
''')
    for signature, body in [
        ('pub fn raw_descriptor(shared_memory: BorrowedSharedMemory<\'_>) -> c_int {','shared_memory.as_raw()'),
        ('pub fn into_raw_descriptor(shared_memory: OwnedSharedMemory) -> c_int {','shared_memory.into_raw()'),
        ('pub unsafe fn owned_from_raw_descriptor(descriptor: c_int) -> OwnedSharedMemory {','unsafe { OwnedSharedMemory::from_raw(descriptor) }'),
        ('pub unsafe fn borrowed_from_raw_descriptor<\'descriptor>(descriptor: c_int) -> BorrowedSharedMemory<\'descriptor> {','unsafe { BorrowedSharedMemory::borrow_raw(descriptor) }'),
    ]:
        replace(memory, signature, signature+'\n    #[cfg(target_os = "dross")]\n    { '+body+' }')
    stores = js/'src/runtime/shared_backing_store.rs'
    replace(stores, 'pub enum SharedStorePin {', '''#[cfg(target_os = "dross")]
pub type SharedStoreLifeline = ladybird_dross_platform::OwnedHandle;

pub enum SharedStorePin {''')
    replace(stores, 'pub fn lifeline_into_raw_descriptor(lifeline: SharedStoreLifeline) -> c_int {', '''pub fn lifeline_into_raw_descriptor(lifeline: SharedStoreLifeline) -> c_int {
    #[cfg(target_os = "dross")]
    { lifeline.into_raw() }''')
    replace(stores, 'pub unsafe fn duplicate_lifeline_from_raw_descriptor(descriptor: c_int) -> std::io::Result<SharedStoreLifeline> {', '''pub unsafe fn duplicate_lifeline_from_raw_descriptor(descriptor: c_int) -> std::io::Result<SharedStoreLifeline> {
    #[cfg(target_os = "dross")]
    { unsafe { ladybird_dross_platform::BorrowedHandle::borrow_raw(descriptor) }.try_clone_to_owned() }''')
    replace(stores, '    write_end: std::io::PipeWriter,', '''    #[cfg(not(target_os = "dross"))]
    write_end: std::io::PipeWriter,
    #[cfg(target_os = "dross")]
    write_end: ladybird_dross_platform::OwnedHandle,''')
    replace(stores, '    let (read_end, write_end) = std::io::pipe()?;', '''    #[cfg(not(target_os = "dross"))]
    let (read_end, write_end) = std::io::pipe()?;
    #[cfg(target_os = "dross")]
    let (read_end, write_end) = ladybird_dross_platform::lifeline()?;''')
    stores.write_text(stores.read_text()+'''
#[cfg(target_os = "dross")]
fn take_pins_nothing_holds(pins: &mut Vec<PinnedStores>) -> Vec<PinnedStores> {
    // Observation failure cannot prove final closure: retain and retry later.
    pins.extract_if(.., |pin| pin.write_end.peer_closed().unwrap_or(false)).collect()
}
''')
    # Exclude each generic POSIX branch before adding the native branch. Native
    # JIT pages follow the same owner-thread RW/RX transitions as the Unix path.
    executable = js/'src/jit/executable_memory.rs'
    replace(executable, '#[cfg(not(windows))]\nfn page_size()', '#[cfg(all(not(windows), not(target_os = "dross")))]\nfn page_size()')
    replace(executable, '#[cfg(not(any(target_os = "macos", windows)))]', '#[cfg(not(any(target_os = "macos", target_os = "dross", windows)))]', 3)
    replace(executable, '    fn map(size: usize) -> Self {', '''    fn map(size: usize) -> Self {
        #[cfg(target_os = "dross")]
        {
            let start = ladybird_dross_platform::map_zeroed(size, 1 | 4);
            assert!(!start.is_null(), "mapping native JIT code failed");
            Self { start, size, has_protection_key: false }
        }''')
    replace(executable, '        #[cfg(not(windows))]\n        unsafe {\n            libc::munmap(self.start.cast(), self.size);\n        }', '''        #[cfg(all(not(windows), not(target_os = "dross")))]
        unsafe { libc::munmap(self.start.cast(), self.size); }
        #[cfg(target_os = "dross")]
        unsafe { assert_eq!(ladybird_dross_platform::dross_vm_release(self.start.cast(), self.size), 0); }''')
    replace(executable, '    let _ = chunk.has_protection_key;', '''    let _ = chunk.has_protection_key;
    #[cfg(target_os = "dross")]
    {
        use ladybird_dross_platform::*;
        let page_start = writes.iter().map(|w| w.destination.addr() & !(PAGE_SIZE-1)).min().unwrap();
        let page_end = writes.iter().map(|w| align_up(w.destination.addr()+w.code.len(), PAGE_SIZE)).max().unwrap();
        let pages = core::ptr::with_exposed_provenance_mut(page_start);
        unsafe { assert_eq!(dross_vm_protect(pages, page_end-page_start, READ | WRITE), 0); }
        copy_all();
        unsafe {
            assert_eq!(dross_vm_protect(pages, page_end-page_start, READ | EXECUTE), 0);
            for write in writes { assert_eq!(dross_vm_sync_instruction_cache(write.destination.cast(), write.code.len()), 0); }
            assert_eq!(dross_vm_sync_execution(), 0);
        }
    }''')
    executable.write_text(executable.read_text()+'\n#[cfg(target_os = "dross")]\nfn page_size() -> usize { ladybird_dross_platform::PAGE_SIZE }\n')
    table = js/'src/jit/entry_table.rs'
    replace(table, '        #[cfg(not(windows))]', '        #[cfg(all(not(windows), not(target_os = "dross")))]', 2)
    replace(table, '        let table = Self {', '''        #[cfg(target_os = "dross")]
        let base = ladybird_dross_platform::map_zeroed(JIT_ENTRY_TABLE_SIZE, 3);
        let table = Self {''')
    replace(table, 'impl Drop for JitEntryTable {\n    fn drop(&mut self) {', '''impl Drop for JitEntryTable {
    fn drop(&mut self) {''')
    replace(table, '        // SAFETY: As above.\n        #[cfg(windows)]\n        unsafe {\n            ak::windows_code_memory::release(self.base.as_ptr());\n        }', '''        // SAFETY: As above.
        #[cfg(windows)]
        unsafe { ak::windows_code_memory::release(self.base.as_ptr()); }
        #[cfg(target_os = "dross")]
        unsafe { assert_eq!(ladybird_dross_platform::dross_vm_release(self.base.as_ptr().cast(), JIT_ENTRY_TABLE_SIZE), 0); }''')
    install_ipc(destination)
    install_compositor(destination)
    rv_spec = importlib.util.spec_from_file_location('ladybird_rv64', ROOT/'rv64/prepare.py')
    rv = importlib.util.module_from_spec(rv_spec)
    rv_spec.loader.exec_module(rv)
    rv.install(destination)
    for name, path in [('native_wasm', HERE/'wasm.py'), ('rv64_wasm', ROOT/'rv64/wasm.py'), ('native_web', ROOT/'web/prepare.py'), ('native_image_decoder', ROOT/'gc/clients/image_decoder.py'), ('native_webrtc', ROOT/'network/webrtc/prepare.py')]:
        spec = importlib.util.spec_from_file_location(name, path)
        overlay = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(overlay)
        overlay.install(destination)
    # A crate used by an executable outside this generated workspace must still
    # inherit the authenticated upstream lint policy, not the consumer's policy.
    for manifest in destination.rglob('Cargo.toml'):
        if 'Flap' in manifest.parts:
            continue
        text = manifest.read_text()
        if '[lints]\nworkspace = true' in text:
            declared = tomllib.loads(text)['package'].get('workspace')
            if declared is None:
                text = text.replace('[package]\n', '[package]\nworkspace = '+json.dumps(os.path.relpath(destination, manifest.parent))+'\n', 1)
                manifest.write_text(text)
            elif (manifest.parent / declared).resolve() != destination.resolve():
                raise ValueError(f'Unexpected package workspace in {manifest}: {declared}')
    # This lock retains all upstream registry versions and explicitly adds only
    # dependencies of the native adapters. Builds cannot silently refresh it.
    shutil.copy2(HERE/'native-Cargo.lock', destination/'Cargo.lock')
    return destination

def install_compositor(destination):
    manifest = destination/'Services/Compositor/Rust/Cargo.toml'
    text = manifest.read_text()
    manifest.write_text(text.replace('crate-type = ["staticlib"]', 'crate-type = ["staticlib", "rlib"]'))
    path = destination/'Services/Compositor/Rust/src/raster_host.rs'
    before = '        #[cfg(windows)]\n        let descriptor = file.0.into_raw();'
    after = '        #[cfg(any(windows, target_os = "dross"))]\n        let descriptor = file.0.into_raw();'
    if after not in path.read_text():
        replace(path, before, after)

def install_ipc(destination):
    ipc = destination/'Libraries/LibIPC/Rust'
    path = ipc/'Cargo.toml'
    path.write_text(path.read_text()+f'dross-rt = {{ path = {json.dumps(str(ROOT.parents[1]/"user/rt"))}, default-features = false, features = ["hosted"] }}\n')
    path = ipc/'src/lib.rs'
    path.write_text(path.read_text()+'\n#[cfg(target_os = "dross")]\npub mod transport_native;\n#[cfg(target_os = "dross")]\npub mod cpp_native_transport;\n')
    shutil.copy2(HERE/'ipc-native.rs', ipc/'src/transport_native.rs')
    shutil.copy2(HERE/'ipc-ffi.rs', ipc/'src/cpp_native_transport.rs')
    path = ipc/'src/attachment.rs'
    path.write_text(path.read_text()+'''
#[cfg(target_os = "dross")]
#[derive(Debug)]
pub struct Attachment { handle: ladybird_dross_platform::OwnedHandle }
#[cfg(target_os = "dross")]
impl Attachment {
    pub fn from_handle(handle: ladybird_dross_platform::OwnedHandle) -> Self { Self { handle } }
    pub fn into_handle(self) -> ladybird_dross_platform::OwnedHandle { self.handle }
    pub fn as_handle(&self) -> ladybird_dross_platform::BorrowedHandle<'_> { self.handle.borrow() }
}
''')
    path = ipc/'src/wire.rs'
    path.write_text(path.read_text()+'\n#[cfg(target_os = "dross")]\nuse ladybird_dross_platform::OwnedHandle as OwnedDescriptor;\n')
    replace(path, '#[cfg(windows)]\n        encoder.append_attachment(Attachment::from_descriptor(fd));', '#[cfg(windows)]\n        encoder.append_attachment(Attachment::from_descriptor(fd));\n        #[cfg(target_os = "dross")]\n        encoder.append_attachment(Attachment::from_handle(fd));')
    replace(path, '#[cfg(windows)]\n        encoder.append_attachment(Attachment::from_descriptor(self.0));', '#[cfg(windows)]\n        encoder.append_attachment(Attachment::from_descriptor(self.0));\n        #[cfg(target_os = "dross")]\n        encoder.append_attachment(Attachment::from_handle(self.0));')
    replace(path, '        let attachment = decoder.take_attachment()?;', '        let attachment = decoder.take_attachment()?;\n        #[cfg(target_os = "dross")]\n        return Ok(Self(attachment.into_handle()));')
    path = ipc/'src/cpp_connection.rs'
    replace(path, '    unsafe fn into_attachment(self) -> Attachment {', '''    unsafe fn into_attachment(self) -> Attachment {
        #[cfg(target_os = "dross")]
        { Attachment::from_handle(unsafe { ladybird_dross_platform::OwnedHandle::from_raw(self.value) }) }''')
    replace(path, '    pub fn from_attachment(attachment: Attachment) -> Self {', '''    pub fn from_attachment(attachment: Attachment) -> Self {
        #[cfg(target_os = "dross")]
        { Self { value: attachment.into_handle().into_raw(), disposition: 0 } }''')

if __name__ == '__main__':
    print(prepare())
