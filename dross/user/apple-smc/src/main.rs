// SPDX-License-Identifier: GPL-2.0-or-later
//! SMC GPIO service, using Asahi Linux Contributors' SMC protocol (m1n1 cf37927d).
//! Its sole client operation pulses J413's MTP AFE or STM reset; no arbitrary key access is exposed.
#![no_std]
#![no_main]
extern crate alloc;
use apple_rtkit::Rtkit;
use dross_abi::{io, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
fn sleep(ms: u64) {
    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(ms));
}
fn mapping(b: &Bootstrap, name: &str) -> u64 {
    let base = b.value_u64(&alloc::format!("{name}-base")).unwrap();
    let size = b.value_u64(&alloc::format!("{name}-size")).unwrap();
    let memory =
        sys::mem_physical(b.handle(name).unwrap(), base, size).expect("SMC register authority");
    sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE).expect("SMC register mapping")
}
struct Smc {
    rt: Rtkit,
    shared: u64,
    id: u8,
}
impl Smc {
    fn receive(&mut self) -> u64 {
        let until = sys::after_ms(1000);
        loop {
            self.rt.work();
            if let Some((ep, msg)) = self.rt.receive() {
                assert_eq!(ep, 0x20, "SMC endpoint");
                if msg & 255 != 0x18 {
                    return msg;
                }
            }
            assert!(sys::clock() < until, "SMC response timeout");
            sleep(1);
        }
    }
    fn write_gpio(&mut self, pin: u8, value: u32) {
        assert!(matches!(pin, 8 | 24));
        let key = if pin == 8 {
            u32::from_be_bytes(*b"gP08")
        } else {
            u32::from_be_bytes(*b"gP18")
        };
        io::write32(self.shared, value);
        io::device_fence();
        self.id = self.id.wrapping_add(1) & 15;
        self.rt.send(
            0x20,
            ((key as u64) << 32) | (4 << 16) | ((self.id as u64) << 12) | 0x11,
        );
        let reply = self.receive();
        assert_eq!(
            (reply >> 12) & 15,
            self.id as u64,
            "SMC transaction identity"
        );
        assert_eq!(reply & 255, 0, "SMC GPIO write rejected");
    }
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("SMC bootstrap");
    let mailbox = mapping(&b, "mailbox");
    let sram = mapping(&b, "sram");
    let region = (
        b.value_u64("sram-base").unwrap(),
        b.value_u64("sram-size").unwrap(),
    );
    let mut smc = Smc {
        rt: Rtkit::new(mailbox, None, region),
        shared: 0,
        id: 0,
    };
    smc.rt.send(0, (6 << 52) | 0x220);
    let until = sys::after_ms(5000);
    while smc.rt.ap != 0x20 || smc.rt.iop != 0x20 {
        smc.rt.work();
        assert!(sys::clock() < until, "SMC RTKit wake timeout");
        sleep(1);
    }
    smc.rt.send(0, (5 << 52) | (0x20 << 32) | 2);
    smc.rt.send(0x20, 0x17);
    let address = smc.receive();
    assert!(
        address >= region.0
            && address
                .checked_add(4096)
                .is_some_and(|end| end <= region.0 + region.1),
        "SMC shared memory outside firmware SRAM"
    );
    smc.shared = sram + address - region.0;
    println!("SMC GPIO service ready, shared SRAM {address:#x}");
    if let Some(ready) = b.handle("ready") {
        sys::channel_write(ready, b"ready", &[]).unwrap();
    }
    let channel = b.handle("gpio").expect("scoped MTP reset channel");
    loop {
        smc.rt.work();
        let mut bytes = [0u8; 16];
        let mut handles = [Handle(0); 4];
        match sys::channel_read(channel, &mut bytes, &mut handles, sys::after_ms(20)) {
            Ok((length, count)) => {
                for handle in &handles[..count] {
                    let _ = sys::close(*handle);
                }
                let result = if count == 0 && length == 1 && matches!(bytes[0], 8 | 24) {
                    smc.write_gpio(bytes[0], 0x10001);
                    sleep(10);
                    smc.write_gpio(bytes[0], 0x10000);
                    0i32
                } else {
                    -13
                };
                sys::channel_write(channel, &result.to_le_bytes(), &[]).expect("SMC GPIO reply");
            }
            Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => {}
            Err(_) => return 1,
        }
    }
}
