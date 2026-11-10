//! Diagnostic CPU compositor. Buffers timings until benchmark windows close.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("windowd bootstrap");
    let _ = sys::close(bootstrap);
    let mut rows = Vec::with_capacity(8192);
    let mut measuring = false;
    oscar_desktop_native::windowd::run(b, |server, display| {
        measuring |= server.window_count() >= 2;
        let start = sys::clock();
        let (canvas, damage) = server.render_damage();
        let composed = sys::clock();
        display.present_damage(canvas, &damage);
        let submitted = sys::clock();
        let pixels: u64 = damage.iter().map(|r| r.w as u64 * r.h as u64).sum();
        if measuring && pixels != 0 {
            assert!(rows.len() < 8192, "compositor timing buffer full");
            rows.push((start, composed, submitted, pixels, damage.len()));
        }
        if measuring && server.window_count() == 0 {
            println!("compositor-cost: start_ns,composed_ns,submitted_ns,pixels,rects");
            for (start, composed, submitted, pixels, rects) in rows.drain(..) {
                println!("compositor-cost: {start},{composed},{submitted},{pixels},{rects}");
            }
            println!("compositor-cost all rows flushed");
            measuring = false;
        }
        Ok(())
    })
}
