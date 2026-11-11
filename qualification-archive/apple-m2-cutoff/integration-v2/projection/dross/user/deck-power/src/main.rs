//! Platform power/input owner for the LCD Deck. No sleep entry is exposed until
//! firmware AML, CPU/device resume and watchdog lifecycles are all implemented.
#![no_std]
#![no_main]
extern crate alloc;

use deck_power::rtc::{Rtc, RtcIo};
use deck_power::{Button, ButtonEvent, Ec, EcIo, Telemetry, VolumeKeys};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, pci::Pci, println, sys};

dross_rt::main!(main);

unsafe fn input8(port: u16) -> u8 {
    let value: u8;
    unsafe {
        core::arch::asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags));
    }
    value
}
unsafe fn output8(port: u16, value: u8) {
    unsafe {
        core::arch::asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}
unsafe fn input16(port: u16) -> u16 {
    let value: u16;
    unsafe {
        core::arch::asm!("in ax, dx", in("dx") port, out("ax") value, options(nomem, nostack, preserves_flags));
    }
    value
}
unsafe fn output16(port: u16, value: u16) {
    unsafe {
        core::arch::asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack, preserves_flags));
    }
}

struct Ports;
impl EcIo for Ports {
    fn status(&mut self) -> u8 {
        unsafe { input8(deck_power::EC_STATUS) }
    }
    fn read_data(&mut self) -> u8 {
        unsafe { input8(deck_power::EC_DATA) }
    }
    fn write_command(&mut self, value: u8) {
        unsafe { output8(deck_power::EC_STATUS, value) }
    }
    fn write_data(&mut self, value: u8) {
        unsafe { output8(deck_power::EC_DATA, value) }
    }
    fn now_us(&mut self) -> u64 {
        sys::clock() / 1000
    }
    fn relax(&mut self) {
        sys::yield_now();
    }
}

struct RtcPorts {
    nmi_masked: bool,
}
impl RtcIo for RtcPorts {
    fn nmi_masked(&mut self) -> bool {
        self.nmi_masked
    }
    fn select(&mut self, index_with_nmi: u8) {
        unsafe { output8(0x70, index_with_nmi) }
    }
    fn read_data(&mut self) -> u8 {
        unsafe { input8(0x71) }
    }
    fn write_data(&mut self, value: u8) {
        unsafe { output8(0x71, value) }
    }
    fn now_us(&mut self) -> u64 {
        sys::clock() / 1000
    }
    fn relax(&mut self) {
        sys::yield_now();
    }
}

fn rtc_check(b: &Bootstrap, fire: bool) -> i32 {
    let nmi_masked = match b.value("rtc-nmi-mask") {
        Some("0") => false,
        Some("1") => true,
        _ => {
            println!("deck-power: RTC check requires rtc-nmi-mask 0 or 1");
            return 1;
        }
    };
    if !ioport(b, "rtc", 0x70, 2) {
        println!("deck-power: RTC check requires rtc ports 0x70/2");
        return 1;
    }
    // Deck LCD FADT DAY_ALRM=0x0d, MON_ALRM=0. Kernel clock initialization has
    // already read the RTC before init; this one-shot is its exclusive owner.
    let mut rtc = Rtc::new(RtcPorts { nmi_masked }, 50_000, 0x0d, 0);
    if fire {
        println!("deck-power: RTC fire check begin, +3s, awake, NMI masked={nmi_masked}");
        return match rtc.check_fire_relative(3) {
            Ok(check) => {
                println!("deck-power: RTC fire check passed, time={:02}:{:02}:{:02} target={:02}:{:02}:{:02} elapsed={}us flags={:#x} control={:#x} day={:x?}->{:x?}; original alarm restored, AIE off",
                    check.before.hour,check.before.minute,check.before.second,
                    check.target.hour,check.target.minute,check.target.second,
                    check.elapsed_us,check.flags,check.original_control,check.day_before,check.day_armed);
                if let Some(ready) = b.handle("ready") {
                    if let Err(error) = sys::channel_write(ready,b"deck-power rtc-fired-restored\n",&[]) {
                        println!("deck-power: RTC fire readiness failed {error:?}");
                        return 1;
                    }
                }
                0
            }
            Err(error) => { println!("deck-power: RTC fire check failed {error:?}; no readiness"); 1 }
        };
    }
    println!("deck-power: RTC check begin, +30s, NMI masked={nmi_masked}");
    match rtc.check_relative(30) {
        Ok(check) => {
            println!(
                "deck-power: RTC check passed, time={:02}:{:02}:{:02} target={:02}:{:02}:{:02} control={:#x}; original alarm restored, AIE off",
                check.before.hour,
                check.before.minute,
                check.before.second,
                check.target.hour,
                check.target.minute,
                check.target.second,
                check.original_control
            );
            0
        }
        Err(error) => {
            println!("deck-power: RTC check failed {error:?}");
            1
        }
    }
}

