// SPDX-License-Identifier: GPL-2.0-only
//! Host models of the touchscreen: a TLMM with the five pins, an S3706B on a fake I2C bus, and a GENI engine
//! that carries the bus, so the driver runs as the phone runs it: pins, engine, RMI4 session, seat.
use crate::{pins, seat, sensor};
use oscar_desktop::protocol::{Input, TouchPoint};
use qcom_geni::{
    Error, I2c, Registers,
    i2c::{self, Controller, reg},
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    vec::Vec,
};

// ---- TLMM ----

#[derive(Clone, Debug, PartialEq, Eq)]
enum PinEvent {
    Write(u8, u32, u32),
    Delay(u64),
}
struct Tlmm {
    regs: [[u32; 3]; 5],
    events: Vec<PinEvent>,
    /// A pin whose CTL ignores writes.
    stuck: Option<usize>,
}
impl Tlmm {
    /// As the bootloader leaves them on both phones: bus pins as inputs on GPIO, the rest GPIO inputs.
    fn boot() -> Self {
        Self { regs: [[0; 3]; 5], events: Vec::new(), stuck: None }
    }
    fn writes(&self) -> Vec<PinEvent> {
        self.events.clone()
    }
}
impl pins::Board for Tlmm {
    fn read(&mut self, pin: usize, offset: u32) -> u32 {
        self.regs[pin][offset as usize / 4]
    }
    fn write(&mut self, pin: usize, offset: u32, value: u32) {
        self.events.push(PinEvent::Write(pins::NUMBERS[pin], offset, value));
        if self.stuck == Some(pin) && offset == pins::CTL {
            return;
        }
        self.regs[pin][offset as usize / 4] = value;
    }
    fn delay_ms(&mut self, ms: u64) {
        self.events.push(PinEvent::Delay(ms));
    }
}

#[test]
fn the_cold_sequence_holds_reset_before_power_then_pulses_it_as_r11_does() {
    let mut t = Tlmm::boot();
    pins::hold(&mut t).unwrap();
    use PinEvent::*;
    assert_eq!(
        t.writes(),
        [
            Write(49, 0, 4),
            Write(50, 0, 4),
            Write(99, 4, 0),
            Write(99, 0, 0x200),
            Write(88, 4, 0),
            Write(88, 0, 0x200),
        ]
    );
    t.events.clear();
    pins::release(&mut t).unwrap();
    assert_eq!(
        t.writes(),
        [
            Delay(10),
            Write(88, 4, 2),
            Write(88, 0, 0x200),
            Delay(10),
            Write(99, 4, 2),
            Write(99, 0, 0x200),
            Delay(10),
            Write(99, 4, 0),
            Write(99, 0, 0x200),
            Delay(10),
            Write(99, 4, 2),
            Write(99, 0, 0x200),
            Write(99, 0, 0x3c3),
            Write(125, 0, 0x1c3),
            Delay(100),
        ]
    );
}

#[test]
fn hold_refuses_a_pin_another_owner_set_up_before_writing_anything() {
    for (pin, offset, value) in [(3, pins::INTR_CFG, 1), (4, pins::INTR_CFG, 0x100), (3, pins::INTR_CFG, 0x100), (0, pins::CTL, 0x200), (2, pins::CTL, 4)]
    {
        let mut t = Tlmm::boot();
        t.regs[pin][offset as usize / 4] = value;
        let refused = pins::hold(&mut t).unwrap_err();
        assert_eq!((refused.pin, refused.offset, refused.value), (pins::NUMBERS[pin], offset, value));
        assert!(t.events.is_empty());
    }
}

#[test]
fn a_pin_that_does_not_read_back_is_refused() {
    let mut t = Tlmm::boot();
    t.stuck = Some(pins::RESET);
    assert_eq!(pins::hold(&mut t).unwrap_err().pin, 99);
}

