extern crate dross_host;
#[path = "../../../application/src/children.rs"]
mod children;

unsafe extern "C" {
    fn ladybird_image_decoder_probe(jxl: *const u8, jxl_len: usize, png: *const u8, png_len: usize) -> i32;
    fn setenv(name: *const std::ffi::c_char, value: *const std::ffi::c_char, overwrite: i32) -> i32;
    fn unsetenv(name: *const std::ffi::c_char) -> i32;
}

fn main() {
    dross_c_runtime::link();
    ladybird_native_core::link();
    unsafe {
        assert_eq!(setenv(c"LADYBIRD_ENV_PROBE".as_ptr(), c"first".as_ptr(), 1), 0);
        assert_eq!(setenv(c"LADYBIRD_ENV_PROBE".as_ptr(), c"ignored".as_ptr(), 0), 0);
        assert_eq!(std::env::var("LADYBIRD_ENV_PROBE").unwrap(), "first");
        assert_eq!(setenv(c"LADYBIRD_ENV_PROBE".as_ptr(), c"second".as_ptr(), 1), 0);
        assert_eq!(std::env::var("LADYBIRD_ENV_PROBE").unwrap(), "second");
        assert_eq!(setenv(c"bad=name".as_ptr(), c"invalid".as_ptr(), 1), -1);
        assert_eq!(unsetenv(c"LADYBIRD_ENV_PROBE".as_ptr()), 0);
        assert!(std::env::var_os("LADYBIRD_ENV_PROBE").is_none());
    }
    std::hint::black_box(libimagedecoders_rust::jpegxl_rust_sniff);
    std::hint::black_box(libgc_rust::rust_gc_wake_decommit_worker as extern "C" fn());
    std::hint::black_box(libipc_rust::transport_native::TransportNative::is_open);
    let mut boot = dross_host::take_bootstrap().expect("probe bootstrap");
    std::thread::Builder::new().name("ImageDecoder client".into()).stack_size(8 << 20)
        .spawn(move || {
            children::install(&mut boot).expect("install helper image");
            for (_, handle) in boot.handles { let _ = dross_rt::sys::close(handle); }
            let jxl = include_bytes!("../../../target/upstream/Tests/LibWeb/Ref/input/wpt-import/jpegxl/resources/3x3_srgb_lossless.jxl");
            let png = include_bytes!("../../../target/upstream/Tests/LibWeb/Ref/expected/wpt-import/jpegxl/resources/3x3_srgb_lossless.png");
            let result = unsafe { ladybird_image_decoder_probe(jxl.as_ptr(), jxl.len(), png.as_ptr(), png.len()) };
            children::shutdown().expect("reap helpers");
            assert_eq!(result, 0);
        }).unwrap().join().unwrap();
    println!("ladybird-image-service: PNG/JXL pixels, asynchronous decode, malformed input, isolated worker death and restart passed");
    dross_c_runtime::finish();
}
