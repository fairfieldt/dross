#![no_std]
#![no_main]
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("windowd bootstrap");
    let _ = sys::close(bootstrap);
    let mut stats = oscar_desktop_native::windowd::FrameStats::new(["paint", "present", "-", "-"]);
    oscar_desktop_native::windowd::run(b, move |server, display| {
        let start = sys::clock();
        let (canvas, damage) = server.render_damage();
        let painted = sys::clock();
        display.present_damage(canvas, &damage);
        stats.frame([painted - start, sys::clock() - painted, 0, 0]);
        Ok(())
    })
}
