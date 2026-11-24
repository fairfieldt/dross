extern crate dross_host;

unsafe extern "C" {
    fn ladybird_image_decoder_main(control: u32) -> i32;
}

fn main() {
    dross_c_runtime::link();
    ladybird_native_core::link();
    std::hint::black_box(libimagedecoders_rust::jpegxl_rust_sniff);
    std::hint::black_box(libgc_rust::rust_gc_wake_decommit_worker as extern "C" fn());
    std::hint::black_box(libipc_rust::transport_native::TransportNative::is_open);
    // The process receives only IPC capabilities. It does not request a
    // filesystem root, a network socket, or a resource directory.
    let mut boot = dross_host::take_bootstrap().expect("image decoder bootstrap");
    let index = boot.handles.iter().position(|(name, _)| name == "ladybird-control")
        .expect("image decoder control channel");
    let control = boot.handles.swap_remove(index).1;
    for (_, handle) in boot.handles {
        let _ = dross_rt::sys::close(handle);
    }
    let result = std::thread::Builder::new().name("ImageDecoder".into()).stack_size(8 << 20)
        .spawn(move || unsafe { ladybird_image_decoder_main(control.0) })
        .expect("image decoder thread").join().expect("image decoder terminated");
    dross_c_runtime::finish();
    std::process::exit(result);
}
