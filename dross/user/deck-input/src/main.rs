//! Fixed LCD Deck DesignWare I2CB + FTS3528. Register protocol references:
//! Linux drivers/i2c/busses/i2c-designware-{master,common}.c and
//! drivers/hid/i2c-hid/i2c-hid-core.c. No DMA, GPIO programming or bus scan.
#![no_std]
#![no_main]
extern crate alloc;
use deck_input::{i2c_hid, power};
mod native_power;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use oscar_desktop::protocol::{Input, Message, Packet};
dross_rt::main!(main);

struct Dw {
    at: usize,
    depth: usize,
}
impl Dw {
    fn r(&self, o: usize) -> u32 {
        unsafe { ((self.at + o) as *const u32).read_volatile() }
    }
    fn w(&self, o: usize, v: u32) {
        unsafe { ((self.at + o) as *mut u32).write_volatile(v) }
    }
    fn enable(&self, on: bool) -> Result<(), u32> {
        self.w(0x6c, u32::from(on));
        let end = sys::after_ms(100);
        while self.r(0x9c) & 1 != u32::from(on) {
            if sys::clock() >= end {
                return Err(0x10000000);
            }
        }
        Ok(())
    }
    fn xfer(&self, prefix: &[u8], out: &mut [u8]) -> Result<(), u32> {
        if prefix.is_empty() && out.is_empty() {
            return Ok(());
        }
        self.enable(false)?;
        self.w(0x30, 0);
        self.w(0, 0x65);
        self.w(4, 0x38);
        self.w(0x38, 0);
        self.w(0x3c, 0);
        self.r(0x40);
        self.enable(true)?;
        let result = self.transfer(prefix, out);
        let disabled = self.enable(false);
        result.and(disabled)
    }
    fn transfer(&self, prefix: &[u8], out: &mut [u8]) -> Result<(), u32> {
        let end = sys::after_ms(100);
        let (mut sent, mut requested, mut read) = (0, 0, 0);
        loop {
            let raw = self.r(0x34);
            if raw & 0x40 != 0 {
                let why = self.r(0x80);
                self.r(0x54);
                return Err(why);
            }
            while self.r(0x78) != 0 && read < out.len() {
                out[read] = self.r(0x10) as u8;
                read += 1;
            }
            while (self.r(0x74) as usize) < self.depth {
                let command = if sent < prefix.len() {
                    let v = prefix[sent] as u32;
                    sent += 1;
                    v | if sent == prefix.len() && out.is_empty() {
                        1 << 9
                    } else {
                        0
                    }
                } else if requested < out.len() && requested - read < self.depth {
                    let restart = if requested == 0 && !prefix.is_empty() {
                        1 << 10
                    } else {
                        0
                    };
                    requested += 1;
                    1 << 8 | restart | if requested == out.len() { 1 << 9 } else { 0 }
                } else {
                    break;
                };
                self.w(0x10, command);
            }
            if raw & 0x200 != 0 && sent == prefix.len() && read == out.len() {
                self.r(0x60);
                return Ok(());
            }
            if sys::clock() >= end {
                return Err(0x80000000 | self.r(0x70));
            }
        }
    }
}
fn map(b: &Bootstrap, name: &str, base: u64, size: usize) -> usize {
    let cap = b.handle(name).expect("fixed MMIO resource");
    let mem = sys::mem_physical(cap, base, size as u64).expect("MMIO memory");
    let at = sys::vm_map(mem, 0, size as u64, 0, 3).expect("MMIO mapping");
    let _ = sys::close(mem);
    at as usize
}
fn main(h: Handle) -> i32 {
    let b = Bootstrap::read(h).expect("touch bootstrap");
    let _ = sys::close(h);
    let at = map(&b, "i2c", 0xfedc3000, 4096);
    let mut dw = Dw { at, depth: 1 };
    println!(
        "touch: DesignWare type={:#x} version={:#x} parameters={:#x} con={:#x} timing={}/{}",
        dw.r(0xfc),
        dw.r(0xf8),
        dw.r(0xf4),
        dw.r(0),
        dw.r(0x1c),
        dw.r(0x20)
    );
    let retained_timing = [dw.r(0x1c), dw.r(0x20)];
    if dw.r(0xfc) != 0x44570140 {
        return 1;
    }
    dw.depth = (((dw.r(0xf4) >> 16) & 255) + 1)
        .min(((dw.r(0xf4) >> 8) & 255) + 1)
        .min(32) as usize;
    let mut desc = [0; 30];
    if let Err(e) = dw.xfer(&[0, 0], &mut desc) {
        println!("touch: descriptor transfer failed {e:#x}");
        return 2;
    }
    let word = |i: usize| u16::from_le_bytes([desc[i], desc[i + 1]]);
    println!("touch: HID descriptor {:02x?}", desc);
    if word(0) != 30 || word(2) != 0x100 || word(20) != 0x2808 || word(22) != 0x1015 {
        return 3;
    }
    let length = word(4) as usize;
    if length != deck_input::REPORT_DESCRIPTOR.len() {
        return 4;
    }
    let mut report = alloc::vec![0;length];
    if let Err(e) = dw.xfer(&word(6).to_le_bytes(), &mut report) {
        println!("touch: report descriptor failed {e:#x}");
        return 5;
    }
    if report != deck_input::REPORT_DESCRIPTOR {
        println!("touch: unfamiliar report descriptor");
        return 6;
    }
    println!("touch: FTS3528 descriptor verified, max input {}", word(10));
    if b.value("mode") == Some("probe") {
        return 0;
    }
    let max = word(10) as usize;
    if !(38..=128).contains(&max) {
        return 7;
    }
    let gpio = map(&b, "gpio", 0xfed81000, 4096);
    let timer = sys::notify_create().unwrap();
    let pin = || unsafe { ((gpio + 0x500 + 68 * 4) as *const u32).read_volatile() };
    println!(
        "touch: GPIO68 input register={:#x} raw={:#010x}; DW status={:#x} raw_intr={:#x}",
        gpio + 0x500 + 68 * 4,
        pin(),
        dw.r(0x70),
        dw.r(0x34)
    );
    // Match Linux: PWR_ON/60ms, RESET and input-register ACK, then PWR_ON/60ms.
    let command = word(16);
    let data = word(18);
    if let Err(e) = dw.xfer(&i2c_hid::power_on(command), &mut []) {
        println!("touch: power-on failed {e:#x}");
        return 8;
    }
    let _ = sys::notify_wait(timer, sys::after_ms(i2c_hid::POWER_ON_MS));
    if let Err(e) = dw.xfer(&i2c_hid::reset(command), &mut []) {
        println!("touch: reset failed {e:#x}");
        return 8;
    }
    let reset_deadline = sys::after_ms(i2c_hid::RESET_ACK_MS);
    let mut reset_packet = [0; 128];
    let mut ack = false;
    let mut reset_reads = 0;
    let mut reset_other = 0;
    while sys::clock() < reset_deadline {
        if pin() & (1 << 16) == 0 {
            reset_reads += 1;
            match dw.xfer(&[], &mut reset_packet[..max]) {
                Ok(()) => match i2c_hid::input(&reset_packet[..max]) {
                    i2c_hid::Input::ZeroLength => {
                        ack = true;
                        break;
                    }
                    other => {
                        reset_other += 1;
                        if reset_other <= 2 {
                            println!("touch: reset-wait input {other:?}");
                        }
                    }
                },
                Err(e) => {
                    println!("touch: reset-ACK read failed {e:#x}");
                    break;
                }
            }
        }
        let _ = sys::notify_wait(timer, sys::after_ms(1));
    }
    if !ack {
        println!(
            "touch: reset ACK timeout, GPIO={:#010x}; input remains inactive",
            pin()
        );
        return 8;
    }
    println!(
        "touch: reset ACK={ack} GPIO-low reads={reset_reads} other={reset_other} GPIO={:#010x}",
        pin()
    );
    if let Err(e) = dw.xfer(&i2c_hid::power_on(command), &mut []) {
        println!("touch: post-reset power-on failed {e:#x}");
        return 8;
    }
    let _ = sys::notify_wait(timer, sys::after_ms(i2c_hid::POWER_ON_MS));
    // Recheck descriptor after RESET, as Linux parses it only after reset.
    if let Err(e) = dw.xfer(&word(6).to_le_bytes(), &mut report) {
        println!("touch: post-reset descriptor failed {e:#x}");
        return 5;
    }
    if report != deck_input::REPORT_DESCRIPTOR {
        println!("touch: post-reset descriptor changed");
        return 6;
    }
    // These are the descriptor's ONLY two feature reports. hid-multitouch reads
    // ContactMax and the vendor Win8 blob. There is no InputMode feature, so no
    // SET_REPORT or guessed vendor command is sent.
    let mut feature_packet = [0; 259];
    for (id, length) in [(2, 2), (5, 257)] {
        let prefix = i2c_hid::get_feature(command, data, id).unwrap();
        match dw.xfer(&prefix, &mut feature_packet[..length + 2]) {
            Ok(()) => match i2c_hid::feature(&feature_packet[..length + 2], id, length) {
                Some(reply) => {
                    if id == 2 {
                        println!("touch: feature2 ContactMax={}", reply[1]);
                    } else {
                        println!(
                            "touch: feature5 Win8 blob read, {} bytes; no feature writes",
                            reply.len()
                        );
                    }
                }
                None => println!(
                    "touch: feature{id} invalid response header {:02x?}",
                    &feature_packet[..4]
                ),
            },
            Err(e) => println!("touch: feature{id} read failed {e:#x}"),
        }
    }
    let mut touch = deck_input::Touch::default();
    let mut previous_contacts = [None::<deck_input::Contact>; 16];
    let mut packet = [0u8; 128];
    let mut report_ids = [0u64; 256];
    let mut contacts = 0u64;
    let mut errors = 0;
    let mut pending = None;
    let mut power_channel = b.handle("power");
    let has_power = power_channel.is_some();
    let mut power_session = power::Session::default();
    let mut power_reply = None;
    let mut release_barrier = false;
    let mut seat_failed = false;
    println!("touch: polling active-low GPIO68 for seat events; retained power={has_power}");
    loop {
        // All I2C work is on this same thread; control is serviced only between
        // completed xfers. Paused/Failed loops never touch GPIO or MMIO.
        {
            let mut io = native_power::Native {
                dw: &mut dw,
                touch: &mut touch,
                pending: &mut pending,
                release_barrier: &mut release_barrier,
                bootstrap: &b,
                report: &mut report,
                descriptor: desc,
                timing: retained_timing,
                timer,
            };
            native_power::service(
                &mut power_channel,
                &mut power_reply,
                &mut power_session,
                &mut io,
            );
        }
        if !seat_failed {
            if let Err(error) = native_power::flush_pending(&mut pending, &mut release_barrier) {
                if has_power {
                    seat_failed = true;
                    println!("touch: retained Seat release failed {error:?}; owner quarantined");
                    native_power::quarantine(&mut power_session, &mut power_reply);
                }
            }
        }
        if power_session.state() != power::State::Running
            || power_reply.is_some()
            || release_barrier
        {
            let _ = sys::notify_wait(timer, sys::after_ms(5));
            continue;
        }
        // pinctrl-amd: each pin has a dword; PIN_STS bit16 is the input level.
        let level = pin();
        let irq_low = level & (1 << 16) == 0;
        if irq_low {
            match dw.xfer(&[], &mut packet[..max]) {
                Ok(()) => {
                    errors = 0;
                    let n = u16::from_le_bytes([packet[0], packet[1]]) as usize;
                    if (3..=max).contains(&n) {
                        let id = packet[2] as usize;
                        report_ids[id] += 1;
                        if report_ids[id] == 1 {
                            println!(
                                "touch: first report ID{id} length={n} IRQ-low={irq_low} {:02x?}",
                                &packet[..n]
                            );
                        }
                        let _ = touch.report(&packet[2..n]);
                        if let Some(frame) = touch.take_frame() {
                            let releases = previous_contacts
                                .iter()
                                .flatten()
                                .any(|old| !frame.iter().flatten().any(|p| p.id == old.id));
                            previous_contacts = frame;
                            contacts += 1;
                            if contacts == 1 {
                                println!(
                                    "touch: first complete contact frame; ID1 reports={}",
                                    report_ids[1]
                                );
                            }
                            if let Some(seat) = b.handle("seat") {
                                let mut points =
                                    [oscar_desktop::protocol::TouchPoint::default(); 16];
                                let mut count = 0;
                                for p in frame.into_iter().flatten() {
                                    points[count] = oscar_desktop::protocol::TouchPoint {
                                        id: p.id as u32,
                                        x: p.x as i32,
                                        y: p.y as i32,
                                    };
                                    count += 1;
                                }
                                let input = Input::TouchFrame {
                                    device: 1,
                                    time: sys::clock(),
                                    count: count as u8,
                                    contacts: points,
                                    cancel: false,
                                };
                                if let Ok(bytes) = Packet::new(0, 0, Message::Input(input)).encode()
                                {
                                    pending = Some((seat, bytes));
                                    release_barrier = releases;
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    errors += 1;
                    if errors == 1 {
                        println!("touch: IRQ input transfer failed {e:#x}, GPIO={level:#010x}");
                    }
                    if errors >= 5 {
                        if has_power {
                            println!("touch: input transport quarantined; retaining owner");
                            native_power::quarantine(&mut power_session, &mut power_reply);
                            continue;
                        }
                        return 9;
                    }
                }
            }
        }
        if !seat_failed {
            if let Err(error) = native_power::flush_pending(&mut pending, &mut release_barrier) {
                if has_power {
                    seat_failed = true;
                    println!("touch: Seat transport failed {error:?}; owner quarantined");
                    native_power::quarantine(&mut power_session, &mut power_reply);
                }
            }
        }
        let _ = sys::notify_wait(timer, sys::after_ms(5));
    }
}
