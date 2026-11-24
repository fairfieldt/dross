extern crate dross_host;
pub mod audio;
use dross_rt::owned::OwnedHandle;
use std::ffi::{CString, c_char};

pub fn run(name: &'static str, entry: unsafe extern "C" fn(i32, *mut *mut c_char) -> i32) {
    dross_c_runtime::link();
    ladybird_native_core::link();
    std::hint::black_box(libimagedecoders_rust::jpegxl_rust_sniff);
    std::hint::black_box(libgc_rust::rust_gc_wake_decommit_worker as extern "C" fn());
    std::hint::black_box(libipc_rust::transport_native::TransportNative::is_open);
    use libcrypto_rust as _;
    use liburl_rust as _;
    use libunicode_rust as _;
    use libtextcodec_rust as _;
    let mut boot = dross_host::take_bootstrap().expect("native media helper bootstrap");
    let take = |boot: &mut dross_rt::bootstrap::Bootstrap, name: &str| -> Option<OwnedHandle> {
        let index = boot.handles.iter().position(|(key, _)| key == name)?;
        Some(unsafe { OwnedHandle::from_raw(boot.handles.swap_remove(index).1) })
    };
    let control = take(&mut boot, "ladybird-control").expect("media control channel").into_raw();
    let audio_view = take(&mut boot, "audio-view").map(OwnedHandle::into_raw);
    let microphone = take(&mut boot, "microphone").map(OwnedHandle::into_raw);
    for (_, handle) in boot.handles { let _ = dross_rt::sys::close(handle); }
    let arguments: Vec<CString> = std::env::args().map(|value| CString::new(value).unwrap()).collect();
    let status = std::thread::Builder::new().name(name.into()).stack_size(8 << 20)
        .spawn(move || {
            // Each raw capability is moved once to its owning event-loop thread.
            audio::install(audio_view.map(|h| unsafe { OwnedHandle::from_raw(h) }), microphone.map(|h| unsafe { OwnedHandle::from_raw(h) }));
            ladybird_native_core::install_startup_transport(unsafe { OwnedHandle::from_raw(control) }).expect("startup IPC already installed");
            let mut argv: Vec<*mut c_char> = arguments.iter().map(|arg| arg.as_ptr().cast_mut()).collect();
            let argc = argv.len() as i32;
            argv.push(std::ptr::null_mut());
            unsafe { entry(argc, argv.as_mut_ptr()) }
        }).expect("media helper thread").join().expect("media helper terminated");
    dross_c_runtime::finish();
    std::process::exit(status);
}