#[test]
fn every_run_starts_from_reset_whether_the_last_stopped_or_died() {
    // Stopped: quiesce left reset and VIO low.
    let mut t = Tlmm::boot();
    pins::hold(&mut t).unwrap();
    pins::release(&mut t).unwrap();
    pins::quiesce(&mut t).unwrap();
    assert_eq!((t.regs[pins::RESET][1] & 2, t.regs[pins::VIO][1] & 2), (0, 0));
    pins::hold(&mut t).unwrap();
    pins::release(&mut t).unwrap();
    // Died with the sensor running: the next hold takes reset low, then VIO, before anything else.
    t.events.clear();
    pins::hold(&mut t).unwrap();
    let outputs: Vec<_> = t.events.iter().filter(|e| matches!(e, PinEvent::Write(_, 4, _))).cloned().collect();
    assert_eq!(outputs, [PinEvent::Write(99, 4, 0), PinEvent::Write(88, 4, 0)]);
    pins::release(&mut t).unwrap();
}

// ---- S3706B ----

#[derive(Clone, Debug, PartialEq, Eq)]
enum Wire {
    Read(u8, usize),
    Write(Vec<u8>),
}
struct S3706 {
    packets: BTreeMap<(u8, usize), Vec<u8>>,
    configured: bool,
    control0: u8,
    mask: u8,
    frames: VecDeque<[u8; 80]>,
    last: [u8; 80],
    /// The sensor reset itself after configuration (F01 status 0x81 again).
    reset: bool,
    wire: Vec<Wire>,
    nack_at: Option<usize>,
}
fn control_descriptor() -> (Vec<u8>, Vec<u8>) {
    (
        vec![0x22, 0, 0x8f, 0xd4, 0x18, 6, 0, 0, 1, 0x20, 0],
        vec![
            0x0f, 0x1f, 0x14, 0x87, 0x12, 8, 0x1f, 0x14, 0xc9, 1, 7, 0x83, 2, 0x1f, 0xeb, 0x14, 3, 3, 4, 5, 3, 7, 10,
            0x2f, 1, 1, 0x1e, 0x1f, 0x10, 1, 4, 1, 8, 1,
        ],
    )
}
impl S3706 {
    /// The 6's sensor (1080x2280) or the 6T's (1080x2340), fresh from reset.
    fn new(max_y: u16) -> Self {
        let (presence, structure) = control_descriptor();
        let c8 = [0x37, 4, max_y as u8, (max_y >> 8) as u8, 9, 0x45, 0x5c, 0x44, 0, 0, 0, 0, 0x21, 0x10, 1];
        let mut packets = BTreeMap::new();
        for (a, b) in [
            (0xe9, vec![0x23, 0, 0x0c, 0, 0x41, 0x34]),
            (0xe3, vec![0x2b, 0x22, 0x0d, 6, 1, 1]),
            (0xdd, vec![0x4a, 0, 0x13, 8, 1, 0x12]),
            (0xd7, vec![0; 6]),
            (0x36, b"S3706B\0\0".to_vec()),
            (0x4a, vec![1]),
            // Query and data descriptors: register 1 only, 80 bytes in ten subpackets.
            (0x4b, vec![2]),
            (0x4c, vec![3, 2]),
            (0x4d, vec![80, 0xff, 7]),
            (0x51, vec![2]),
            (0x52, vec![3, 2]),
            (0x53, vec![80, 0xff, 7]),
            (0x4e, vec![presence.len() as u8]),
            (0x4f, presence),
            (0x50, structure),
            (0x13, c8.to_vec()),
            (0x19, vec![1, 1, 0]),
            (0x1b, vec![1, 10, 0]),
            (0x1d, vec![0xff]),
            (7, vec![7]),
        ] {
            packets.insert((a, b.len()), b);
        }
        Self {
            packets,
            configured: false,
            control0: 0x63,
            mask: 0,
            frames: VecDeque::new(),
            last: [0; 80],
            reset: false,
            wire: Vec::new(),
            nack_at: None,
        }
    }
    fn status(&self) -> u8 {
        if self.configured && !self.reset { 0 } else { 0x81 }
    }
    fn touch(&mut self, contacts: &[(usize, u16, u16)]) {
        let mut packet = [0; 80];
        for &(slot, x, y) in contacts {
            packet[slot * 8..slot * 8 + 6].copy_from_slice(&[1, x as u8, (x >> 8) as u8, y as u8, (y >> 8) as u8, 40]);
        }
        self.frames.push_back(packet);
    }
    fn writes(&self) -> Vec<Vec<u8>> {
        self.wire
            .iter()
            .filter_map(|w| match w {
                Wire::Write(b) if b[0] != 0xff => Some(b.clone()),
                _ => None,
            })
            .collect()
    }
}
#[derive(Clone)]
struct Sensor(Rc<RefCell<S3706>>);
impl I2c for Sensor {
    fn write(&mut self, address: u8, bytes: &[u8]) -> qcom_geni::Result<()> {
        assert_eq!(address, 0x20);
        let mut s = self.0.borrow_mut();
        s.wire.push(Wire::Write(bytes.to_vec()));
        if s.nack_at == Some(s.wire.len() - 1) {
            return Err(Error::Nack);
        }
        match *bytes {
            [0xff, 0] => {}
            [0x0d, v] => {
                s.control0 = v & !0x80;
                s.configured |= v & 0x80 != 0;
            }
            [0x0e, v] => s.mask = v,
            _ => panic!("write the sensor's session never makes: {bytes:x?}"),
        }
        Ok(())
    }
    fn write_read(&mut self, address: u8, pointer: &[u8], response: &mut [u8]) -> qcom_geni::Result<()> {
        assert_eq!((address, pointer.len()), (0x20, 1));
        let mut s = self.0.borrow_mut();
        let register = pointer[0];
        s.wire.push(Wire::Read(register, response.len()));
        if s.nack_at == Some(s.wire.len() - 1) {
            return Err(Error::Nack);
        }
        match (register, response.len()) {
            (6, 1) => response[0] = s.status(),
            (6, 2) => {
                response[0] = s.status();
                response[1] = if s.frames.is_empty() { 0 } else { 4 };
            }
            (8, 80) => {
                if let Some(next) = s.frames.pop_front() {
                    s.last = next;
                }
                response.copy_from_slice(&s.last);
            }
            (0x0d, 1) => response[0] = s.control0,
            (0x0e, 1) => response[0] = s.mask,
            key => response.copy_from_slice(s.packets.get(&key).unwrap_or_else(|| panic!("no register {key:x?}"))),
        }
        Ok(())
    }
}
fn clock() -> impl FnMut() -> u64 {
    let mut now = 1_000_000_000;
    move || {
        now += 1_000_000;
        now
    }
}

