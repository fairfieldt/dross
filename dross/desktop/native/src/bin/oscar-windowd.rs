#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
// Its main thread reached at most 6.6 KiB of stack on the VAIO (the memory census, 2026-12-12): 64 KiB on
// 32-bit, where the 1 MiB every process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 64 << 10);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("windowd bootstrap");
    let _ = sys::close(bootstrap);
    let status = oscar_desktop_native::windowd::run(b, |server, display| {
        oscar_desktop_native::trace::compose();
        let (canvas, damage) = server.render_damage();
        oscar_desktop_native::trace::composed(&damage);
        display.present_damage(canvas, &damage);
        Ok(())
    });
    dross_rt::println!("windowd: ended {status}; the display goes back to the kernel");
    status
}
