extern crate dross_host;
unsafe extern "C" { fn ladybird_gc_smoke(); fn ladybird_core_file_smoke(); }
fn main() {
    dross_c_runtime::link();
    ladybird_native_core::link();
    std::hint::black_box(libgc_rust::rust_gc_wake_decommit_worker as extern "C" fn());
    unsafe { ladybird_gc_smoke() };
    println!("ladybird-gc: real roots, weak pointers, collection, primitive storage, timers and worker wakeups passed");
    if dross_host::has_files() {
        unsafe { ladybird_core_file_smoke() };
        println!("ladybird-core: delegated files, roundtrip, truncate, confinement and stats log passed");
    }
    dross_c_runtime::finish();
}
