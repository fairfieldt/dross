//! oscar-copy-cost: what windowd's copy of a composed frame into the display costs on this machine
//! (windowd::cost::copy), for the VAIO's question of whether the copy into video memory dominates a big redraw.
//! It times each target it is given, then ordinary memory for comparison, prints `copy-cost:` lines and a short
//! summary that fits the kernel's console in its large font (for a camera), and exits 0. A kit of its own:
//! vaio/perf/copy-cost.conf; vaio/perf/README.md has the commands for vaio-vm and the machine.
//!
//! Targets, each optional:
//! - `vram`: the ATI RV100/M6's video memory (BAR 0, found through `pci`), 4 MiB in, past the firmware's
//!   framebuffer and unseen, mapped as radeond maps its scanout surface, which windowd draws into on the VAIO: device
//!   memory, uncached (i586 paging gives it PCD|PWT; the TM5800 has no MTRRs or PAT). The panel's 1280x600.
//! - `display`: the firmware's framebuffer as the kernel hands it to a session (values `width`, `height`, `stride`,
//!   init's `$display-width` and so on). The kernel maps that kind of memory cacheable on i586, so on the machine
//!   this says what a cacheable mapping of video memory gives; QEMU's is plain host memory.
//! - `scanout`: a display driver's channel, whose surface it takes as windowd does (it then times PRESENT too).
//!
//! Value `rounds` (default 200; a whole screen gets a tenth of them).
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use dross_abi::vm;
use dross_rt::{Handle, bootstrap::Bootstrap, pci::Pci, println, sys};
use oscar_desktop_native::{scanout::Scanout, windowd::cost};

dross_rt::main!(main, stack = 256 << 10);

const ATI: u16 = 0x1002;
/// radeond's: the Mobility M6 (the VAIO's) and the Radeon 7000/VE (QEMU's ati-vga rv100).
const RV100: [u16; 4] = [0x4c59, 0x4c5a, 0x5159, 0x515a];
/// The panel's size, which radeond's surface has on the VAIO and on vaio-vm.
const PANEL: (u32, u32) = (1280, 600);
/// Past the firmware's 800x600 framebuffer at the start of video memory, and inside the M6's 8 MiB.
const VRAM_AT: u64 = 4 << 20;

/// The value of `key=` in a `copy-cost:` line.
fn field<'a>(line: &'a str, key: &str) -> &'a str {
    line.split(' ').find_map(|word| word.strip_prefix(key).and_then(|rest| rest.strip_prefix('='))).unwrap_or("?")
}

/// Video memory through pcid, mapped as radeond maps its surface.
fn vram(pci: Handle) -> Result<*mut u32, String> {
    let pci = Pci::with_timeout(pci, 2000);
    let bdf = RV100.iter().find_map(|&id| pci.find(ATI, id, 0).ok()).ok_or("no RV100")?;
    let device = pci.open(bdf).map_err(|e| alloc::format!("open: {e:?}"))?;
    let bar = device.info.bars[0];
    let bytes = (PANEL.0 as u64 * PANEL.1 as u64 * 4).next_multiple_of(4096);
    if bar.size < VRAM_AT + bytes {
        return Err(alloc::format!("BAR 0 is {} bytes", bar.size));
    }
    let command = device.config_read(4, 2).map_err(|e| alloc::format!("command: {e:?}"))?;
    if command & 2 == 0 {
        return Err("memory decoding is off".into());
    }
    let grant = device.bar_grant(0).map_err(|e| alloc::format!("BAR grant: {e:?}"))?;
    let memory = sys::mem_physical(grant, bar.phys + VRAM_AT, bytes).map_err(|e| alloc::format!("memory: {e:?}"))?;
    let at = sys::vm_map(memory, 0, bytes, 0, vm::READ | vm::WRITE).map_err(|e| alloc::format!("map: {e:?}"))?;
    Ok(at as *mut u32)
}

fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("copy-cost bootstrap");
    let rounds = b.value_u64("rounds").unwrap_or(200) as u32;
    // (name, pixels, width, height, stride)
    let mut targets: Vec<(&str, *mut u32, u32, u32, u32)> = Vec::new();
    if let Some(display) = b.handle("display") {
        let geometry = b.value_u64("width").zip(b.value_u64("height")).zip(b.value_u64("stride"));
        let bytes = sys::mem_size(display).unwrap_or(0);
        match geometry {
            Some(((width, height), stride)) if stride >= width && stride * height * 4 <= bytes => {
                let at = sys::vm_map(display, 0, bytes, 0, vm::READ | vm::WRITE).expect("map framebuffer");
                targets.push(("display", at as *mut u32, width as u32, height as u32, stride as u32));
            }
            _ => println!("copy-cost: display needs %width, %height and %stride inside its {bytes} bytes"),
        }
    }
    if let Some(pci) = b.handle("pci") {
        match vram(pci) {
            Ok(at) => targets.push(("vram", at, PANEL.0, PANEL.1, PANEL.0)),
            Err(why) => println!("copy-cost: no video memory: {why}"),
        }
    }
    let mut scanout = None;
    if let Some(channel) = b.handle("scanout") {
        match Scanout::acquire_within(channel, 30_000) {
            Ok(taken) => {
                let (width, height) = taken.dimensions();
                let (at, _, stride) = taken.shared_memory();
                targets.push(("scanout", at as *mut u32, width, height, stride));
                scanout = Some(taken);
            }
            Err(error) => println!("copy-cost: the scanout refused: {error:?}"),
        }
    }
    if targets.is_empty() {
        println!("copy-cost: nothing to measure");
        return 1;
    }
    let mut memory = alloc::vec![0u32; PANEL.0 as usize * PANEL.1 as usize];
    targets.push(("memory", memory.as_mut_ptr(), PANEL.0, PANEL.1, PANEL.0));
    let mut lines = Vec::new();
    for &(target, at, width, height, stride) in &targets {
        println!("copy-cost: {target} {width}x{height} stride {stride} px, {rounds} rounds");
        cost::copy(target, at, width, height, stride, rounds, sys::clock, |line| {
            println!("{line}");
            lines.push(String::from(line));
        });
    }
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
    // What a trace mark costs (vaio/perf): batches of 64 marks, against the same number of the cheapest system call,
    // the clock, which every mark also reads. Nanoseconds a call, the median batch's.
    let per_call = |call: &dyn Fn()| {
        let mut batches: Vec<u64> = (0..64).map(|_| {
            let start = sys::clock();
            for _ in 0..64 {
                call();
            }
            (sys::clock() - start) / 64
        }).collect();
        batches.sort_unstable();
        batches[batches.len() / 2]
    };
    let mark_ns = per_call(&|| sys::trace_mark(dross_abi::trace::SCENARIO, 0, 0, 0));
    let clock_ns = per_call(&|| { core::hint::black_box(sys::clock()); });
    println!("copy-cost: trace mark_ns={mark_ns} clock_call_ns={clock_ns}");
    // The summary, under 80 columns a line, one a target and shape: whole screens and text lines, each method's
    // median, the windowd loop's rate and its first round.
    println!("copy-cost summary: a trace mark {mark_ns} ns, a clock call {clock_ns} ns");
    println!("copy-cost summary, ms: target damage, windowd's loop, row copies, MB/s, first round");
    let ms = |line: &str, key| field(line, key).parse::<u64>()
        .map_or(String::from("?"), |ns| alloc::format!("{}.{:03}", ns / 1_000_000, ns / 1000 % 1000));
    for line in lines.iter().filter(|line| field(line, "method") == "windowd" && matches!(field(line, "shape"), "full" | "line")) {
        let (target, shape) = (field(line, "target"), field(line, "shape"));
        let rows = lines.iter().find(|other| field(other, "method") == "rows" && field(other, "target") == target
                                     && field(other, "shape") == shape).map_or(String::from("?"), |other| ms(other, "median_ns"));
        println!("{target:7} {:>4}x{:<4} {:>8} {:>8} {:>5} MB/s first {}", field(line, "w"), field(line, "h"),
                 ms(line, "median_ns"), rows, field(line, "mb_per_s"), ms(line, "cold_ns"));
    }
    println!("copy-cost: finished");
    0
}
