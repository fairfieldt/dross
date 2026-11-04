//! USB CDC-ECM to the OETH capability protocol. One bounded in-flight RX/TX transfer;
//! all DMA backing stays owned until the controller/driver's teardown.
use crate::{
    DmaBuffer, Handle, Path, Ring, TRB_CONFIGURE_EP, TRB_NORMAL, Trb, Xhci, code, println, sys,
};
use alloc::{collections::VecDeque, vec::Vec};
use oscar_ethernet::{Info, Link, MAX_PACKET, Packet, decode, encode};
use usbd::ecm::{self, Config};

struct Pipe {
    ring: Ring,
    dci: u8,
    buffer: DmaBuffer,
    active: Option<u64>,
}

pub(crate) struct Network {
    slot: u8,
    config: Config,
    channel: Handle,
    rx: Pipe,
    tx: Pipe,
    notify: Pipe,
    received: VecDeque<Vec<u8>>,
    sending: VecDeque<Vec<u8>>,
    link: Link,
    alive: bool,
}

impl Pipe {
    fn queue(&mut self, x: &Xhci, slot: u8, len: u32) {
        let addr = self.ring.push([
            self.buffer.iova as u32,
            (self.buffer.iova >> 32) as u32,
            len,
            TRB_NORMAL << 10 | 1 << 5 | 1 << 2,
        ]);
        self.active = Some(addr);
        x.doorbell(slot, self.dci);
    }
}

impl Xhci {
    pub(crate) fn find_ethernet(&mut self, slot: u8, path: Path, speed: u32, configs: u8) -> bool {
        let Some(channel) = self.ethernet else {
            return false;
        };
        if self.network.is_some() {
            return false;
        }
        let buf = self.space.alloc(4096).expect("ECM descriptors");
        for index in 0..configs.min(8) {
            if !self.get_descriptor(slot, 2, index, 9, &buf) {
                continue;
            }
            let b = buf.slice();
            let total = u16::from_le_bytes([b[2], b[3]]);
            if !(9..=4096).contains(&total) || !self.get_descriptor(slot, 2, index, total, &buf) {
                continue;
            }
            let Some(config) = Config::parse(&buf.slice()[..total as usize]) else {
                continue;
            };
            if !self.start_ethernet(slot, path, speed, config, channel, &buf) {
                println!("CDC-ECM slot {slot}: initialization failed");
            }
            return true;
        }
        false
    }

    fn start_ethernet(
        &mut self,
        slot: u8,
        path: Path,
        speed: u32,
        c: Config,
        channel: Handle,
        buf: &DmaBuffer,
    ) -> bool {
        if !self.control(slot, [0, 9, c.value, 0, 0, 0, 0, 0], None) {
            return false;
        }
        let mut language = 0x0409u16;
        if self.control(slot, [0x80, 6, 0, 3, 0, 0, 4, 0], Some(buf)) && buf.slice()[0] >= 4 {
            language = u16::from_le_bytes([buf.slice()[2], buf.slice()[3]]);
        }
        let lang = language.to_le_bytes();
        if !self.control(
            slot,
            [0x80, 6, c.mac_string, 3, lang[0], lang[1], 26, 0],
            Some(buf),
        ) {
            return false;
        }
        let Some(mac) = ecm::mac_string(buf.slice()) else {
            return false;
        };
        if !self.control(slot, [1, 11, c.alternate, 0, c.data, 0, 0, 0], None) {
            return false;
        }

        let input = self.input_context();
        let bulk = (
            (c.output.number, c.output.mps, c.output.burst),
            (c.input.number, c.input.mps, c.input.burst),
        );
        let (out, inp) = self.storage_endpoints(&input, bulk);
        let notify_ring = Ring::new(&mut self.space);
        let notify_dci = c.notify.number * 2 + 1;
        let interval = if speed >= 3 {
            (c.notify.interval.clamp(1, 16) - 1) as u32
        } else {
            (31 - ((c.notify.interval.max(1) as u32) * 8).leading_zeros()).clamp(3, 10)
        };
        let context = notify_dci as usize + 1;
        self.ctx_w(&input, context, 0, interval << 16);
        self.ctx_w(
            &input,
            context,
            1,
            3 << 1 | 7 << 3 | (c.notify.mps as u32) << 16,
        );
        self.ctx_w(&input, context, 2, notify_ring.buf.iova as u32 | 1);
        self.ctx_w(&input, context, 3, (notify_ring.buf.iova >> 32) as u32);
        self.ctx_w(&input, context, 4, (c.notify.mps as u32) << 16 | 16);
        self.ctx_w(&input, 0, 1, 1 | 1 << out.1 | 1 << inp.1 | 1 << notify_dci);
        self.ctx_w(
            &input,
            1,
            0,
            path.slot0(speed, out.1.max(inp.1).max(notify_dci)),
        );
        self.ctx_w(&input, 1, 1, path.slot1());
        self.ctx_w(&input, 1, 2, path.slot2());
        self.command([
            input.iova as u32,
            (input.iova >> 32) as u32,
            0,
            TRB_CONFIGURE_EP << 10 | (slot as u32) << 24,
        ]);
        let mut n = Network {
            slot,
            config: c,
            channel,
            rx: Pipe {
                ring: inp.0,
                dci: inp.1,
                buffer: self.space.alloc(2048).unwrap(),
                active: None,
            },
            tx: Pipe {
                ring: out.0,
                dci: out.1,
                buffer: self.space.alloc(2048).unwrap(),
                active: None,
            },
            notify: Pipe {
                ring: notify_ring,
                dci: notify_dci,
                buffer: self.space.alloc(1024).unwrap(),
                active: None,
            },
            received: VecDeque::new(),
            sending: VecDeque::new(),
            link: Link { up: false, mbps: 0 },
            alive: true,
        };
        n.received.push_back(
            encode(Packet::Info(Info {
                mac,
                mtu: 1500,
                link: n.link,
            }))
            .unwrap(),
        );
        // Firmware handles framing and PHY setup in ECM mode. No checksum/VLAN offloads are requested.
        if !self.control(slot, [0x21, 0x43, 0x0e, 0, c.control, 0, 0, 0], None) {
            // Endpoint contexts are live: retain their backing even if filter setup fails.
            n.fail();
            self.network = Some(n);
            return false;
        }
        n.poll(self);
        self.network = Some(n);
        println!(
            "CDC-ECM slot {slot}: MAC {:02x?}, configuration {}, route {:#x}",
            mac, c.value, path.route
        );
        true
    }
}

