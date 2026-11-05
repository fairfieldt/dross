//! Feed the already-armed LCD Deck EFCH watchdog. No timeout, decode, reboot
//! policy or start/stop programming: the validated WDAT loader owns those.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, Error, bootstrap::Bootstrap, pci::Pci, println, sys};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let b = Bootstrap::read(handle).expect("watchdog bootstrap");
    let _ = sys::close(handle);
    let pci = Pci::new(b.handle("pci").expect("PCI identity queries"));
    assert_eq!(pci.find(0x1002, 0x163f, 0), Ok(0x0400), "not the LCD Deck GPU");
    assert_eq!(pci.find(0x1022, 0x790b, 0), Ok(0x00a0), "not the EFCH SMBus");
    let resource = b.handle("resource/physical").expect("watchdog MMIO page");
    let memory = sys::mem_physical(resource, 0xfed8_0000, 4096).expect("watchdog memory");
    let at = sys::vm_map(memory, 0, 4096, 0, 3).expect("watchdog mapping");
    let _ = sys::close(resource);
    let _ = sys::close(memory);
    // Linux sp5100_tco.c: EFCH ACPI MMIO alias, decode, one-second resolution,
    // START and TRIGGER. The loader has already verified the exact WDAT layout.
    let read8 = |offset| unsafe { ((at + offset) as *const u8).read_volatile() };
    let read32 = |offset| unsafe { ((at + offset) as *const u32).read_volatile() };
    assert_ne!(read8(0x300) & 0x80, 0, "watchdog decode disabled");
    assert_eq!(read8(0x303) & 15, 3, "unexpected watchdog resolution");
    assert_ne!(read8(0x304) & 2, 0, "ACPI MMIO alias disabled");
    assert_eq!(read32(0xb00) & 1, 1, "watchdog not running");
    assert!((1..=120).contains(&(read32(0xb04) & 0xffff)), "unexpected watchdog countdown");
    let seconds = b.value_u64("seconds");
    assert!(seconds.is_none_or(|s| (1..=86400).contains(&s)), "invalid test lifetime");
    let stop = seconds.map_or(u64::MAX, |s| sys::after_ms(s * 1000));
    let wake = sys::notify_create().expect("watchdog timer");
    println!("watchdog: feeding the 120-second recovery timer");
    while sys::clock() < stop {
        let control = read32(0xb00);
        assert_eq!(control & 1, 1, "watchdog stopped unexpectedly");
        unsafe { ((at + 0xb00) as *mut u32).write_volatile(control | 0x80); }
        assert!((119..=120).contains(&(read32(0xb04) & 0xffff)), "watchdog trigger did not reload");
        assert_eq!(sys::notify_wait(wake, sys::after_ms(1000)), Err(Error::TimedOut));
    }
    println!("watchdog: test lifetime ended; recovery timer remains armed");
    0
}
