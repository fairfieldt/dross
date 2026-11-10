// SPDX-License-Identifier: GPL-2.0-or-later
//! Bounded ASC4/RTKit transport. Reference: Asahi Linux Contributors, m1n1 cf37927d and Linux fc0a0695.
#![no_std]
extern crate alloc;
use alloc::vec::Vec;
use dross_abi::io;
use dross_rt::{
    pci::{DmaBuffer, DmaSpace},
    println, sys,
};
fn pause() {
    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1));
}
pub struct Rtkit {
    mailbox: u64,
    space: Option<DmaSpace>,
    buffers: Vec<(u8, u64, u64, Option<DmaBuffer>)>,
    sram: (u64, u64),
    pub ap: u16,
    pub iop: u16,
    started: u64,
    messages: alloc::collections::VecDeque<(u8, u64)>,
}
impl Rtkit {
    pub fn new(mailbox: u64, space: Option<DmaSpace>, sram: (u64, u64)) -> Self {
        Self {
            mailbox,
            space,
            sram,
            buffers: Vec::new(),
            ap: 0,
            iop: 0,
            started: 0,
            messages: alloc::collections::VecDeque::new(),
        }
    }
    pub fn receive(&mut self) -> Option<(u8, u64)> {
        self.messages.pop_front()
    }
    pub fn allocate(&mut self, size: usize, access: u64) -> DmaBuffer {
        self.space
            .as_mut()
            .expect("coprocessor DMA authority")
            .alloc_with(size, access)
            .expect("coprocessor DMA buffer")
    }

    pub fn send(&self, ep: u8, message: u64) {
        let until = sys::after_ms(1000);
        while io::read32(self.mailbox + 0x110) & (1 << 16) != 0 {
            assert!(sys::clock() < until, "RTKit mailbox full");
            pause();
        }
        io::write64(self.mailbox + 0x800, message);
        io::device_fence();
        io::write64(self.mailbox + 0x808, ep as u64);
        io::device_fence();
    }
    fn buffer(&mut self, ep: u8, msg: u64) {
        let oslog = ep == 8;
        let units = (msg >> if oslog { 48 } else { 44 }) & 255;
        let address = if oslog {
            (msg & ((1 << 48) - 1)) << 12
        } else {
            msg & ((1 << 44) - 1)
        };
        let size = units * 4096;
        assert!(size != 0 && size <= 1 << 20, "RTKit buffer size");
        if let Some(old) = self.buffers.iter().find(|b| b.0 == ep) {
            assert!(ep != 1, "MTP firmware crash, buffer {:#x}", old.1);
            assert_eq!(
                (old.1, old.2),
                (address, size),
                "RTKit attempted buffer replacement"
            );
            return;
        }
        let (address, size, storage) = if address == 0 {
            let buffer = self
                .space
                .as_mut()
                .expect("no DMA authority for this coprocessor")
                .alloc(size as usize)
                .expect("RTKit isolated DMA buffer");
            (buffer.iova, buffer.len as u64, Some(buffer))
        } else {
            assert!(
                address >= self.sram.0
                    && address
                        .checked_add(size)
                        .is_some_and(|end| end <= self.sram.0 + self.sram.1),
                "RTKit preallocated buffer outside MTP SRAM"
            );
            (address, size, None)
        };
        println!("RTKit buffer: endpoint {ep}, address {address:#x}, {size} bytes");
        if storage.is_some() {
            let reply = if oslog {
                (1 << 56) | ((size / 4096) << 48) | (address >> 12)
            } else {
                (1 << 52) | ((size / 4096) << 44) | address
            };
            self.send(ep, reply);
        }
        self.buffers.push((ep, address, size, storage));
    }
    pub fn work(&mut self) {
        for _ in 0..256 {
            if io::read32(self.mailbox + 0x114) & (1 << 17) != 0 {
                break;
            }
            let msg = io::read64(self.mailbox + 0x830);
            let ep = io::read64(self.mailbox + 0x838) as u8;
            io::device_fence();
            let kind = (msg >> 52) & 255;
            if ep == 0 {
                match kind {
                    1 => {
                        let min = msg as u16;
                        let max = (msg >> 16) as u16;
                        let version = max.min(12);
                        assert!(min <= version, "RTKit protocol version");
                        self.send(0, (2 << 52) | ((version as u64) << 16) | version as u64);
                        println!("RTKit negotiated version {version}");
                    }
                    8 => {
                        let base = (msg >> 32) & 7;
                        let last = msg & (1 << 51) != 0;
                        let bitmap = msg as u32;
                        self.send(
                            0,
                            (8 << 52) | ((last as u64) << 51) | (base << 32) | (!last as u64),
                        );
                        for bit in 0..32 {
                            let endpoint = base * 32 + bit;
                            if bitmap & (1 << bit) != 0
                                && matches!(endpoint, 1 | 2 | 4 | 8)
                                && self.started & (1 << endpoint) == 0
                            {
                                self.send(0, (5 << 52) | (endpoint << 32) | 2);
                                self.started |= 1 << endpoint;
                            }
                        }
                        if last {
                            self.send(0, (0xb << 52) | 0x20);
                        }
                    }
                    7 => self.iop = msg as u16,
                    0xb => self.ap = msg as u16,
                    3 => self.send(0, 4 << 52),
                    4 => {}
                    _ => panic!("unsupported RTKit management message {msg:#x}"),
                }
            } else if matches!(ep, 1 | 2 | 4) && kind == 1 || ep == 8 && (msg >> 56) == 1 {
                self.buffer(ep, msg);
            } else if ep == 2 && kind == 5
                || ep == 4 && matches!(kind, 8 | 12)
                || ep == 8 && (msg >> 56) == 2
            {
                if ep == 8 {
                    assert_eq!(msg & 0x00ffffff00000000, 0, "unsupported OSLog channel");
                }
                self.send(ep, msg);
            } else if ep == 2 && kind == 8 {
                // Firmware publishes its log layout; no reply is required.
            } else if ep >= 0x20 {
                assert!(self.messages.len() < 32, "RTKit application mailbox limit");
                self.messages.push_back((ep, msg));
            } else {
                println!("RTKit unhandled endpoint {ep}: {msg:#x}");
            }
        }
    }
}
