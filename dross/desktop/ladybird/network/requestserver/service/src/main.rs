extern crate dross_host;
use dross_rt::{bootstrap::Bootstrap, owned::OwnedHandle};
use std::ffi::CString;
mod options;
unsafe extern "C" {
    fn ladybird_requestserver_main(
        control: u32,
        certificates: *const std::ffi::c_char,
        cache: *const std::ffi::c_char,
        site: *const std::ffi::c_char,
        resource_map: *const std::ffi::c_char,
        cache_mode: i32,
        test_mode: bool,
    ) -> i32;
}
fn take(boot: &mut Bootstrap, name: &str) -> Option<OwnedHandle> {
    let index = boot.handles.iter().position(|(key, _)| key == name)?;
    Some(unsafe { OwnedHandle::from_raw(boot.handles.swap_remove(index).1) })
}
fn main() {
    dross_c_runtime::link();
    ladybird_native_core::link();
    std::hint::black_box(libgc_rust::rust_gc_wake_decommit_worker as extern "C" fn());
    std::hint::black_box(libipc_rust::transport_native::TransportNative::is_open);
    // Retain the original Rust halves of the linked C++ libraries.
    use libcrypto_rust as _;
    use libregex_rust as _;
    use libtextcodec_rust as _;
    use libunicode_rust as _;
    use liburl_rust as _;
    let mut boot = dross_host::take_bootstrap().expect("RequestServer bootstrap");
    let mut options = options::Options {
        certificate: boot.value("certificate-path").map(str::to_owned),
        cache: boot.value("cache-path").map(str::to_owned),
        site: boot.value("top-level-site").map(str::to_owned),
        ..Default::default()
    };
    options
        .parse(std::env::args().skip(1))
        .expect("RequestServer startup options");
    // The launcher maps the original profile cache path to this confined root.
    if let Some(root) = boot.value("ladybird-cache-root") {
        options.cache = Some(root.to_owned());
    }
    let cache_mode = options.mode();
    let certificates = options.certificate.map(|v| CString::new(v).unwrap());
    let cache = options.cache.map(|v| CString::new(v).unwrap());
    let site = options.site.map(|v| CString::new(v).unwrap());
    let resource_map = options.resource_map.map(|v| CString::new(v).unwrap());
    let test_mode = options.test_mode;
    let roots_length = boot
        .value_u64("ladybird-ca-roots-size")
        .map(|v| usize::try_from(v).expect("certificate size"));
    if let Some(roots) = take(&mut boot, "ladybird-ca-roots") {
        ladybird_native_core::install_ca_roots(roots, roots_length).expect("certificate grant");
    }
    let control = take(&mut boot, "ladybird-control")
        .expect("RequestServer control")
        .into_raw();
    if cache_mode != 0 {
        dross_sqlite::initialize(dross_sqlite::Config {
            files: dross_host::files(dross_rt::deadline::Deadline::FOREVER)
                .expect("cache directory"),
            working_directory: "/".into(),
            temporary_directory: "/tmp".into(),
        })
        .expect("persistent cache database");
    } else {
        dross_sqlite::initialize_ephemeral().expect("in-memory database");
    }
    for (_, handle) in boot.handles {
        let _ = dross_rt::sys::close(handle);
    }
    let status = std::thread::Builder::new()
        .name("RequestServer".into())
        .stack_size(8 << 20)
        .spawn(move || unsafe {
            ladybird_requestserver_main(
                control.0,
                certificates
                    .as_ref()
                    .map_or(std::ptr::null(), |v| v.as_ptr()),
                cache.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                site.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                resource_map
                    .as_ref()
                    .map_or(std::ptr::null(), |v| v.as_ptr()),
                cache_mode,
                test_mode,
            )
        })
        .unwrap()
        .join()
        .unwrap();
    dross_c_runtime::finish();
    std::process::exit(status);
}
