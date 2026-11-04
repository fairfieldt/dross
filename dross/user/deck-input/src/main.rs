//! Fixed LCD Deck DesignWare I2CB + FTS3528. Register protocol references:
//! Linux drivers/i2c/busses/i2c-designware-{master,common}.c and
//! drivers/hid/i2c-hid/i2c-hid-core.c. No DMA, GPIO programming or bus scan.
#![no_std]
#![no_main]
extern crate alloc;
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
    // SET_POWER(ON), then RESET. The panel's firmware retains its GPIO power;
    // ACPI _PS0 is empty. Consume the zero-length reset completion below.
    let c = word(16).to_le_bytes();
    for opcode in [8, 1] {
        if let Err(e) = dw.xfer(&[c[0], c[1], 0, opcode], &mut []) {
            println!("touch: command failed {e:#x}");
            return 8;
        }
        let timer = sys::notify_create().unwrap();
        let _ = sys::notify_wait(timer, sys::after_ms(20));
        let _ = sys::close(timer);
    }
    let gpio = map(&b, "gpio", 0xfed81000, 4096);
    let timer = sys::notify_create().unwrap();
    let mut touch = deck_input::Touch::default();
    let mut packet = [0u8; 128];
    let mut report_ids = [0u64; 256];
    let mut contacts = 0u64;
    let mut errors = 0;
    let mut pending = None;
    println!("touch: polling active-low GPIO68 for seat events");
    loop {
        // pinctrl-amd: each pin has a dword; PIN_STS bit16 is the input level.
        let level = unsafe { ((gpio + 0x500 + 68 * 4) as *const u32).read_volatile() };
        if level & (1 << 16) == 0 {
            match dw.xfer(&[], &mut packet[..max]) {
                Ok(()) => {
                    errors = 0;
                    let n = u16::from_le_bytes([packet[0], packet[1]]) as usize;
                    if (3..=max).contains(&n) {
                        let id = packet[2] as usize;
                        report_ids[id] += 1;
                        if report_ids[id] == 1 {
                            println!(
                                "touch: first report ID{id} length={n} {:02x?}",
                                &packet[..n]
                            );
                        }
                        if let Some(p) = touch.report(&packet[2..n]) {
                            contacts += 1;
                            if contacts == 1 {
                                println!(
                                    "touch: first decoded contact {p:?}; ID1 reports={}",
                                    report_ids[1]
                                );
                            }
                            if let Some(seat) = b.handle("seat") {
                                let input = Input::Pointer {
                                    x: p.x as i32,
                                    y: p.y as i32,
                                    down: p.down,
                                };
                                if let Ok(bytes) = Packet::new(0, 0, Message::Input(input)).encode()
                                {
                                    pending = Some((seat, bytes));
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    errors += 1;
                    if errors == 1 {
                        println!("touch: input transfer failed {e:#x}");
                    }
                    if errors >= 5 {
                        return 9;
                    }
                }
            }
        }
        if let Some((seat, bytes)) = &pending {
            if sys::channel_write(*seat, bytes, &[]).is_ok() {
                pending = None;
            }
        }
        let _ = sys::notify_wait(timer, sys::after_ms(5));
    }
}