#[test]
fn a_fresh_sensor_is_identified_discovered_and_configured_with_two_f01_writes() {
    let s = Rc::new(RefCell::new(S3706::new(2279)));
    let (sensor, seed) = sensor::start(&mut Sensor(s.clone()), clock()).unwrap();
    assert_eq!(&sensor.identity.product, b"S3706B\0\0");
    assert_eq!((sensor.discovery.max_x, sensor.discovery.max_y, sensor.discovery.objects), (1079, 2279, 10));
    assert_eq!(seed.frame.map(|f| f.count), Some(0));
    assert!(seed.seed);
    assert_eq!(s.borrow().writes(), [vec![0x0d, 0x84 | 0x60], vec![0x0e, 6]]);
}

#[test]
fn polls_report_nothing_new_a_contact_a_move_and_a_lift() {
    let s = Rc::new(RefCell::new(S3706::new(2339)));
    let mut bus = Sensor(s.clone());
    let (mut sensor, _) = sensor::start(&mut bus, clock()).unwrap();
    assert_eq!(sensor.poll(&mut bus).unwrap().frame, None);
    s.borrow_mut().touch(&[(2, 540, 2339)]);
    s.borrow_mut().touch(&[(2, 545, 2300), (5, 10, 20)]);
    s.borrow_mut().touch(&[]);
    let mut frames = Vec::new();
    for _ in 0..4 {
        let report = sensor.poll(&mut bus).unwrap();
        frames.push(seat::frame(&report, 7));
    }
    let point = |id, x, y| TouchPoint { id, x, y };
    let contacts = |f: &Option<Input>| match f {
        Some(Input::TouchFrame { count, contacts, cancel: false, device: seat::DEVICE, .. }) => {
            Some(contacts[..usize::from(*count)].to_vec())
        }
        None => None,
        other => panic!("{other:?}"),
    };
    assert_eq!(contacts(&frames[0]), Some(vec![point(2, 540, 2339)]));
    assert_eq!(contacts(&frames[1]), Some(vec![point(2, 545, 2300), point(5, 10, 20)]));
    assert_eq!(contacts(&frames[2]), Some(vec![]));
    assert_eq!(contacts(&frames[3]), None);
    // Polling writes nothing but the page select.
    assert_eq!(s.borrow().writes().len(), 2);
}