fn ioport(b: &Bootstrap, name: &str, base: u16, count: u32) -> bool {
    let Some(h) = b.handle(name) else {
        return false;
    };
    sys::ioport_enable(h, base, count).expect("platform I/O access");
    let _ = sys::close(h);
    true
}

fn wait_input_empty() -> Result<(), &'static str> {
    let deadline = sys::after_ms(50);
    while unsafe { input8(0x64) } & 2 != 0 {
        if sys::clock() >= deadline {
            return Err("i8042 input timeout");
        }
        sys::yield_now();
    }
    Ok(())
}
fn controller_command(value: u8) -> Result<(), &'static str> {
    wait_input_empty()?;
    unsafe {
        output8(0x64, value);
    }
    Ok(())
}
fn controller_read() -> Result<u8, &'static str> {
    let deadline = sys::after_ms(50);
    loop {
        let status = unsafe { input8(0x64) };
        if status & 1 != 0 {
            let value = unsafe { input8(0x60) };
            if status & 0xe0 == 0 {
                return Ok(value);
            }
        }
        if sys::clock() >= deadline {
            return Err("i8042 output timeout");
        }
        sys::yield_now();
    }
}
fn init_volume_keys() -> Result<(), &'static str> {
    // Quiesce port 1 before the command byte exchange so a scancode cannot be
    // mistaken for the command response. Keep the AUX port's policy unchanged.
    controller_command(0xad)?;
    let mut drained = false;
    for _ in 0..256 {
        if unsafe { input8(0x64) } & 1 == 0 {
            drained = true;
            break;
        }
        let _ = unsafe { input8(0x60) };
    }
    if !drained {
        return Err("i8042 output did not drain");
    }
    controller_command(0x20)?;
    let command = controller_read()?;
    controller_command(0x60)?;
    wait_input_empty()?;
    // Translation on, port 1 enabled, IRQ1 off: this service polls with IOAPIC
    // masked. Do not alter AUX IRQ/clock bits that could belong to another user.
    unsafe {
        output8(0x60, (command | 0x40) & !0x11);
    }
    controller_command(0xae)?;
    wait_input_empty()?;
    unsafe {
        output8(0x60, 0xf4);
    }
    if controller_read()? != 0xfa {
        return Err("i8042 keyboard enable was not acknowledged");
    }
    println!("deck-power: i8042 translated keyboard enabled (command {command:#x})");
    Ok(())
}

fn report(event: ButtonEvent, channel: Option<Handle>) {
    println!(
        "deck-power: button {:?} {}",
        event.button,
        if event.pressed { "down" } else { "up" }
    );
    if let Some(channel) = channel {
        // Little-endian platform event v1: magic, type, state, reserved, time.
        // There is no sleep request/response command until suspend is complete.
        let mut packet = [0u8; 16];
        packet[..4].copy_from_slice(b"DPW1");
        packet[4] = match event.button {
            Button::Power => 1,
            Button::VolumeUp => 2,
            Button::VolumeDown => 3,
        };
        packet[5] = u8::from(event.pressed);
        packet[8..].copy_from_slice(&sys::clock().to_le_bytes());
        if let Err(error) = sys::channel_write(channel, &packet, &[]) {
            println!("deck-power: event delivery failed {error:?}");
        }
    }
}

