extern crate dross_host;
use std::ffi::CString;

unsafe extern "C" {
    fn ladybird_compositor_main(control: u32, resource_root: *const std::ffi::c_char) -> i32;
    fn ladybird_install_resources(memory: u32) -> i32;
}

fn main() {
    dross_c_runtime::link();
    ladybird_native_core::link();
    std::hint::black_box(compositor_core::ffi::compositor_core_create);
    std::hint::black_box(libgc_rust::rust_gc_wake_decommit_worker as extern "C" fn());
    std::hint::black_box(libipc_rust::transport_native::TransportNative::is_open);
    let mut boot = dross_host::take_bootstrap().expect("compositor bootstrap");
    let resource_root =
        CString::new(boot.value("resource-root").unwrap_or("/resources")).expect("resource path");
    let index = boot
        .handles
        .iter()
        .position(|(name, _)| name == "ladybird-control")
        .expect("compositor control channel");
    let control = boot.handles.swap_remove(index).1;
    let resources = boot
        .handles
        .iter()
        .position(|(name, _)| name == "ladybird-resources")
        .map(|index| boot.handles.swap_remove(index).1);
    for (_, handle) in boot.handles {
        let _ = dross_rt::sys::close(handle);
    }
    let result = std::thread::Builder::new()
        .name("Compositor".into())
        .stack_size(8 << 20)
        .spawn(move || unsafe {
            if let Some(resources) = resources {
                assert_eq!(ladybird_install_resources(resources.0), 0);
            }
            ladybird_compositor_main(
                control.0,
                if resources.is_some() {
                    std::ptr::null()
                } else {
                    resource_root.as_ptr()
                },
            )
        })
        .expect("compositor thread")
        .join()
        .expect("compositor terminated");
    dross_c_runtime::finish();
    std::process::exit(result);
}
