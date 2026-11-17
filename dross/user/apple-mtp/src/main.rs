// SPDX-License-Identifier: GPL-2.0-or-later
//! J413's native MTP transport. Register and protocol reference: Asahi Linux Contributors,
//! m1n1 cf37927d6bf47c502136e7d2c9e61f946b0b8745 and Linux fc0a069587a6588426d9d9a87b6ad45389ef629d.
//!
//! A `service` (DRIVER-RESTART.md): asked to stop, it waits until no command or frame is in flight, lets go of every
//! key and button on the seat, and hands the running session to the next run: the DART domain, the RTKit state and
//! buffers, each interface and the trackpad firmware's working storage. The next run carries on without sending the
//! MTP anything; the seat channel is the same one.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{boxed::Box, string::String, vec::Vec};
use apple_mtp::{
    HANDOFF, MAX_FRAME, Pointer, Session, decode, encode, firmware_payload, frame_size, keyboard_report, trackpad,
};
use apple_rtkit::Rtkit;
use dross_abi::{dma, io, vm};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    pci::{DmaBuffer, DmaSpace, IrqEvent},
    println,
    service::{self, Service},
    sys,
};
dross_rt::main!(main);
fn pause() {
    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1));
}
fn map(b: &Bootstrap, name: &str) -> u64 {
    let base = b
        .value_u64(&alloc::format!("{name}-base"))
        .expect("MTP register base");
    let size = b
        .value_u64(&alloc::format!("{name}-size"))
        .expect("MTP register size");
    let memory = sys::mem_physical(b.handle(name).expect("MTP register authority"), base, size)
        .expect("MTP register memory");
    sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE).expect("MTP register mapping")
}
fn write32(address: u64, value: u32) {
    io::write32(address, value);
    io::device_fence();
}
struct Command {
    iface: u8,
    seq: u8,
    report: u8,
    until: u64,
}
struct Mtp {
    rt: Rtkit,
    fifo: u64,
    irq_regs: u64,
    irq: IrqEvent,
    session: Session,
    receive: Vec<u8>,
    seat: Option<dross_rt::seat::Seat>,
    keyboard: [u8; 8],
    pending: Vec<(u8, Vec<u8>)>,
    command: Option<Command>,
    firmware: Option<Vec<u8>>,
    firmware_buffer: Option<DmaBuffer>,
    gpio: Option<Handle>,
    pointer: Pointer,
    rejected_frames: u64,
}
impl Mtp {
    fn upload(&mut self, iface: u8) {
        let payload = firmware_payload(self.firmware.as_ref().unwrap(), iface)
            .expect("J413 HIDF firmware bounds");
        // MTP uses the upload as working storage, matching Linux's coherent read/write buffer.
        let buffer = self.rt.allocate(payload.len(), dma::READ | dma::WRITE);
        buffer.slice()[..payload.len()].copy_from_slice(&payload);
        dross_rt::io::dma_release();
        let mut command = alloc::vec![0x95, 2, 0, iface];
        command.extend_from_slice(&buffer.iova.to_le_bytes());
        command.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        self.session.firmware = Some((buffer.iova, buffer.len as u64));
        self.firmware_buffer = Some(buffer);
        self.pending.push((0, command));
        self.pending.push((0, alloc::vec![0x40, 1, iface, 0]));
        self.pending.push((0, alloc::vec![0x40, 1, iface, 2]));
        println!("MTP trackpad firmware queued, {} bytes", payload.len());
    }
    fn send(&mut self, iface: u8, payload: &[u8]) {
        assert!(self.command.is_none());
        let seq = self.session.interfaces[iface as usize].seq;
        let bytes = encode(iface, seq, 0x80, payload).expect("MTP command bounds");
        self.session.interfaces[iface as usize].seq = seq.wrapping_add(1);
        let until = sys::after_ms(1000);
        self.command = Some(Command {
            iface,
            seq,
            report: payload[0],
            until,
        });
        for word in bytes.chunks_exact(4) {
            while io::read32(self.fifo + 0x4014) < 4 {
                assert!(sys::clock() < until, "MTP FIFO transmit timeout");
                self.rt.work();
                pause();
            }
            write32(
                self.fifo + 0x4010,
                u32::from_le_bytes(word.try_into().unwrap()),
            );
        }
    }
    fn frame(&mut self, bytes: &[u8]) {
        let Some(frame) = decode(bytes) else {
            // A damaged report is not a reason to abandon the running coprocessor and every
            // input device. The whole framed packet has already been drained from the FIFO.
            self.rejected_frames = self.rejected_frames.saturating_add(1);
            if self.rejected_frames <= 4 || self.rejected_frames.is_power_of_two() {
                println!("MTP: discarded invalid frame {} ({} bytes, header {:02x?})",
                    self.rejected_frames, bytes.len(), &bytes[..bytes.len().min(16)]);
            }
            return;
        };
        if frame.channel == 0x11 {
            let command = self.command.as_ref().expect("unsolicited MTP ACK");
            assert!(
                frame.iface == command.iface
                    && frame.seq == command.seq
                    && frame.flags == 0x80
                    && frame.payload.first() == Some(&command.report),
                "MTP ACK identity"
            );
            assert_eq!(frame.retcode, 0, "MTP command failed");
            self.command = None;
            return;
        }
        if frame.iface != 0 {
            let name = &self.session.interfaces[frame.iface as usize].name;
            if name == "keyboard" {
                if let Some(report) = keyboard_report(frame.payload) {
                    if let Some(seat) = self.seat.as_mut() {
                        seat.keyboard(&report, &self.keyboard);
                    }
                    self.keyboard = report;
                }
            } else if name == "multi-touch" {
                if let Some((buttons, contacts)) = trackpad(frame.payload) {
                    let (dx, dy, wheel) = self.pointer.update(&contacts);
                    if let Some(seat) = self.seat.as_mut() {
                        seat.trackpad(buttons, dx, dy, wheel);
                    }
                }
            }
            return;
        }
        let payload = frame.payload;
        match payload.first().copied() {
            Some(0xf0) => {
                assert!(payload.len() >= 22, "MTP init header");
                let iface = payload[3] as usize;
                assert!((1..16).contains(&iface));
                let end = payload[4..20].iter().position(|b| *b == 0).unwrap_or(16);
                let name = core::str::from_utf8(&payload[4..4 + end]).expect("MTP interface name");
                self.session.interfaces[iface].name = String::from(name);
                let mut rest = &payload[22..];
                while rest.len() >= 4 {
                    let kind = u16::from_le_bytes(rest[..2].try_into().unwrap());
                    let len = u16::from_le_bytes(rest[2..4].try_into().unwrap()) as usize;
                    assert!(len <= rest.len() - 4, "MTP init block length");
                    let block = &rest[4..4 + len];
                    if kind == 0 {
                        self.session.interfaces[iface].descriptor = block.to_vec();
                    }
                    if kind == 1 {
                        assert!(block.len() >= 36, "MTP GPIO declaration");
                        let id = u16::from_le_bytes(block[2..4].try_into().unwrap());
                        assert!(id <= 255);
                        let end = block[4..36].iter().position(|b| *b == 0).unwrap_or(32);
                        let gpio_name = core::str::from_utf8(&block[4..4 + end]).unwrap();
                        let pin = match (name, gpio_name) {
                            ("multi-touch", "afe-reset") => 8,
                            ("stm", "stm-reset") => 24,
                            _ => panic!("unsupported MTP GPIO declaration"),
                        };
                        self.session.interfaces[iface].gpio = Some((id as u8, pin));
                    }
                    rest = &rest[4 + len..];
                    if kind == 2 {
                        break;
                    }
                }
                if payload[20] == 0
                    && !self.session.interfaces[iface].enabled
                    && (matches!(name, "keyboard" | "stm")
                        || name == "multi-touch" && self.firmware.is_some() && self.gpio.is_some())
                {
                    self.session.interfaces[iface].enabled = true;
                    println!(
                        "MTP interface {iface}: {name}, {} descriptor bytes",
                        self.session.interfaces[iface].descriptor.len()
                    );
                    self.pending.push((0, alloc::vec![0xb4, iface as u8]));
                    if name == "multi-touch" {
                        self.upload(iface as u8);
                    }
                }
            }
            Some(0xf1) => {
                assert!(payload.len() >= 2 && (payload[1] as usize) < 16);
                let iface = &mut self.session.interfaces[payload[1] as usize];
                iface.ready = true;
                println!("MTP {} ready", iface.name);
            }
            Some(0xa0) => {
                assert!(
                    payload.len() >= 5 && (payload[1] as usize) < 16,
                    "MTP GPIO request length"
                );
                let (id, pin) = self.session.interfaces[payload[1] as usize]
                    .gpio
                    .expect("MTP GPIO was not declared");
                assert!(
                    id == payload[2] && payload[4] == 3,
                    "unsupported MTP GPIO operation"
                );
                let gpio = self.gpio.expect("MTP reset service");
                sys::channel_write(gpio, &[pin], &[]).expect("MTP GPIO pulse");
                let mut reply = [0u8; 4];
                let mut handles = [Handle(0); 1];
                let (length, count) =
                    sys::channel_read(gpio, &mut reply, &mut handles, sys::after_ms(1000))
                        .expect("MTP GPIO response");
                for handle in &handles[..count] {
                    let _ = sys::close(*handle);
                }
                assert!(
                    length == 4 && count == 0 && i32::from_le_bytes(reply) == 0,
                    "MTP GPIO rejected"
                );
                let mut ack = alloc::vec![0xa1, 0, 0, 0, 0];
                ack.extend_from_slice(payload);
                self.pending.insert(0, (0, ack));
                println!("MTP reset GPIO {pin} pulsed");
            }
            _ => println!("MTP comm report: {payload:02x?}"),
        }
    }
    /// Leaves the running session to the next run, once nothing is in flight. False until then, and if init
    /// refused the handoff.
    fn hand_over(&mut self, service: &Service) -> bool {
        // Messages for application endpoints this owner doesn't use.
        while self.rt.receive().is_some() {}
        if self.command.is_some() || !self.pending.is_empty() || !self.receive.is_empty() {
            return false;
        }
        let Some((domain, next)) = self.rt.space() else { return false };
        // Every key and button up: the next run starts from nothing held, and a key still down comes again.
        if let Some(seat) = self.seat.as_mut() {
            let _ = seat.release_reset_hid(true, true, sys::after_ms(500));
        }
        let mut w = service::Writer::default();
        w.u64(HANDOFF).u64(next).handle(domain);
        let memory = self.rt.owned_memory();
        w.u64(memory.len() as u64);
        for mem in memory {
            w.handle(mem);
        }
        if !self.rt.hand_over(&mut w) {
            return false;
        }
        w.bytes(&self.session.encode());
        if let Some(buffer) = &self.firmware_buffer {
            w.handle(buffer.mem);
        }
        match service.stopped(&w.bytes, &w.handles) {
            Ok(()) => {
                println!("MTP: stopped; {} bytes and {} handles handed over", w.bytes.len(), w.handles.len());
                true
            }
            Err(error) => {
                println!("MTP: init refused the handoff: {error:?}");
                false
            }
        }
    }
    /// One pass over the mailbox, the FIFO and the next queued command. The time of the next
    /// key repeat or input retry, if one is due.
    fn work(&mut self) -> Option<u64> {
        self.rt.work();
        while io::read32(self.fifo + 0x402c) >= 4 {
            self.receive
                .extend_from_slice(&io::read32(self.fifo + 0x4028).to_le_bytes());
            assert!(self.receive.len() <= MAX_FRAME, "MTP frame limit");
            if self.receive.len() >= 8 {
                let size = frame_size(&self.receive).expect("MTP FIFO framing");
                if self.receive.len() == size {
                    let frame = core::mem::take(&mut self.receive);
                    self.frame(&frame);
                }
            }
        }
        if let Some(command) = self.command.as_ref() {
            assert!(
                sys::clock() < command.until,
                "MTP command acknowledgement timeout"
            );
        }
        if self.command.is_none() && !self.pending.is_empty() {
            let (iface, payload) = self.pending.remove(0);
            self.send(iface, &payload);
        }
        self.seat.as_mut().and_then(|seat| seat.flush())
    }
}
/// The FIFO interrupt signals bit 1 of the owner's notification; the mailbox interrupt bit 2; init's stop bit 3.
const MAILBOX_BIT: u64 = 2;
const STOP_BIT: u64 = 3;

