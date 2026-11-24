extern crate dross_host;
unsafe extern "C" { fn ladybird_download_probe() -> i32; }
fn main() {
    dross_c_runtime::link();
    ladybird_native_core::link();
    std::hint::black_box(libgc_rust::rust_gc_wake_decommit_worker as extern "C" fn());
    assert!(dross_host::has_files());
    std::thread::Builder::new().name("Download acceptance".into()).stack_size(8 << 20)
        .spawn(|| assert_eq!(unsafe { ladybird_download_probe() }, 0)).unwrap().join().unwrap();
    println!("ladybird-download: picked file capability, exact bytes, truncation, sync, cancellation and private staging passed");
    dross_c_runtime::finish();
}