#[test]
fn a_sensor_that_reset_itself_ends_the_session_and_a_new_start_brings_it_back() {
    let s = Rc::new(RefCell::new(S3706::new(2279)));
    let mut bus = Sensor(s.clone());
    let (mut sensor, _) = sensor::start(&mut bus, clock()).unwrap();
    s.borrow_mut().reset = true;
    assert_eq!(sensor.poll(&mut bus).unwrap_err(), Error::DeviceReset);
    // What the next run does after its own pin reset: no state from the first session is needed or refused.
    let fresh = Rc::new(RefCell::new(S3706::new(2279)));
    let mut bus = Sensor(fresh.clone());
    let (mut sensor, _) = sensor::start(&mut bus, clock()).unwrap();
    fresh.borrow_mut().touch(&[(0, 1, 1)]);
    assert_eq!(sensor.poll(&mut bus).unwrap().frame.unwrap().count, 1);
}

#[test]
fn other_hardware_is_refused_as_permanent_and_a_wire_fault_is_not() {
    let s = Rc::new(RefCell::new(S3706::new(2279)));
    s.borrow_mut().packets.insert((0x36, 8), b"S3320AB\0".to_vec());
    let error = sensor::start(&mut Sensor(s.clone()), clock()).err().unwrap();
    assert!(sensor::permanent(error));
    assert!(s.borrow().writes().is_empty());
    let s = Rc::new(RefCell::new(S3706::new(2400)));
    let error = sensor::start(&mut Sensor(s.clone()), clock()).err().unwrap();
    assert!(sensor::permanent(error), "{error:?}");
    assert!(s.borrow().writes().is_empty());
    for at in [0, 5, 20] {
        let s = Rc::new(RefCell::new(S3706::new(2279)));
        s.borrow_mut().nack_at = Some(at);
        let error = sensor::start(&mut Sensor(s.clone()), clock()).err().unwrap();
        assert_eq!(error, Error::Nack);
        assert!(!sensor::permanent(error));
    }
}

// ---- The seat ----

