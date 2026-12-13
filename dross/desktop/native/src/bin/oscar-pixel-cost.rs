//! oscar-pixel-cost: what desktop/core's pixel loops and the window server's frames cost on this machine at 32 and at
//! 16 bits, scalar and with MMX (windowd::pixel_cost), for the VAIO's 18-bit panel behind PCI. It times each loop and
//! frame into video memory and then ordinary memory, prints `pixel-cost:` lines and a summary that fits the kernel's
//! console in its large font (for a camera), and exits 0. A kit of its own: vaio/pixels16/pixel_cost.py.
//!
//! - `vram`: the ATI RV100/M6's video memory (BAR 0, found through `pci`), 4 MiB in, past the firmware's
//!   framebuffer and unseen, mapped as radeond maps its scanout surface: device memory, uncached on i586 (PCD|PWT; the
//!   TM5800 has no MTRRs or PAT).
//! - `memory`: ordinary memory.
//!
//! Value `rounds` (default 300): cells per loop and per frame; text lines a tenth as many, whole screens a fiftieth
//! (a tenth for frames).
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use dross_abi::vm;
use dross_rt::{Handle, bootstrap::Bootstrap, pci::Pci, println, sys};
use oscar_desktop::pixels::Engine;
use oscar_desktop_native::windowd::pixel_cost::{self, SCREEN};

dross_rt::main!(main, stack = 256 << 10);

const ATI: u16 = 0x1002;
/// radeond's: the Mobility M6 (the VAIO's) and the Radeon 7000/VE (QEMU's ati-vga rv100).
const RV100: [u16; 4] = [0x4c59, 0x4c5a, 0x5159, 0x515a];
/// Past the firmware's 800x600 framebuffer at the start of video memory, and inside the M6's 8 MiB.
const VRAM_AT: u64 = 4 << 20;

/// Video memory through pcid, mapped as radeond maps its surface.
fn vram(pci: Handle) -> Result<*mut u8, String> {
    let pci = Pci::with_timeout(pci, 2000);
    let bdf = RV100.iter().find_map(|&id| pci.find(ATI, id, 0).ok()).ok_or("no RV100")?;
    let device = pci.open(bdf).map_err(|e| alloc::format!("open: {e:?}"))?;
    let bar = device.info.bars[0];
    let bytes = (SCREEN.0 as u64 * SCREEN.1 as u64 * 4).next_multiple_of(4096);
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
    Ok(at as *mut u8)
}

fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("pixel-cost bootstrap");
    let rounds = b.value_u64("rounds").unwrap_or(300) as u32;
    println!("pixel-cost: engines {:?}, best {}, {rounds} rounds",
             pixel_cost::engines().iter().map(|e| e.name()).collect::<Vec<_>>(), Engine::best().name());
    // MMX's loops give what the scalar ones do, here on this CPU, or the numbers mean nothing.
    let agreed = pixel_cost::agree();
    match &agreed {
        Ok(()) => println!("pixel-cost: MMX and scalar agree bit for bit"),
        Err(why) => println!("pixel-cost: MMX and scalar differ: {why}"),
    }
    let mut lines = Vec::new();
    let mut say = |line: &str| {
        println!("{line}");
        lines.push(String::from(line));
    };
    match b.handle("pci").map(vram) {
        // SAFETY: a whole screen of video memory that nothing shows or uses.
        Some(Ok(at)) => unsafe {
            pixel_cost::loops("vram", at, true, rounds, sys::clock, &mut say);
            pixel_cost::frames("vram", at, rounds, sys::clock, &mut say);
        },
        Some(Err(why)) => println!("pixel-cost: no video memory: {why}"),
        None => println!("pixel-cost: no pci"),
    }
    let mut memory = alloc::vec![0u32; SCREEN.0 as usize * SCREEN.1 as usize];
    // SAFETY: a whole screen of this program's own.
    unsafe {
        pixel_cost::loops("memory", memory.as_mut_ptr() as *mut u8, false, rounds, sys::clock, &mut say);
        pixel_cost::frames("memory", memory.as_mut_ptr() as *mut u8, rounds, sys::clock, &mut say);
    }
    println!("px: agree={} copy={} convert/fill={}", agreed.is_ok(), Engine::best_copy().name(), Engine::best().name());
    for line in pixel_cost::summary(&lines) {
        println!("px: {line}");
    }
    println!("pixel-cost: finished");
    if agreed.is_ok() { 0 } else { 1 }
}
