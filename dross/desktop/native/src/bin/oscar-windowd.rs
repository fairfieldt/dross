#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
use oscar_desktop_native::windowd::accel::{Accelerated, Times};
// Its main thread reached at most 6.6 KiB of stack on the VAIO (the memory census, 2026-12-12): 64 KiB on
// 32-bit, where the 1 MiB every process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 64 << 10);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("windowd bootstrap");
    let _ = sys::close(bootstrap);
    // The display driver's 2D engine, if the session hands one over: asked for at the first frame, once the scanout
    // is ours, and dropped for the CPU if it ever fails.
    let mut channel = b.handle("engine");
    let mut engine: Option<Accelerated> = None;
    let mut cpu = Times::new("cpu");
    let status = oscar_desktop_native::windowd::run(b, move |server, display| {
        if let Some(channel) = channel.take() {
            match Accelerated::start(channel, display, server) {
                Ok(started) => engine = Some(started),
                Err(why) => dross_rt::println!("windowd: engine: not used: {why}"),
            }
        }
        if let Some(accelerated) = engine.as_mut() {
            oscar_desktop_native::trace::compose();
            if let Some(damage) = accelerated.render(server, display) {
                // Composed and copied are one step on this path: the engine's batch, then the CPU's rectangles.
                oscar_desktop_native::trace::composed(&damage);
                oscar_desktop_native::trace::copied(&damage, oscar_desktop::canvas::Rect::new(0, 0, 4096, 4096));
                return Ok(());
            }
            dross_rt::println!("windowd: engine: failed; the CPU draws from now on");
            engine = None;
            server.damage_everything();
        }
        let start = sys::clock();
        oscar_desktop_native::trace::compose();
        let (canvas, damage) = server.render_damage();
        oscar_desktop_native::trace::composed(&damage);
        display.present_damage(canvas, &damage);
        cpu.cpu_frame(sys::clock().saturating_sub(start), &damage);
        Ok(())
    });
    dross_rt::println!("windowd: ended {status}; the display goes back to the kernel");
    status
}