#[test]
fn the_seat_gets_a_cancel_first_and_the_newest_snapshot_when_it_was_full() {
    let down = |time, x| {
        let mut contacts = [TouchPoint::default(); 16];
        contacts[0] = TouchPoint { id: 3, x, y: 9 };
        Input::TouchFrame { device: seat::DEVICE, time, count: 1, contacts, cancel: false }
    };
    let mut taken = Vec::new();
    let mut s = seat::Seat::default();
    let mut take = |input: Input| {
        taken.push(input);
        seat::Sent::Taken
    };
    assert_eq!(s.offer(seat::cancel(1), &mut take), seat::Sent::Taken);
    assert_eq!(s.offer(down(2, 1), &mut take), seat::Sent::Taken);
    assert!(s.down());
    assert!(matches!(taken[0], Input::TouchFrame { cancel: true, count: 0, .. }));
    // Two frames find the seat full: only the newer one is kept, and it goes when there is room.
    assert_eq!(s.offer(down(3, 2), |_| seat::Sent::Full), seat::Sent::Full);
    assert_eq!(s.offer(down(4, 3), |_| seat::Sent::Full), seat::Sent::Full);
    let mut later = Vec::new();
    let flushed = s.flush(|input| {
        later.push(input);
        seat::Sent::Taken
    });
    assert_eq!(flushed, seat::Sent::Taken);
    assert_eq!(later, [down(4, 3)]);
    assert_eq!((s.sent, s.dropped), (3, 2));
    assert_eq!(s.offer(down(5, 3), |_| seat::Sent::Closed), seat::Sent::Closed);
}

#[test]
fn a_cancel_the_seat_had_no_room_for_goes_before_the_next_frame() {
    let mut s = seat::Seat::default();
    assert_eq!(s.offer(seat::cancel(1), |_| seat::Sent::Full), seat::Sent::Full);
    let mut order = Vec::new();
    let frame = Input::TouchFrame { device: 1, time: 2, count: 0, contacts: [TouchPoint::default(); 16], cancel: false };
    s.offer(frame, |i| {
        order.push(i);
        seat::Sent::Taken
    });
    assert!(matches!(order[0], Input::TouchFrame { cancel: true, .. }));
    assert_eq!(order[1], frame);
    assert!(!s.down());
    assert!(seat::encode(order[1]).is_some());
}

// ---- The GENI engine carrying the bus ----