impl Network {
    fn fail(&mut self) {
        if self.alive {
            let _ = sys::close(self.channel);
            self.alive = false;
        }
    }
    pub(crate) fn event(&mut self, x: &Xhci, ev: &Trb) -> bool {
        if (ev[3] >> 24) as u8 != self.slot {
            return false;
        }
        let dci = (ev[3] >> 16 & 31) as u8;
        let at = ev[0] as u64 | (ev[1] as u64) << 32;
        let p = if dci == self.rx.dci {
            &mut self.rx
        } else if dci == self.tx.dci {
            &mut self.tx
        } else if dci == self.notify.dci {
            &mut self.notify
        } else {
            return false;
        };
        if p.active != Some(at) {
            return true;
        }
        p.active = None;
        if !matches!(code(ev), 1 | 13) {
            println!(
                "CDC-ECM slot {} endpoint {dci}: transfer failed ({})",
                self.slot,
                code(ev)
            );
            self.fail();
            return true;
        }
        if !self.alive {
            return true;
        }
        if dci == self.rx.dci {
            if let Some(len) = 2048usize.checked_sub((ev[2] & 0xff_ffff) as usize) {
                if (14..=1514).contains(&len) && self.received.len() < 32 {
                    self.received
                        .push_back(encode(Packet::Frame(&self.rx.buffer.slice()[..len])).unwrap());
                }
            }
        } else if dci == self.notify.dci {
            let Some(got) = (self.config.notify.mps as usize)
                .max(16)
                .checked_sub((ev[2] & 0xff_ffff) as usize)
            else {
                self.fail();
                return true;
            };
            let b = &self.notify.buffer.slice()[..got];
            let interface = b
                .get(4..6)
                .map(|b| u16::from_le_bytes(b.try_into().unwrap()));
            // Both interfaces belong to the same CDC function; QEMU names the data interface here.
            if b.len() >= 8
                && b[0] == 0xa1
                && matches!(interface, Some(i) if i == self.config.control as u16 || i == self.config.data as u16)
            {
                if b[1] == 0 && b[2] <= 1 {
                    self.link.up = b[2] != 0;
                } else if b[1] == 0x2a && b.len() >= 16 {
                    self.link.mbps = u32::from_le_bytes(b[8..12].try_into().unwrap()) / 1_000_000;
                }
                if self.received.len() < 32 {
                    self.received
                        .push_back(encode(Packet::Link(self.link)).unwrap());
                }
            }
        }
        self.poll(x);
        true
    }

    pub(crate) fn poll(&mut self, x: &Xhci) {
        if !self.alive {
            return;
        }
        while let Some(packet) = self.received.front() {
            match sys::channel_write(self.channel, packet, &[]) {
                Ok(()) => {
                    self.received.pop_front();
                }
                Err(dross_rt::Error::ShouldWait) => break,
                Err(_) => {
                    self.fail();
                    return;
                }
            }
        }
        let mut bytes = [0u8; MAX_PACKET];
        let mut handles = [Handle(0); 64];
        for _ in 0..32 {
            if self.sending.len() == 32 {
                break;
            }
            match sys::channel_read(self.channel, &mut bytes, &mut handles, 0) {
                Ok((n, nh)) => {
                    for h in &handles[..nh] {
                        let _ = sys::close(*h);
                    }
                    if nh != 0 {
                        self.fail();
                        return;
                    }
                    if let Ok(Packet::Frame(frame)) = decode(&bytes[..n]) {
                        self.sending.push_back(frame.to_vec());
                    } else {
                        self.fail();
                        return;
                    }
                }
                Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => break,
                Err(_) => {
                    self.fail();
                    return;
                }
            }
        }
        if self.rx.active.is_none() && self.received.len() < 32 {
            self.rx.queue(x, self.slot, 2048);
        }
        if self.notify.active.is_none() && self.received.len() < 32 {
            self.notify
                .queue(x, self.slot, (self.config.notify.mps as u32).max(16));
        }
        if self.tx.active.is_none() {
            if let Some(mut frame) = self.sending.pop_front() {
                frame.resize(frame.len().max(60), 0);
                self.tx.buffer.slice()[..frame.len()].copy_from_slice(&frame);
                let iova = self.tx.buffer.iova;
                let zlp = frame.len().is_multiple_of(self.config.output.mps as usize);
                // A zero-length packet is its own TD. Chaining it into the data TD does not send a ZLP.
                let at = self.tx.ring.push([
                    iova as u32,
                    (iova >> 32) as u32,
                    frame.len() as u32,
                    TRB_NORMAL << 10 | if zlp { 0 } else { 1 << 5 },
                ]);
                self.tx.active = Some(if zlp {
                    self.tx.ring.push([0, 0, 0, TRB_NORMAL << 10 | 1 << 5])
                } else {
                    at
                });
                x.doorbell(self.slot, self.tx.dci);
            }
        }
    }
}
