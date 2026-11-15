//! Virtio keyboards, mice and tablets, as the desktop's seat.
use crate::device::{Device, Dma};
use alloc::vec::Vec;
use dross_rt::{Handle, sys};
use dross_rt::seat::{Seat, TouchFrame, TouchPoint};
use virtiod::{
    keys::{self, Report},
    queue::{Queue, Segment},
};

const EVENTS: u16 = 64;
const EVENT_BYTES: u64 = 8;
const SELECT: u64 = 0;
const SUBSELECT: u64 = 1;
const SIZE: u64 = 2;
const DATA: u64 = 8;
const SELECT_EVENT_BITS: u8 = 0x11;
const SELECT_ABSOLUTE_INFO: u8 = 0x12;
const SYN: u16 = 0;
const KEY: u16 = 1;
const REL: u16 = 2;
const ABS: u16 = 3;
const REL_X: u16 = 0;
const REL_Y: u16 = 1;
const REL_WHEEL: u16 = 8;
const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;

struct Pointer {
    x: i32,
    y: i32,
    /// An absolute device's largest X and Y; zero for a relative one.
    range: (i32, i32),
}

struct Source {
    device: Device,
    queue: Queue,
    events: Dma,
    // Holds the queue's memory, which the device uses for as long as this program runs.
    _ring: Dma,
    irq: Handle,
    of_head: Vec<u16>,
    pointer: Pointer,
    dx: i32,
    dy: i32,
    wheel: i32,
    moved: bool,
    mt: bool,
    slot: usize,
    active: [bool; 16],
    touches: [TouchPoint; 16],
    device_id: u32,
}
impl Source {
    fn new(device: Device, notification: Handle, bit: u64, width: u32, height: u32) -> Source {
        device.negotiate(0);
        let (queue, _ring) = device.queue(0, EVENTS);
        let events = Dma::new(device.dma, EVENTS as u64 * EVENT_BYTES);
        let irq = device.bind(notification, bit);
        // An absolute device reports its axes' largest values.
        let maximum = |axis: u8| {
            device.set_config8(SELECT, SELECT_ABSOLUTE_INFO);
            device.set_config8(SUBSELECT, axis);
            if device.config8(SIZE) == 0 { 0 } else { device.config32(DATA + 4) as i32 }
        };
        device.set_config8(SELECT, SELECT_EVENT_BITS);
        device.set_config8(SUBSELECT, ABS as u8);
        let mt = maximum(0x35) > 0;
        let range = if mt {
            (maximum(0x35), maximum(0x36))
        } else if maximum(0) > 0 {
            (maximum(0), maximum(1))
        } else {
            (0, 0)
        };
        device.start();
        let mut source = Source {
            device,
            queue,
            events,
            _ring,
            irq,
            of_head: alloc::vec![0; EVENTS as usize],
            pointer: Pointer { x: width as i32 / 2, y: height as i32 / 2, range },
            dx: 0,
            dy: 0,
            wheel: 0,
            moved: false,
            mt,
            slot: 0,
            active: [false; 16],
            touches: [TouchPoint::default(); 16],
            device_id: bit.trailing_zeros() + 1,
        };
        for slot in 0..EVENTS {
            source.offer(slot);
        }
        source.device.notify(0);
        source
    }
    fn offer(&mut self, slot: u16) {
        let segment = Segment { address: self.events.physical + slot as u64 * EVENT_BYTES, length: EVENT_BYTES as u32, writable: true };
        let head = self.queue.push(&[segment]).expect("a virtio input event per descriptor");
        self.of_head[head as usize] = slot;
    }
    /// The next event from the device: its type, code and value.
    fn next(&mut self) -> Option<(u16, u16, i32)> {
        let (head, _) = self.queue.pop()?;
        let slot = self.of_head[head as usize];
        let at = self.events.address + slot as u64 * EVENT_BYTES;
        // SAFETY: inside this driver's mapping, and the device has given this slot back.
        let event = unsafe {
            (
                u16::from_le((at as *const u16).read_volatile()),
                u16::from_le(((at + 2) as *const u16).read_volatile()),
                i32::from_le(((at + 4) as *const i32).read_volatile()),
            )
        };
        self.offer(slot);
        self.device.notify(0);
        Some(event)
    }
}

