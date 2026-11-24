extern crate dross_host;
#[path = "../../../application/src/children.rs"]
mod children;

unsafe extern "C" { fn ladybird_compositor_probe() -> i32; }

fn main() {
    dross_c_runtime::link();
    ladybird_native_core::link();
    std::hint::black_box(compositor_core::ffi::compositor_core_create);
    std::hint::black_box(libgc_rust::rust_gc_wake_decommit_worker as extern "C" fn());
    std::hint::black_box(libipc_rust::transport_native::TransportNative::is_open);
    let mut boot = dross_host::take_bootstrap().expect("probe bootstrap");
    std::thread::Builder::new().name("Compositor client".into()).stack_size(8 << 20)
        .spawn(move || {
            children::install(&mut boot).expect("install helpers");
            for (_, handle) in boot.handles { let _ = dross_rt::sys::close(handle); }
            let result = unsafe { ladybird_compositor_probe() };
            children::shutdown().expect("reap helpers");
            assert_eq!(result, 0);
        }).unwrap().join().unwrap();
    println!("ladybird-compositor: native process control, contexts, EOF shutdown and restart passed");
    dross_c_runtime::finish();
}