fn main(handle: Handle) -> i32 {
    let b = Bootstrap::read(handle).expect("power bootstrap");
    let _ = sys::close(handle);
    let pci = Pci::new(b.handle("pci").expect("Deck identity"));
    assert_eq!(
        pci.find(0x1002, 0x163f, 0),
        Ok(0x0400),
        "not the LCD Deck GPU"
    );
    assert_eq!(
        pci.find(0x1022, 0x790b, 0),
        Ok(0x00a0),
        "not the EFCH SMBus"
    );
    match b.value("rtc-fire-check") {
        Some("1") if b.value("rtc-check").is_none_or(|v|v=="0") => return rtc_check(&b,true),
        None | Some("0") => {}
        Some(_) => { println!("deck-power: invalid or conflicting RTC check mode"); return 1; }
    }
    match b.value("rtc-check") {
        Some("1") => return rtc_check(&b,false),
        None | Some("0") => {}
        Some(_) => {
            println!("deck-power: rtc-check must be 0 or 1");
            return 1;
        }
    }
    let ec_owned = ioport(&b, "ec", 0x62, 5);
    let pm1_owned = ioport(&b, "pm1", deck_power::PM1_STATUS, 2);
    let i8042_owned = ioport(&b, "i8042", 0x60, 5);
    let telemetry = b.handle("ec-mmio").map(|resource| {
        let memory =
            sys::mem_physical(resource, deck_power::EC_MMIO, 4096).expect("EC MMIO memory");
        let at = sys::vm_map(memory, 0, 4096, 0, 1).expect("EC MMIO map");
        let _ = sys::close(memory);
        let _ = sys::close(resource);
        at
    });
    let events = b.handle("events");
    if ec_owned {
        let mut ec = Ec::new(Ports, 50_000);
        match ec.read(0x40) {
            Ok(value) => println!("deck-power: EC ready, AC status {value:#x}"),
            Err(error) => {
                println!("deck-power: EC unavailable {error:?}; MMIO telemetry remains independent")
            }
        }
    }
    let keyboard = i8042_owned
        && match init_volume_keys() {
            Ok(()) => true,
            Err(error) => {
                println!("deck-power: {error}");
                false
            }
        };
    let wake = sys::notify_create().expect("power poll timer");
    let mut keys = VolumeKeys::default();
    let mut next_telemetry = 0;
    println!(
        "deck-power: platform polling, power owner={} volume owner={}",
        pm1_owned, keyboard
    );
    loop {
        let status = if pm1_owned {
            unsafe { input16(deck_power::PM1_STATUS) }
        } else {
            0
        };
        if status & deck_power::POWER_BUTTON_STATUS != 0 {
            // PM1_STS is write-one-to-clear; acknowledge only our fixed event.
            unsafe {
                output16(deck_power::PM1_STATUS, deck_power::POWER_BUTTON_STATUS);
            }
            report(
                ButtonEvent {
                    button: Button::Power,
                    pressed: true,
                },
                events,
            );
            report(
                ButtonEvent {
                    button: Button::Power,
                    pressed: false,
                },
                events,
            );
        }
        if keyboard {
            for _ in 0..64 {
                let status = unsafe { input8(0x64) };
                if status & 1 == 0 {
                    break;
                }
                let byte = unsafe { input8(0x60) };
                if let Some(event) = keys.feed(status, byte) {
                    report(event, events);
                }
            }
        }
        if sys::clock() >= next_telemetry {
            if let Some(at) = telemetry {
                let t = Telemetry::read(|offset| unsafe {
                    ((at as usize + offset) as *const u8).read_volatile()
                });
                println!(
                    "deck-power: ac={} present={} battery={:?}% state={:#x} current={}mA remaining={}mAh full={}mAh voltage={}mV cpu={}C fan={}rpm",
                    t.ac,
                    t.battery_present,
                    t.battery_percent(),
                    t.battery_state,
                    t.current_ma,
                    t.remaining_mah,
                    t.full_mah,
                    t.voltage_mv,
                    t.cpu_temp_c,
                    t.fan_rpm
                );
            }
            next_telemetry = sys::after_ms(30_000);
        }
        assert_eq!(
            sys::notify_wait(wake, sys::after_ms(10)),
            Err(Error::TimedOut)
        );
    }
}