/// What an earlier run handed over: the DART domain, the RTKit session with its buffers, the interfaces and the
/// firmware's working storage. None for a handoff this build doesn't read.
fn resume(handoff: &service::Handoff, mailbox: u64, sram: (u64, u64)) -> Option<(apple_rtkit::Rtkit, Session, Option<DmaBuffer>)> {
    let mut r = service::Reader::new(handoff);
    if r.u64()? != HANDOFF {
        return None;
    }
    let next = r.u64()?;
    let domain = r.handle()?;
    let mut memory = Vec::new();
    for _ in 0..r.u64()? {
        memory.push(r.handle()?);
    }
    let space = DmaSpace::adopt(domain, 16384, next).ok()?;
    let mut memory = memory.into_iter();
    let rt = Rtkit::resume_owned(mailbox, Some(Box::new(space)), sram, &mut r, |iova, len| {
        DmaBuffer::adopt(memory.next()?, domain, iova, len).ok()
    })?;
    let session = Session::decode(r.bytes()?)?;
    let firmware = match session.firmware {
        Some((iova, len)) => Some(DmaBuffer::adopt(r.handle()?, domain, iova, usize::try_from(len).ok()?).ok()?),
        None => None,
    };
    (r.done() && memory.next().is_none()).then_some((rt, session, firmware))
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("MTP bootstrap");
    let mut service = Service::from(&b);
    let asc = map(&b, "asc");
    let mailbox = map(&b, "mailbox");
    let fifo = map(&b, "fifo");
    let irq_regs = map(&b, "dockirq");
    let running = io::read32(asc + 0x44) & 16 != 0;
    let handoff = service.handoff();
    if running && handoff.is_none() {
        // Started by an earlier run that didn't hand it over, as after a crash: there's no stopping it to start again.
        println!("MTP: already running, and no earlier run handed it over");
        return 1;
    }
    let sram = (
        b.value_u64("sram-base").unwrap(),
        b.value_u64("sram-size").unwrap(),
    );
    let notification = sys::notify_create().unwrap();
    let irq = IrqEvent::wired(
        b.handle("irq").unwrap(),
        b.value_u64("irq").unwrap() as u32,
        notification,
        1,
        0,
    )
    .unwrap();
    write32(irq_regs, 0);
    write32(irq_regs + 4, 12);
    let seat = dross_rt::seat::Seat::from_bootstrap(&b, "apple-mtp");
    let resumed = match handoff.filter(|_| running) {
        Some(handoff) => match resume(&handoff, mailbox, sram) {
            Some(resumed) => Some(resumed),
            None => {
                println!("MTP: a handoff this build doesn't read");
                return 1;
            }
        },
        None => None,
    };
    let (rt, session, firmware_buffer) = match resumed {
        Some(resumed) => resumed,
        None => {
            let space = DmaSpace::platform(b.handle("dma").expect("MTP DMA authority"), b.value_u64("device").unwrap(), 16384)
                .expect("MTP isolated DART");
            (Rtkit::new(mailbox, Some(space), sram), Session::new(), None)
        }
    };
    let firmware = b.handle("firmware").map(|h| {
        let size = sys::mem_size(h).unwrap();
        assert!(size <= 1 << 20, "MTP firmware module limit");
        let at = sys::vm_map(h, 0, size, 0, vm::READ).unwrap();
        let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) }.to_vec();
        sys::vm_unmap(at, size).unwrap();
        bytes
    });
    let mut mtp = Mtp {
        rt,
        fifo,
        irq_regs,
        irq,
        session,
        receive: Vec::new(),
        seat,
        keyboard: [0; 8],
        pending: Vec::new(),
        command: None,
        firmware,
        firmware_buffer,
        gpio: b.handle("gpio"),
        pointer: Pointer::default(),
        rejected_frames: 0,
    };
    if running {
        println!("MTP: resumed run {}", service.start());
    } else {
        write32(asc + 0x44, 16);
        mtp.rt.send(0, (6 << 52) | 0x220);
        let until = sys::after_ms(5000);
        while mtp.rt.ap != 0x20 || mtp.rt.iop != 0x20 {
            assert!(sys::clock() < until, "RTKit startup timeout");
            mtp.work();
            pause();
        }
        println!("MTP RTKit running");
    }
    if let Some(stop) = service.stop_channel() {
        let _ = sys::channel_bind(stop, notification, 1 << STOP_BIT);
    }
    // With the mailbox interrupt, firmware messages and FIFO data both end the wait, so an idle
    // owner sleeps; the wait only bounds key repeat, command acknowledgement checks and a 1 s
    // backstop. Without it the mailbox is polled every millisecond, as before.
    let mailbox_irq = b
        .handle("mailbox-irq")
        .zip(b.value_u64("mailbox-irq").and_then(|n| u32::try_from(n).ok()))
        .and_then(|(resource, source)| sys::irq_bind(resource, source, notification, MAILBOX_BIT, 0).ok());
    println!("MTP: management messages {}", if mailbox_irq.is_some() { "by mailbox interrupt" } else { "by polling" });
    let mut fired = false;
    let mut stopping = false;
    loop {
        let next = mtp.work();
        stopping |= service.stop_requested();
        if stopping && mtp.hand_over(&service) {
            return 0;
        }
        write32(mtp.fifo + 4, 8);
        write32(mtp.irq_regs + 4, 12);
        write32(mtp.irq_regs, 8);
        // The kernel masks the level interrupt when it fires; ack only after a pass drained the
        // inbox, so a message that arrived meanwhile fires it again.
        if core::mem::take(&mut fired) {
            if let Some(irq) = mailbox_irq {
                let _ = sys::irq_ack(irq);
            }
        }
        let bound = match (mailbox_irq.is_some(), stopping || mtp.command.is_some() || !mtp.pending.is_empty()) {
            (false, _) => 1,
            (true, true) => 10,
            (true, false) => 1000,
        };
        let deadline = next.map_or(sys::after_ms(bound), |at| at.min(sys::after_ms(bound)));
        fired = mtp.irq.wait(deadline).unwrap_or(0) & MAILBOX_BIT != 0;
    }
}
