// SPDX-License-Identifier: BSD-2-Clause
extern crate dross_host;
mod children;
mod local_file;
use libweb_bindings_rust as _;
use libweb_content_blocker_rust as _;
use libgc_rust as _;
use libxml_rust as _;
use libimagedecoders_rust as _;
use oscar_ladybird_shell as shell;
use std::ffi::CString;

unsafe extern "C" {
    fn ladybird_web_frontend_smoke(font: *const u8, length: usize, rasterize: bool) -> i32;
    fn ladybird_install_resources(memory: u32) -> i32;
    fn ladybird_browser_main(window: *mut std::ffi::c_void, initial_url: *const std::ffi::c_char) -> i32;
    fn ladybird_browser_open_file(raw: u32, url: *const std::ffi::c_char) -> i32;
    fn ladybird_destroy_event_loop();
}

fn run(mut boot: dross_rt::bootstrap::Bootstrap) {
    let rasterize = boot.handles.iter().any(|(name, _)| name == "ladybird-compositor-image");
    children::install(&mut boot).expect("install browser helpers");
    let resources = children::ladybird_resource_bundle();
    if resources >= 0 {
        assert_eq!(unsafe { ladybird_install_resources(resources as u32) }, 0);
    }
    if let Some(index) = boot.handles.iter().position(|(name, _)| name == "window") {
        let channel = boot.handles.swap_remove(index).1;
        let index = boot.handles.iter().position(|(name, _)| name == "ladybird-ui-font").expect("browser font");
        let font = unsafe { dross_rt::owned::OwnedHandle::from_raw(boot.handles.swap_remove(index).1) }
            .try_into_memory().map_err(|failure| failure.error).expect("font memory");
        let font_size = boot.value_u64("ladybird-ui-font-size").expect("font length");
        assert!((1..=16 * 1024 * 1024).contains(&font_size), "font length range");
        let mapping = font.map(0, font_size.checked_add(4095).expect("font size overflow") & !4095, dross_rt::abi::vm::READ).expect("font mapping");
        let window = unsafe { shell::oscar_ladybird_open(channel.0,
            boot.value_u64("width").unwrap_or(1024).try_into().unwrap(),
            boot.value_u64("height").unwrap_or(768).try_into().unwrap(),
            shell::Bytes { data: mapping.address() as *const u8, len: font_size.try_into().unwrap() }) };
        assert!(!window.is_null(), "open browser window");
        if let Some(index) = boot.handles.iter().position(|(name, _)| name == "picker") {
            let channel = boot.handles.swap_remove(index).1;
            assert_eq!(unsafe { shell::oscar_ladybird_set_picker(window, channel.0) }, 0);
        }
        drop(mapping);
        drop(font);
        dross_sqlite::initialize(dross_sqlite::Config {
            files: dross_host::files(dross_rt::deadline::Deadline::from_now(dross_rt::deadline::Duration::from_secs(5))).expect("profile directory"),
            working_directory: "/".into(), temporary_directory: "/".into(),
        }).expect("initialize profile SQLite");
        let url = CString::new(std::env::args().nth(1).unwrap_or_else(|| "about:blank".into())).expect("initial URL");
        if let Some(index) = boot.handles.iter().position(|(name, _)| name == "ladybird-open-file") {
            let selected_url = CString::new(boot.value("ladybird-open-url").expect("selected file URL")).expect("selected URL");
            let file = boot.handles.swap_remove(index).1;
            assert_eq!(unsafe { ladybird_browser_open_file(file.0, selected_url.as_ptr()) }, 0, "bind selected file");
        }
        let result = unsafe { ladybird_browser_main(window.cast(), url.as_ptr()) };
        unsafe { shell::oscar_ladybird_destroy(window) };
        assert_eq!(result, 0, "browser event loop");
    } else {
        dross_sqlite::initialize_ephemeral().expect("initialize native SQLite");
        let font = include_bytes!("../../target/upstream/Base/res/fonts/SerenitySans-Regular.ttf");
        assert_eq!(unsafe { ladybird_web_frontend_smoke(font.as_ptr(), font.len(), rasterize) }, 0);
        println!("ladybird-web: native browser engine acceptance passed");
    }
    children::shutdown().expect("stop browser helpers");
    local_file::clear();
    for (_, handle) in boot.handles { let _ = dross_rt::sys::close(handle); }
}

fn main() {
    dross_c_runtime::link();
    ladybird_native_core::link();
    let boot = dross_host::take_bootstrap().expect("browser bootstrap");
    std::thread::Builder::new().name("Ladybird Web".into()).stack_size(16 * 1024 * 1024)
        .spawn(move || {
            run(boot);
            // C++ singleton teardown may unregister native timers and notifiers.
            // Keep it on their event-loop thread, before that thread exits.
            dross_c_runtime::finish();
            unsafe { ladybird_destroy_event_loop() };
        }).unwrap().join().unwrap();
}