/// A GENI serial engine in I2C FIFO mode whose transfers reach an `S3706`: what Controller writes is what the sensor
/// sees. Interrupt status is computed from the transfer in flight, as the hardware raises it.
struct Engine {
    registers: BTreeMap<u32, u32>,
    sensor: Sensor,
    tx: Vec<u8>,
    tx_length: usize,
    address: u8,
    hold: bool,
    pointer: Vec<u8>,
    rx: VecDeque<u32>,
    reading: bool,
    done: bool,
    time: u64,
    log: Vec<(u32, u32)>,
}
#[derive(Clone)]
struct Geni(Rc<RefCell<Engine>>);
impl Geni {
    fn new(sensor: Sensor) -> Self {
        Self(Rc::new(RefCell::new(Engine {
            registers: BTreeMap::from([
                (reg::FW_REVISION, 3 << 8),
                (reg::TX_PARAMETERS, 32 << 24 | 16 << 16),
                (reg::RX_PARAMETERS, 32 << 24 | 16 << 16),
            ]),
            sensor,
            tx: Vec::new(),
            tx_length: 0,
            address: 0,
            hold: false,
            pointer: Vec::new(),
            rx: VecDeque::new(),
            reading: false,
            done: false,
            time: 0,
            log: Vec::new(),
        })))
    }
}
impl Registers for Geni {
    fn read32(&self, o: u32) -> qcom_geni::Result<u32> {
        let e = self.0.borrow();
        Ok(match o {
            reg::IRQ_STATUS => {
                let base = *e.registers.get(&o).unwrap_or(&0);
                let rx = if e.reading && !e.rx.is_empty() { 1 << 26 } else { 0 };
                base | rx | if e.done && e.rx.is_empty() { 1 } else { 0 }
            }
            reg::RX_STATUS => e.rx.len().min(16) as u32,
            reg::TX_STATUS => 0,
            reg::STATUS => u32::from(e.hold && e.done || !e.done && (e.reading || e.tx_length != 0)),
            _ => *e.registers.get(&o).unwrap_or(&0),
        })
    }
    fn write32(&mut self, o: u32, v: u32) -> qcom_geni::Result<()> {
        let mut e = self.0.borrow_mut();
        e.log.push((o, v));
        match o {
            reg::IRQ_CLEAR => {
                let old = *e.registers.get(&reg::IRQ_STATUS).unwrap_or(&0);
                e.registers.insert(reg::IRQ_STATUS, old & !v);
                if v & 1 != 0 && e.rx.is_empty() {
                    e.done = false;
                    e.reading = false;
                }
            }
            reg::COMMAND => {
                e.address = (v >> 9 & 0x7f) as u8;
                e.hold = v & 4 != 0;
                e.done = false;
                if v >> 27 == 1 {
                    e.tx.clear();
                    e.tx_length = e.registers[&reg::TX_LENGTH] as usize;
                    e.registers.insert(reg::IRQ_STATUS, 1 << 30);
                } else {
                    let length = e.registers[&reg::RX_LENGTH] as usize;
                    let mut response = vec![0; length];
                    let (address, pointer, mut sensor) = (e.address, e.pointer.clone(), e.sensor.clone());
                    drop(e);
                    let result = sensor.write_read(address, &pointer, &mut response);
                    let mut e = self.0.borrow_mut();
                    if result.is_err() {
                        e.registers.insert(reg::IRQ_STATUS, 1 << 10);
                        return Ok(());
                    }
                    for chunk in response.chunks(4) {
                        let mut word = [0; 4];
                        word[..chunk.len()].copy_from_slice(chunk);
                        e.rx.push_back(u32::from_le_bytes(word));
                    }
                    e.reading = true;
                    e.done = true;
                }
            }
            reg::TX_FIFO => {
                let take = (e.tx_length - e.tx.len()).min(4);
                e.tx.extend_from_slice(&v.to_le_bytes()[..take]);
                if e.tx.len() == e.tx_length {
                    e.tx_length = 0;
                    let bytes = core::mem::take(&mut e.tx);
                    if e.hold {
                        e.pointer = bytes;
                        e.done = true;
                    } else {
                        let (address, mut sensor) = (e.address, e.sensor.clone());
                        drop(e);
                        let result = sensor.write(address, &bytes);
                        let mut e = self.0.borrow_mut();
                        if result.is_err() {
                            e.registers.insert(reg::IRQ_STATUS, 1 << 10);
                        } else {
                            e.done = true;
                        }
                    }
                }
            }
            reg::RX_FIFO => {}
            _ => {
                e.registers.insert(o, v);
            }
        }
        Ok(())
    }
    fn now_us(&self) -> u64 {
        self.0.borrow().time
    }
    fn pause(&mut self) {
        self.0.borrow_mut().time += 10;
    }
}
/// RX_FIFO reads pop a word, which `read32(&self)` cannot do through the model's shared borrow: a thin wrapper.
#[derive(Clone)]
struct Io(Geni);
impl Registers for Io {
    fn read32(&self, o: u32) -> qcom_geni::Result<u32> {
        if o == reg::RX_FIFO {
            return Ok(self.0.0.borrow_mut().rx.pop_front().unwrap_or(0));
        }
        self.0.read32(o)
    }
    fn write32(&mut self, o: u32, v: u32) -> qcom_geni::Result<()> {
        self.0.write32(o, v)
    }
    fn now_us(&self) -> u64 {
        self.0.now_us()
    }
    fn pause(&mut self) {
        self.0.pause()
    }
}

