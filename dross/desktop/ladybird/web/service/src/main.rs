// SPDX-License-Identifier: BSD-2-Clause
extern crate dross_host;
use libweb_bindings_rust as _;
use libweb_content_blocker_rust as _;
use libgc_rust as _;
use libxml_rust as _;
use libimagedecoders_rust as _;
use std::ffi::CString;

unsafe extern "C" {
    fn ladybird_webcontent_main(argc: i32, argv: *mut *mut std::ffi::c_char) -> i32;
    fn ladybird_install_resources(memory: u32) -> i32;
    fn ladybird_destroy_event_loop();
}

fn main() {
    dross_c_runtime::link();
    ladybird_native_core::link();
    let mut boot = dross_host::take_bootstrap().expect("WebContent bootstrap");
    let index = boot.handles.iter().position(|(name, _)| name == "ladybird-control")
        .expect("WebContent control channel");
    let control = unsafe { dross_rt::owned::OwnedHandle::from_raw(boot.handles.swap_remove(index).1) };
    ladybird_native_core::install_startup_transport(control).expect("install WebContent control");
    let index = boot.handles.iter().position(|(name, _)| name == "ladybird-resources")
        .expect("WebContent resources");
    let resources = boot.handles.swap_remove(index).1;
    let strings: Vec<CString> = std::env::args().map(|arg| CString::new(arg).expect("native argument")).collect();
    for (_, handle) in boot.handles { let _ = dross_rt::sys::close(handle); }
    let result = std::thread::Builder::new().name("WebContent".into()).stack_size(16 << 20)
        .spawn(move || {
            assert_eq!(unsafe { ladybird_install_resources(resources.0) }, 0);
            let mut arguments: Vec<_> = strings.iter().map(|arg| arg.as_ptr().cast_mut()).collect();
            let result = unsafe { ladybird_webcontent_main(arguments.len() as i32, arguments.as_mut_ptr()) };
            dross_c_runtime::finish();
            unsafe { ladybird_destroy_event_loop() };
            result
        }).expect("WebContent thread").join().expect("WebContent terminated");
    std::process::exit(result);
}
