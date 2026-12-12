//! oscar-copy-cost: what windowd's copy of a composed frame into the display costs on this machine
//! (windowd::cost::copy), for the VAIO's question of whether the copy into video memory dominates a big redraw.
//! It prints `copy-cost:` lines (one per target, method and shape) and then a short summary that fits the kernel's
//! console in its large font, for a camera, and exits 0. A kit of its own: vaio/copy-cost.conf, and
//! vaio/perf/README.md for the commands on vaio-vm and on the machine.
//!
//! Bootstrap: either `display`, the firmware's framebuffer, with values `width`, `height` and `stride` (init's
//! `$display-width` and so on), or `scanout`, a display driver's channel, whose surface it takes as windowd would.
//! On the VAIO both are the M6's video memory behind the same PCI window, mapped uncached alike (no MTRRs or PAT:
//! i586 paging gives device memory PCD|PWT); the firmware's leaves the kernel's console on the screen for the summary.
//! Value `rounds` (default 200; a whole screen gets a tenth of them).
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use dross_abi::vm;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use oscar_desktop_native::scanout::Scanout;

dross_rt::main!(main, stack = 256 << 10);

/// The value of `key=` in a `copy-cost:` line.
fn field<'a>(line: &'a str, key: &str) -> &'a str {
    line.split(' ').find_map(|word| word.strip_prefix(key).and_then(|rest| rest.strip_prefix('='))).unwrap_or("?")
}

fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("copy-cost bootstrap");
    let rounds = b.value_u64("rounds").unwrap_or(200) as u32;
    let mut scanout = None;
    let (at, width, height, stride, what) = if let Some(display) = b.handle("display") {
        let geometry = b.value_u64("width").zip(b.value_u64("height")).zip(b.value_u64("stride"));
        let Some(((width, height), stride)) = geometry else {
            println!("copy-cost: display needs %width, %height and %stride");
            return 1;
        };
        let bytes = sys::mem_size(display).expect("framebuffer size");
        if stride < width || stride * height * 4 > bytes {
            println!("copy-cost: {width}x{height} stride {stride} doesn't fit {bytes} bytes");
            return 1;
        }
        let at = sys::vm_map(display, 0, bytes, 0, vm::READ | vm::WRITE).expect("map framebuffer");
        (at as *mut u32, width as u32, height as u32, stride as u32, "firmware framebuffer")
    } else if let Some(channel) = b.handle("scanout") {
        let taken = match Scanout::acquire_within(channel, 30_000) {
            Ok(taken) => scanout.insert(taken),
            Err(error) => {
                println!("copy-cost: the scanout refused: {error:?}");
                return 1;
            }
        };
        let (width, height) = taken.dimensions();
        let (at, _, stride) = taken.shared_memory();
        (at as *mut u32, width, height, stride, "scanout surface")
    } else {
        println!("copy-cost: needs `display` or `scanout`");
        return 1;
    };
    println!("copy-cost: {what} {width}x{height} stride {stride} px, {rounds} rounds");
    let mut lines = Vec::new();
    oscar_desktop_native::windowd::cost::copy(at, width, height, stride, rounds, sys::clock, |line| {
        println!("{line}");
        lines.push(String::from(line));
    });
    // What windowd waits for after each frame on a scanout: the driver's answer to PRESENT.
    if let Some(scanout) = scanout.as_mut() {
        let mut times = Vec::new();
        for _ in 0..=rounds {
            let start = sys::clock();
            if scanout.present_ready().is_err() {
                println!("copy-cost: PRESENT failed");
                return 1;
            }
            times.push(sys::clock() - start);
        }
        let cold = times.remove(0);
        times.sort_unstable();
        println!("copy-cost: target=scanout method=present shape=none cold_ns={cold} min_ns={} median_ns={} max_ns={}",
                 times[0], times[times.len() / 2], times[times.len() - 1]);
    }
    // The summary, under 80 columns a line: the median of each, and the cold first round.
    println!("copy-cost summary ({what} {width}x{height}): median, MB/s, first round");
    for line in lines.iter().filter(|line| line.contains("target=")) {
        let ms = |key| field(line, key).parse::<u64>().map_or(String::from("?"), |ns| alloc::format!("{}.{:03}", ns / 1_000_000, ns / 1000 % 1000));
        println!("{:7} {:7} {:4} {:>9}x{:<4} {:>9} ms {:>5} MB/s cold {} ms", field(line, "target"), field(line, "method"),
                 field(line, "shape"), field(line, "w"), field(line, "h"), ms("median_ns"),
                 field(line, "mb_per_s"), ms("cold_ns"));
    }
    println!("copy-cost: finished");
    0
}