#[test]
fn the_whole_driver_over_the_engine_reaches_the_seat() {
    let s = Rc::new(RefCell::new(S3706::new(2279)));
    let geni = Geni::new(Sensor(s.clone()));
    let mut io = Io(geni.clone());
    i2c::reset_engine(&mut io).unwrap();
    i2c::select_fifo_mode(&mut io).unwrap();
    let mut controller = Controller::attach_powered(io.clone(), 19_200_000).unwrap();
    let (mut sensor, seed) = sensor::start(&mut controller, clock()).unwrap();
    assert_eq!(seed.frame.unwrap().count, 0);
    s.borrow_mut().touch(&[(1, 100, 200)]);
    let report = sensor.poll(&mut controller).unwrap();
    let Some(Input::TouchFrame { count: 1, contacts, .. }) = seat::frame(&report, 5) else { panic!() };
    assert_eq!(contacts[0], TouchPoint { id: 1, x: 100, y: 200 });
    // A stop leaves the engine raising nothing; the next run's reset and attach take it as it is.
    i2c::quiesce(&mut io).unwrap();
    assert_eq!(geni.0.borrow().registers[&reg::IRQ_ENABLE], 0);
    assert_eq!(geni.0.borrow().registers[&reg::SE_IRQ_ENABLE], 0);
    i2c::reset_engine(&mut io).unwrap();
    let mut controller = Controller::attach_powered(io, 19_200_000).unwrap();
    let fresh = Rc::new(RefCell::new(S3706::new(2279)));
    geni.0.borrow_mut().sensor = Sensor(fresh.clone());
    sensor::start(&mut controller, clock()).unwrap();
    assert_eq!(fresh.borrow().writes().len(), 2);
}

#[test]
fn a_run_that_died_mid_transfer_leaves_an_engine_the_next_run_recovers() {
    let s = Rc::new(RefCell::new(S3706::new(2279)));
    let geni = Geni::new(Sensor(s.clone()));
    let mut io = Io(geni.clone());
    let mut controller = Controller::attach_powered(io.clone(), 19_200_000).unwrap();
    sensor::start(&mut controller, clock()).unwrap();
    // The process dies after the pointer write of a repeated-start read: the engine holds the bus.
    {
        let mut e = geni.0.borrow_mut();
        e.hold = true;
        e.done = true;
        e.registers.insert(reg::IRQ_STATUS, 1);
    }
    assert_eq!(Controller::attach_powered(io.clone(), 19_200_000).err().map(|_| ()), Some(()));
    // Abort is acknowledged by the engine dropping the command.
    struct Aborting(Io);
    impl Registers for Aborting {
        fn read32(&self, o: u32) -> qcom_geni::Result<u32> {
            self.0.read32(o)
        }
        fn write32(&mut self, o: u32, v: u32) -> qcom_geni::Result<()> {
            if o == reg::COMMAND_CTRL && v == 2 {
                let mut e = self.0.0.0.borrow_mut();
                e.hold = false;
                e.done = false;
            }
            self.0.write32(o, v)
        }
        fn now_us(&self) -> u64 {
            self.0.now_us()
        }
        fn pause(&mut self) {
            self.0.pause()
        }
    }
    i2c::reset_engine(&mut Aborting(io.clone())).unwrap();
    assert!(geni.0.borrow().log.contains(&(reg::COMMAND_CTRL, 2)));
    let mut controller = Controller::attach_powered(io.clone(), 19_200_000).unwrap();
    let fresh = Rc::new(RefCell::new(S3706::new(2279)));
    geni.0.borrow_mut().sensor = Sensor(fresh);
    sensor::start(&mut controller, clock()).unwrap();
    let _ = &mut io;
}

#[test]
fn the_attention_trigger_is_level_low_to_the_apps_processor_and_left_off() {
    let mut t = Tlmm::boot();
    // A run that died left the attention interrupt on (the kernel turns it off at the last close; this is the fallback).
    t.regs[pins::ATTENTION][2] = 1 | 3 << 5 | 1 << 4;
    pins::hold(&mut t).unwrap();
    assert_eq!(t.regs[pins::ATTENTION][2] & 1, 0);
    pins::release(&mut t).unwrap();
    // Edge-both bits from someone else's setup are replaced, not kept.
    t.regs[pins::ATTENTION][2] = 3 << 2 | 1 << 1;
    pins::arm_attention(&mut t).unwrap();
    assert_eq!(t.regs[pins::ATTENTION][2], 3 << 5 | 1 << 4);
    pins::quiesce(&mut t).unwrap();
    assert_eq!(t.regs[pins::ATTENTION][2] & 1, 0);
}
