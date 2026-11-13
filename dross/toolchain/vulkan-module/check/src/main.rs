//! Loads the module granted as `vulkan-driver`. The probe module runs its checks; a GPU driver must refuse a
//! channel with no GPU service behind it and then offer no Vulkan procedure. Refuses the program granted as
//! `not-a-module`. Exits 0 when everything passed.
extern crate dross_host;
use dross_driver_module::{ABI, HOST_ABI, KIND_VULKAN, VULKAN_DRIVER, load};
use dross_rt::abi::rights;
use dross_rt::sys;
use std::ffi::CStr;
use std::time::Instant;

fn main() {
    let boot = dross_host::take_bootstrap().expect("bootstrap");
    let handle = |name| boot.handles.iter().find(|(n, _)| n == name).map(|(_, h)| *h);
    let grant = handle(VULKAN_DRIVER).expect("a vulkan-driver grant");
    // What a program passes on: no write access.
    let module = sys::dup(grant, rights::READ | rights::EXECUTE | rights::MAP).expect("attenuate");
    let start = Instant::now();
    let loaded = match load(module) {
        Ok(loaded) => loaded,
        Err(e) => fail(&format!("load: {e}")),
    };
    let elapsed = start.elapsed();
    let m = loaded.module;
    let family = unsafe { CStr::from_ptr(m.family) }.to_string_lossy();
    println!("module check: loaded {family} at {:#x}, {} KiB, in {} us", loaded.base, loaded.span / 1024,
             elapsed.as_micros());
    if m.abi != ABI || m.host_abi != HOST_ABI || m.kind != KIND_VULKAN {
        fail("unexpected module table");
    }
    if family != "probe" {
        driver(m);
    } else {
        probe(m);
    }
    refusals(grant, handle("not-a-module"));
    println!("module check: passed");
}

/// A GPU driver given a channel whose other end is closed: admission fails, and Vulkan stays unavailable.
fn driver(m: &dross_driver_module::ModuleV1) {
    let instance = c"vkCreateInstance".as_ptr();
    if !unsafe { (m.get_instance_proc_addr)(std::ptr::null_mut(), instance) }.is_null()
        || !unsafe { (m.get_device_proc_addr)(std::ptr::null_mut(), c"vkQueueSubmit".as_ptr()) }.is_null()
    {
        fail("a Vulkan procedure before initialize");
    }
    let (ours, theirs) = sys::channel_create().expect("channel");
    let _ = sys::close(ours);
    let start = Instant::now();
    let status = unsafe { (m.initialize)(&theirs.0, 1) };
    println!("module check: admission without a GPU service returned {status} in {} ms", start.elapsed().as_millis());
    if status == 0 {
        fail("admitted a channel with no GPU service");
    }
    if !unsafe { (m.get_instance_proc_addr)(std::ptr::null_mut(), instance) }.is_null() {
        fail("a Vulkan procedure after refused admission");
    }
}

fn probe(m: &dross_driver_module::ModuleV1) {
    let before = unsafe { (m.get_instance_proc_addr)(std::ptr::null_mut(), c"dross_probe_run".as_ptr()) };
    if !before.is_null() {
        fail("a procedure before initialize");
    }
    let status = unsafe { (m.initialize)(std::ptr::null(), 0) };
    if status != 0 {
        fail(&format!("initialize: {status}"));
    }
    let run = unsafe { (m.get_instance_proc_addr)(std::ptr::null_mut(), c"dross_probe_run".as_ptr()) };
    if run.is_null() {
        fail("no dross_probe_run");
    }
    let run: extern "C" fn() -> u32 = unsafe { std::mem::transmute(run) };
    let failed = run();
    if failed != 0 {
        fail(&format!("{failed} probe checks failed"));
    }
}

fn refusals(grant: sys::Handle, other: Option<sys::Handle>) {
    // A module is a shared object for this CPU; an executable is not one.
    if let Some(other) = other {
        match load(other) {
            Ok(_) => fail("loaded an executable as a module"),
            Err(e) => println!("module check: refused an executable: {e}"),
        }
    }
    // Without EXECUTE the text can't be mapped.
    let no_exec = sys::dup(grant, rights::READ | rights::MAP).expect("attenuate");
    match load(no_exec) {
        Ok(_) => fail("mapped module text without EXECUTE"),
        Err(e) => println!("module check: refused a grant without EXECUTE: {e}"),
    }
}

fn fail(what: &str) -> ! {
    println!("module check: FAILED: {what}");
    std::process::exit(1);
}