/// `run` is init's number for this run of virtiod (`service-start`), 1 for a native one.
pub fn run(devices: Vec<Device>, channel: Handle, run: u64, width: u32, height: u32) {
    let notification = sys::notify_create().expect("input notification");
    let mut sources: Vec<Source> = devices
        .into_iter()
        .take(64)
        .enumerate()
        .map(|(index, device)| Source::new(device, notification, 1 << index, width, height))
        .collect();
    let mut seat = Seat::new(channel, "virtiod", run);
    let (mut report, mut last) = (Report::default(), Report::default());
    let mut buttons = 0u8;
    loop {
        let next = seat.flush().unwrap_or(u64::MAX);
        let _ = sys::notify_wait(notification, next);
        for source in &mut sources {
            source.device.interrupted();
            let _ = sys::irq_ack(source.irq);
            while let Some((kind, code, value)) = source.next() {
                match kind {
                    KEY => {
                        if let Some(button) = keys::button(code) {
                            buttons = if value != 0 { buttons | button } else { buttons & !button };
                            source.moved = true;
                        } else if let Some(key) = keys::code(code) {
                            // A device's own repeats are ignored: the window server has its own timing.
                            if value != 2 {
                                report.set(key, value != 0);
                            }
                        }
                    }
                    REL => match code {
                        REL_X => (source.dx, source.moved) = (source.dx + value, true),
                        REL_Y => (source.dy, source.moved) = (source.dy + value, true),
                        REL_WHEEL => (source.wheel, source.moved) = (source.wheel + value, true),
                        _ => {}
                    },
                    ABS if source.mt => match code {
                        0x2f => source.slot = (value as usize).min(16),
                        0x39 if source.slot < 16 => {
                            source.active[source.slot] = value >= 0;
                            source.touches[source.slot].id = value as u32;
                        }
                        0x35 | 0x36 if source.slot < 16 => {
                            let (range, size) = if code == 0x35 {
                                (source.pointer.range.0, width)
                            } else {
                                (source.pointer.range.1, height)
                            };
                            let position =
                                (value as i64 * (size as i64 - 1) / range.max(1) as i64) as i32;
                            if code == 0x35 {
                                source.touches[source.slot].x = position
                            } else {
                                source.touches[source.slot].y = position
                            }
                        }
                        _ => {}
                    },
                    ABS => {
                        let pointer = &mut source.pointer;
                        let scale = |value: i32, range: i32, size: u32| {
                            (value as i64 * (size as i64 - 1) / range.max(1) as i64) as i32
                        };
                        if code == ABS_X {
                            pointer.x = scale(value, pointer.range.0, width);
                            source.moved = true;
                        } else if code == ABS_Y {
                            pointer.y = scale(value, pointer.range.1, height);
                            source.moved = true;
                        }
                    }
                    SYN if source.mt => {
                        if code == 0 || code == 3 {
                            let mut contacts = [TouchPoint::default(); 16];
                            let mut count = 0;
                            if code == 3 {
                                source.active.fill(false);
                            } else {
                                for (active, point) in source.active.iter().zip(source.touches) {
                                    if *active {
                                        contacts[count] = point;
                                        count += 1;
                                    }
                                }
                            }
                            seat.touch_frame(TouchFrame {
                                device: source.device_id,
                                time: sys::clock(),
                                contacts,
                                count: count as u8,
                                cancel: code == 3,
                            });
                        }
                    }
                    SYN => {
                        if report != last {
                            seat.keyboard(&report.0, &last.0);
                            last = report;
                        }
                        if core::mem::take(&mut source.moved) {
                            // A tablet says where it points, unscaled; a mouse how far it moved.
                            if source.pointer.range != (0, 0) {
                                seat.tablet(buttons, source.pointer.x, source.pointer.y, source.wheel);
                            } else {
                                seat.mouse(buttons, source.dx, source.dy, source.wheel);
                            }
                            (source.dx, source.dy, source.wheel) = (0, 0, 0);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}
