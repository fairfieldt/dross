extern crate dross_host;
unsafe extern "C" { fn ladybird_ipc_cpp_smoke(have_files: bool); }
fn main() {
    dross_c_runtime::link();
    ladybird_native_core::link();
    std::hint::black_box(libgc_rust::rust_gc_wake_decommit_worker as extern "C" fn());
    std::hint::black_box(libipc_rust::transport_native::TransportNative::is_open);
    unsafe { ladybird_ipc_cpp_smoke(dross_host::has_files()) };
    println!("ladybird-ipc-cpp: native notifications, codecs, shared buffers, attachment batches, transfer and EOF passed");
    dross_c_runtime::finish();
}
