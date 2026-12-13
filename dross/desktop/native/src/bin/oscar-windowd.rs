#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
use oscar_desktop_native::windowd::accel::{Accelerated, Times};
// Its main thread reached at most 6.6 KiB of stack on the VAIO (the memory census, 2026-12-12): 64 KiB on
// 32-bit, where the 1 MiB every process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 64 << 10);
/// Times windowd says HELLO again to an engine that failed before it does without.
const AGAIN: u32 = 3;
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("windowd bootstrap");
    let _ = sys::close(bootstrap);
    // The display driver's 2D engine, if the session hands one over: asked for at the first frame, once the scanout
    // is ours. If it fails (the driver restarted, or the engine hung), HELLO again with an empty heap and draw
    // everything, a few times at most; then the CPU draws from then on.
    let mut channel = b.handle("engine");
    let mut engine: Option<Accelerated> = None;
    let mut again = 0;
    let mut cpu = Times::new("cpu");
    let status = oscar_desktop_native::windowd::run(b, move |server, display| {
        if let Some(channel) = channel.take() {
            match Accelerated::start(channel, display, server) {
                Ok(started) => engine = Some(started),
                Err(why) => dross_rt::println!("windowd: engine: not used: {why}"),
            }
        }
        while let Some(mut accelerated) = engine.take() {
            if accelerated.render(server, display).is_some() {
                engine = Some(accelerated);
                return Ok(());
            }
            server.damage_everything();
            if again == AGAIN {
                dross_rt::println!("windowd: engine: failed; the CPU draws from now on");
                break;
            }
            again += 1;
            match accelerated.again(display, server) {
                Ok(restarted) => {
                    dross_rt::println!("windowd: engine: failed; HELLO again ({again} of {AGAIN}), the heap afresh");
                    engine = Some(restarted);
                }
                Err(why) => dross_rt::println!("windowd: engine: failed, and again: {why}; the CPU draws from now on"),
            }
        }
        let start = sys::clock();
        let (canvas, damage) = server.render_damage();
        display.present_damage(canvas, &damage);
        cpu.cpu_frame(sys::clock().saturating_sub(start), &damage);
        Ok(())
    });
    dross_rt::println!("windowd: ended {status}; the display goes back to the kernel");
    status
}
