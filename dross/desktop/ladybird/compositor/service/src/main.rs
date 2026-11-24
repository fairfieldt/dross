extern crate dross_host;
use std::ffi::CString;
use dross_rt::{Error, deadline::Deadline, owned::{Channel, Message}};
#[path = "../../../graphics/lifecycle.rs"]
mod lifecycle;
thread_local! {
    static GRAPHICS_CONTROL: std::cell::RefCell<Option<Channel>> = const { std::cell::RefCell::new(None) };
}

#[unsafe(no_mangle)]
pub extern "C" fn ladybird_graphics_control_ready() -> i32 {
    GRAPHICS_CONTROL.with(|slot| {
        let slot = slot.borrow();
        let Some(channel) = slot.as_ref() else { return 0 };
        match channel.receive(Deadline::IMMEDIATE) {
            Ok(message) if message.bytes() == lifecycle::STOP && message.handle_count() == 0 => 1,
            Err(Error::PeerClosed) => 1,
            Err(Error::ShouldWait | Error::TimedOut) => 0,
            _ => -1,
        }
    })
}

unsafe extern "C" {
    fn ladybird_compositor_main(control: u32, resource_root: *const std::ffi::c_char, graphics_control: u32) -> i32;
    fn ladybird_install_resources(memory: u32) -> i32;
    fn ladybird_compositor_finish();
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
    let graphics_control = boot.handles.iter().position(|(name, _)| name == "ladybird-graphics-control")
        .map(|index| unsafe { Channel::from_raw(boot.handles.swap_remove(index).1) });
    let result = std::thread::Builder::new()
        .name("Compositor".into())
        .stack_size(8 << 20)
        .spawn(move || unsafe {
            ladybird_native_graphics::initialize(&boot).expect("compositor graphics admission");
            let graphics_raw = graphics_control.as_ref().map_or(0, |channel| channel.as_handle().as_raw().0);
            GRAPHICS_CONTROL.with(|slot| *slot.borrow_mut() = graphics_control);
            for (_, handle) in boot.handles {
                let _ = dross_rt::sys::close(handle);
            }
            if let Some(resources) = resources {
                assert_eq!(ladybird_install_resources(resources.0), 0);
            }
            let result = ladybird_compositor_main(
                control.0,
                if resources.is_some() {
                    std::ptr::null()
                } else {
                    resource_root.as_ptr()
                },
                graphics_raw,
            );
            dross_c_runtime::finish();
            ladybird_compositor_finish();
            ladybird_native_graphics::finish();
            GRAPHICS_CONTROL.with(|slot| {
                if let Some(channel) = slot.borrow_mut().take() {
                    // No receipt is sent on unwind/fault or an unproven drain.
                    // EOF may mean the parent crashed; resources are still retired.
                    let _ = channel.try_send(Message::try_from_bytes(&lifecycle::receipt(result)).unwrap());
                }
            });
            result
        })
        .expect("compositor thread")
        .join()
        .expect("compositor terminated");
    std::process::exit(result);
}
