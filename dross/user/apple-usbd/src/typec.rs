// SPDX-License-Identifier: GPL-2.0-only
//! The two CD3217 USB-C port controllers on J413's I2C bus. They negotiate power and roles on their own;
//! this reads what is plugged in, and which way up, for the owners of the two USB controllers.
//! Bus access follows m1n1's src/i2c.c and tps6598x.c, the registers Linux drivers/usb/typec/tipd.
use crate::{cable::Cable, phy::{Regs, udelay}};
use alloc::vec::Vec;
use dross_rt::{Handle, bootstrap::Bootstrap, println, service::Service, sys};

const FIFO_TX: u32 = 0x00;
const TX_READ: u32 = 1 << 10;
const TX_STOP: u32 = 1 << 9;
const TX_START: u32 = 1 << 8;
const FIFO_RX: u32 = 0x04;
const RX_EMPTY: u32 = 1 << 8;
const STATUS: u32 = 0x14;
const STATUS_XFER_ENDED: u32 = 1 << 27;
const CONTROL: u32 = 0x1c;
const CONTROL_CLEAR_FIFOS: u32 = 1 << 10 | 1 << 9;

const REG_STATUS: u8 = 0x1a;
const REG_DATA_STATUS: u8 = 0x5f;

struct Bus(Regs);
impl Bus {
    fn ended(&self) -> bool { self.0.poll(STATUS, STATUS_XFER_ENDED, STATUS_XFER_ENDED, 50_000) }
    /// An SMBus block read of a four-byte register.
    fn read32(&self, address: u8, register: u8) -> Option<u32> {
        self.0.set(CONTROL, CONTROL_CLEAR_FIFOS);
        self.0.write(STATUS, !0);
        self.0.write(FIFO_TX, TX_START | (address as u32) << 1);
        self.0.write(FIFO_TX, register as u32);
        self.0.write(FIFO_TX, TX_START | (address as u32) << 1 | 1);
        self.0.write(FIFO_TX, TX_READ | TX_STOP | 5);
        let mut bytes = [0u8; 5];
        let mut complete = true;
        'bytes: for byte in &mut bytes {
            let end = sys::clock() + 50_000_000;
            loop {
                let value = self.0.read(FIFO_RX);
                if value & RX_EMPTY == 0 { *byte = value as u8; break; }
                if sys::clock() >= end { complete = false; break 'bytes; }
                udelay(10);
            }
        }
        // The length the controller reports comes first.
        (self.ended() && complete && bytes[0] >= 4).then(|| u32::from_le_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]))
    }
}

struct Port { index: usize, address: u8, out: Handle, raw: Option<(u32, u32)>, seen: Option<(Cable, u64)>, told: Option<Cable>, failed: bool }

/// A cable must hold still this long before it is reported: plugging in passes through several states.
const SETTLE_NS: u64 = 500_000_000;
/// How often the controllers are read while a cable settles, and while nothing changes. Each pass is four I2C block
/// reads. On idle hallow, the watcher used 58 ticks of 10 ms in a minute when polling at 100 ms throughout and
/// 10 ticks with the longer idle interval (results/apple-m2/20261110-preflight/power-65028db45 and power-f26a0071c).
const SETTLING_MS: u64 = 100;
const IDLE_MS: u64 = 1000;

/// Reports each port's cable on its channel, first at once and then whenever it changes.
/// `description` is the kernel's message as it arrived, passed on to the next run when init restarts this one.
pub fn serve(b: &Bootstrap, service: &Service, kept: (Vec<u8>, Vec<Handle>)) -> i32 {
    let description = Bootstrap::parse(&kept.0, &kept.1);
    let regs = (|| Regs::map(description.handle("mmio")?, description.value_u64("base")?, description.value_u64("size")?))()
        .expect("port controller bus");
    let bus = Bus(regs);
    let mut ports = alloc::vec::Vec::new();
    for index in 0..2 {
        let (Some(address), Some(out)) = (description.value_u64(&alloc::format!("port-{index}")), b.handle(&alloc::format!("port{index}"))) else { continue; };
        ports.push(Port { index, address: address as u8, out, raw: None, seen: None, told: None, failed: false });
    }
    println!("apple-usbd: watching {} USB-C port controllers", ports.len());
    // A stop request, or a port's run asking for its cable again, ends the wait at once.
    let wake = sys::notify_create().expect("watcher notification");
    if let Some(stop) = service.stop_channel() { let _ = sys::channel_bind(stop, wake, 1); }
    for port in &ports { let _ = sys::channel_bind(port.out, wake, 1); }
    loop {
        for port in &mut ports {
            // A port's run that started without its predecessor's handoff asks for the cable again: reports go out
            // only on a change, and it missed the last one.
            let mut asked = [0u8; 8];
            while sys::channel_read(port.out, &mut asked, &mut [], 0).is_ok() { port.told = None; }
            let read = bus.read32(port.address, REG_STATUS).zip(bus.read32(port.address, REG_DATA_STATUS));
            let Some((status, data)) = read else {
                if !port.failed { println!("apple-usbd: port {} controller did not answer", port.index); }
                port.failed = true;
                continue;
            };
            port.failed = false;
            if port.raw != Some((status, data)) {
                println!("apple-usbd: port {} controller status {status:#x}, data {data:#x}", port.index);
                port.raw = Some((status, data));
            }
            let cable = Cable::decode(status, data);
            let now = sys::clock();
            let since = match port.seen {
                Some((seen, since)) if seen == cable => since,
                _ => { port.seen = Some((cable, now)); now }
            };
            if port.told != Some(cable) && (port.told.is_none() || now - since >= SETTLE_NS) {
                println!("apple-usbd: port {} {cable:?}", port.index);
                if sys::channel_write(port.out, &cable.encode(), &[]).is_ok() { port.told = Some(cable); }
            }
        }
        let settling = ports.iter().any(|p| !p.failed && p.seen.map(|(cable, _)| cable) != p.told);
        if service.stop_requested() {
            // Nothing to quiesce: the bus is idle between reads. The next run reports every port again at once.
            let w = crate::typed::write_watcher(&kept);
            // Refused (a handle that cannot move), the next run starts cold and reads the kernel's description again.
            if let Err(e) = service.stopped(&w.bytes, &w.handles) { println!("apple-usbd: handoff refused: {e:?}"); }
            return 0;
        }
        let _ = sys::notify_wait(wake, sys::after_ms(if settling { SETTLING_MS } else { IDLE_MS }));
    }
}
