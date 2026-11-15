use super::*;
use i2c::{Controller, reg};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    vec::Vec,
};

#[derive(Default)]
struct Hardware {
    registers: BTreeMap<u32, u32>,
    writes: Vec<(u32, u32)>,
    rx: VecDeque<u32>,
    time: u64,
    failure: Option<Error>,
    stall: bool,
    abort_ack: bool,
    remaining: usize,
}
impl Hardware {
    fn ready() -> Self {
        Self {
            registers: BTreeMap::from([
                (reg::FW_REVISION, 3 << 8),
                (reg::TX_PARAMETERS, 32 << 24 | 8 << 16),
                (reg::RX_PARAMETERS, 32 << 24 | 8 << 16),
            ]),
            abort_ack: true,
            ..Self::default()
        }
    }
}
#[derive(Clone)]
struct Io(Rc<RefCell<Hardware>>);
impl Registers for Io {
    fn read32(&self, o: u32) -> Result<u32> {
        let mut h = self.0.borrow_mut();
        if o == reg::RX_FIFO {
            return h.rx.pop_front().ok_or(Error::Incomplete);
        }
        Ok(*h.registers.get(&o).unwrap_or(&0))
    }
    fn write32(&mut self, o: u32, v: u32) -> Result<()> {
        let mut h = self.0.borrow_mut();
        h.writes.push((o, v));
        h.registers.insert(o, v);
        if o == reg::IRQ_CLEAR {
            let old = *h.registers.get(&reg::IRQ_STATUS).unwrap_or(&0);
            h.registers.insert(reg::IRQ_STATUS, old & !v);
        }
        if o == reg::COMMAND {
            h.remaining =
                *h.registers.get(&(if v >> 27 == 1 { reg::TX_LENGTH } else { reg::RX_LENGTH })).unwrap_or(&0) as usize;
            h.registers.insert(reg::STATUS, 1);
            if let Some(error) = h.failure {
                h.registers.insert(
                    reg::IRQ_STATUS,
                    match error {
                        Error::Nack => 1 << 10,
                        Error::Arbitration => 1 << 13,
                        _ => 1 << 3,
                    },
                );
            } else if !h.stall && v >> 27 == 1 {
                h.registers.insert(reg::IRQ_STATUS, 1 << 30);
            } else if !h.stall {
                let length = h.remaining;
                for at in (0..length).step_by(4) {
                    let mut word = [0; 4];
                    for i in 0..4 {
                        word[i] = (at + i) as u8;
                    }
                    h.rx.push_back(u32::from_le_bytes(word));
                }
                h.registers.insert(reg::RX_STATUS, length.div_ceil(4) as u32 | 1 << 31 | ((length % 4) as u32) << 28);
                h.registers.insert(reg::IRQ_STATUS, 1 << 27 | 1);
                h.registers.insert(reg::STATUS, 0);
            }
        }
        if o == reg::TX_FIFO {
            h.remaining = h.remaining.saturating_sub(4);
            if h.remaining == 0 {
                h.registers.insert(reg::IRQ_STATUS, 1);
                // Model command-active staying asserted during STOP_STRETCH.
                let held = h.registers[&reg::COMMAND] & 4 != 0;
                h.registers.insert(reg::STATUS, if held { 1 } else { 0 });
            }
        }
        if o == reg::COMMAND_CTRL && v == 2 && h.abort_ack {
            h.registers.insert(reg::IRQ_STATUS, 1 << 5);
            h.registers.insert(reg::STATUS, 0);
        }
        Ok(())
    }
    fn now_us(&self) -> u64 {
        self.0.borrow().time
    }
    fn pause(&mut self) {
        self.0.borrow_mut().time += 1000;
    }
}
fn controller() -> (Controller<Io>, Rc<RefCell<Hardware>>) {
    let h = Rc::new(RefCell::new(Hardware::ready()));
    (Controller::attach_powered(Io(h.clone()), 19_200_000).unwrap(), h)
}

#[test]
fn packing_and_repeated_start_follow_the_independent_register_protocol() {
    let (mut c, h) = controller();
    let mut data = [0xff; 5];
    c.write_read(0x20, &[0x34], &mut data).unwrap();
    assert_eq!(data, [0, 1, 2, 3, 4]);
    let h = h.borrow();
    let commands: Vec<_> = h.writes.iter().filter(|&&(o, _)| o == reg::COMMAND).map(|&(_, v)| v).collect();
    assert_eq!(commands, [1 << 27 | 0x20 << 9 | 4, 2 << 27 | 0x20 << 9]);
    assert_eq!(h.registers[&reg::TX_PACK0], 0x7f8fe);
    assert_eq!(h.registers[&reg::TX_PACK1], 0xffefe);
    assert_eq!(h.registers[&reg::SCL_COUNTERS], 5 << 20 | 12 << 10 | 24);
}
#[test]
fn last_partial_tx_word_is_little_endian_and_length_excludes_padding() {
    let (mut c, h) = controller();
    c.write(0x3a, &[0xaa, 0xbb, 0xcc]).unwrap();
    let h = h.borrow();
    assert_eq!(h.registers[&reg::TX_LENGTH], 3);
    assert_eq!(h.registers[&reg::TX_FIFO], 0x00ccbbaa);
}
#[test]
fn absent_firmware_or_a_live_dma_owner_cannot_cause_any_register_write() {
    for (offset, value) in
        [(reg::FW_REVISION, 2 << 8), (reg::IF_DISABLE, 1), (reg::DMA_MODE, 1), (reg::GSI_EVENTS, 1), (reg::STATUS, 1)]
    {
        let mut h = Hardware::ready();
        h.registers.insert(offset, value);
        let h = Rc::new(RefCell::new(h));
        assert!(Controller::attach_powered(Io(h.clone()), 19_200_000).is_err());
        assert!(h.borrow().writes.is_empty());
    }
}
#[test]
fn fifo_mode_selection_clears_leftover_dma_and_gsi_as_linux_then_attach_works() {
    for (dma, gsi) in [(0x5, 0), (0, 0xf), (0x1, 0x3), (0, 0)] {
        let mut h = Hardware::ready();
        h.registers.insert(reg::DMA_MODE, dma);
        h.registers.insert(reg::GSI_EVENTS, gsi);
        let h = Rc::new(RefCell::new(h));
        let mut io = Io(h.clone());
        // attach alone keeps refusing a leftover setting, without writes
        if dma | gsi != 0 {
            assert!(Controller::attach_powered(io.clone(), 19_200_000).is_err());
            assert!(h.borrow().writes.is_empty());
        }
        let after = i2c::select_fifo_mode(&mut io).unwrap();
        assert!(!after.dma_mode && after.gsi_events == 0);
        let writes = h.borrow().writes.clone();
        let mut expected = Vec::new();
        if dma & 1 != 0 {
            expected.push((reg::DMA_MODE, dma & !1)); // other bits kept, as geni_se_io_set_mode
        }
        if gsi != 0 {
            expected.push((reg::GSI_EVENTS, 0));
        }
        assert_eq!(writes, expected);
        assert!(Controller::attach_powered(io, 19_200_000).is_ok());
    }
}
#[test]
fn fifo_mode_selection_refuses_wrong_protocol_gpi_only_or_busy_engine_without_writes() {
    for (offset, value, error) in [
        (reg::FW_REVISION, 2 << 8, Error::Unsupported),
        (reg::FW_REVISION, 0, Error::Unsupported),
        (reg::IF_DISABLE, 1, Error::Unsupported),
        (reg::STATUS, 1, Error::Busy),
        (reg::STATUS, 1 << 12, Error::Busy),
    ] {
        let mut h = Hardware::ready();
        h.registers.insert(offset, value);
        h.registers.insert(reg::DMA_MODE, 1);
        let h = Rc::new(RefCell::new(h));
        assert_eq!(i2c::select_fifo_mode(&mut Io(h.clone())).err(), Some(error));
        assert!(h.borrow().writes.is_empty());
    }
}
#[test]
fn recover_after_a_nack_lifts_the_poison_so_the_next_transfer_works() {
    let (mut c, h) = controller();
    h.borrow_mut().failure = Some(Error::Nack);
    assert_eq!(c.write(0x3a, &[0, 0xff, 0]), Err(Error::Nack));
    assert_eq!(c.write(0x3a, &[0, 0xff, 0]), Err(Error::Poisoned));
    h.borrow_mut().failure = None;
    h.borrow_mut().registers.insert(reg::STATUS, 0);
    h.borrow_mut().rx.extend([7, 8]);
    h.borrow_mut().registers.insert(reg::RX_STATUS, 2);
    // Leftover RX words are drained by the recovery, not handed to a caller.
    {
        // RX_STATUS follows the model's FIFO.
        struct Draining(Io);
        impl Registers for Draining {
            fn read32(&self, o: u32) -> Result<u32> {
                if o == reg::RX_STATUS {
                    return Ok(self.0.0.borrow().rx.len() as u32);
                }
                self.0.read32(o)
            }
            fn write32(&mut self, o: u32, v: u32) -> Result<()> {
                self.0.write32(o, v)
            }
            fn now_us(&self) -> u64 {
                self.0.now_us()
            }
            fn pause(&mut self) {
                self.0.pause()
            }
        }
        let (_, mut state) = c.into_parts();
        let mut session = state.with_io(Draining(Io(h.clone())));
        session.recover().unwrap();
        assert!(h.borrow().rx.is_empty());
        assert!(!state.poisoned());
        let mut session = state.with_io(Io(h.clone()));
        session.write(0x3a, &[0, 0xff, 0]).unwrap();
    }
    let h = h.borrow();
    let ctrl: Vec<_> = h.writes.iter().filter(|&&(o, _)| o == reg::COMMAND_CTRL).collect();
    assert_eq!(ctrl.len(), 1, "only the failed transfer's own abort; the idle recovery issues none");
}
#[test]
fn recover_aborts_a_command_still_active_and_refuses_while_fifos_are_busy() {
    let (mut c, h) = controller();
    h.borrow_mut().stall = true;
    assert_eq!(c.write(0x20, &[1]), Err(Error::Timeout));
    h.borrow_mut().registers.insert(reg::STATUS, 1);
    h.borrow_mut().registers.insert(reg::TX_STATUS, 0);
    let before = h.borrow().writes.iter().filter(|&&(o, _)| o == reg::COMMAND_CTRL).count();
    c.recover().unwrap();
    let after = h.borrow().writes.iter().filter(|&&(o, _)| o == reg::COMMAND_CTRL).count();
    assert_eq!(after, before + 1, "an active command is aborted");
    assert!(!c.poisoned());
    // A TX FIFO that does not drain keeps the poison.
    let (mut c, h) = controller();
    h.borrow_mut().failure = Some(Error::Nack);
    let _ = c.write(0x20, &[1]);
    h.borrow_mut().registers.insert(reg::STATUS, 0);
    h.borrow_mut().registers.insert(reg::TX_STATUS, 3);
    assert_eq!(c.recover(), Err(Error::Busy));
    assert!(c.poisoned());
}
#[test]
fn nack_and_arbitration_are_not_retried_or_masked_as_success() {
    for error in [Error::Nack, Error::Arbitration] {
        let (mut c, h) = controller();
        h.borrow_mut().failure = Some(error);
        assert_eq!(c.write(0x20, &[1]), Err(error));
        assert!(c.poisoned());
        let count = h.borrow().writes.len();
        assert_eq!(c.write(0x20, &[1]), Err(Error::Poisoned));
        assert_eq!(count, h.borrow().writes.len());
    }
}
#[test]
fn a_stuck_transfer_and_a_stuck_abort_are_bounded_without_bus_clear_or_reset() {
    let (mut c, h) = controller();
    h.borrow_mut().stall = true;
    h.borrow_mut().abort_ack = false;
    assert_eq!(c.write(0x20, &[1]), Err(Error::Timeout));
    assert!(c.poisoned());
    assert!(h.borrow().time <= 202_000);
    assert_eq!(h.borrow().writes.iter().filter(|&&(o, _)| o == reg::COMMAND_CTRL).count(), 1);
}
#[test]
fn broadcast_address_is_refused_before_command_publication() {
    let (mut c, h) = controller();
    let n = h.borrow().writes.len();
    assert_eq!(c.write(0, &[1]), Err(Error::BadRequest));
    assert_eq!(h.borrow().writes.len(), n);
}

#[derive(Default)]
struct Packets {
    page: u8,
    registers: BTreeMap<u16, Vec<u8>>,
    writes: Vec<(u16, Vec<u8>)>,
    fail: bool,
}
#[derive(Clone)]
struct SensorBus(Rc<RefCell<Packets>>);
impl I2c for SensorBus {
    fn write(&mut self, address: u8, bytes: &[u8]) -> Result<()> {
        assert_eq!(address, 0x20);
        let mut p = self.0.borrow_mut();
        let target = (p.page as u16) << 8 | bytes[0] as u16;
        p.writes.push((target, bytes[1..].to_vec()));
        if bytes[0] == 255 {
            p.page = bytes[1];
        } else {
            p.registers.insert(target, bytes[1..].to_vec());
        }
        Ok(())
    }
    fn write_read(&mut self, address: u8, bytes: &[u8], response: &mut [u8]) -> Result<()> {
        assert_eq!(address, 0x20);
        let mut p = self.0.borrow_mut();
        if p.fail {
            p.fail = false;
            return Err(Error::Nack);
        }
        let at = (p.page as u16) << 8 | bytes[0] as u16;
        response.fill(0);
        if let Some(data) = p.registers.get(&at) {
            if data.len() != response.len() {
                return Err(Error::Incomplete);
            }
            response.copy_from_slice(data);
        }
        Ok(())
    }
}
fn sensor() -> (rmi4::Transport<SensorBus>, Rc<RefCell<Packets>>) {
    let mut p = Packets::default();
    for (address, bytes) in [
        (0xe9, &[0x10, 0x70, 0x80, 0x90, 1, 1][..]),
        (0xe3, &[0x20, 0x30, 0xa0, 0xb0, 2, 0x12]),
        (0x20, &[1]),
        (0x24, &[3]),
        (0x25, &[4, 1, 1]),
        (0x26, &[1, 1, 4, 1]),
        (0x27, &[2]),
        (0x28, &[4, 3]),
        (0x29, &[1, 1, 16, 3]),
        (0xa1, &[0x38, 4, 0xe8, 8]),
        (0x80, &[0]),
        (0x90, &[0]),
        (0x91, &[2]),
        (0xb1, &[1, 100, 0, 200, 0, 30, 2, 2, 0, 0, 0, 0, 0, 0, 0, 0]),
    ] {
        p.registers.insert(address, bytes.to_vec());
    }
    let p = Rc::new(RefCell::new(p));
    (rmi4::Transport::new(SensorBus(p.clone())), p)
}
#[test]
fn pdt_and_packet_descriptors_determine_addresses_without_fixed_f12_offsets() {
    let (mut bus, p) = sensor();
    let s = rmi4::Sensor::probe(&mut bus).unwrap();
    assert_eq!((s.max_x, s.max_y, s.objects), (1080, 2280, 2));
    assert_eq!(s.data_address, 0xb1);
    s.configure(&mut bus).unwrap();
    assert_eq!(p.borrow().registers[&0x80], [0x84]);
    assert_eq!(p.borrow().registers[&0x81], [3]);
    let frame = s.read_frame(&mut bus).unwrap().unwrap();
    assert_eq!(frame.count, 1);
    assert_eq!((frame.contacts[0].x, frame.contacts[0].y), (100, 200));
}
#[test]
fn malformed_descriptor_lengths_and_continuations_never_produce_an_offset() {
    assert!(rmi4::descriptor_item(&[4, 3], &[1, 1, 16], 1).is_err());
    assert!(rmi4::descriptor_item(&[2, 2], &[8, 128], 1).is_err());
    assert!(rmi4::descriptor_item(&[1, 2], &[8], 1).is_err());
    assert_eq!(
        rmi4::descriptor_item(&[4, 3], &[1, 1, 16, 3], 1).unwrap(),
        rmi4::Item { offset: 1, size: 16, subpackets: 3 }
    );
}
#[test]
fn transport_error_invalidates_page_cache_before_the_next_transfer() {
    let (mut bus, p) = sensor();
    let mut byte = [0];
    bus.read(0x20, &mut byte).unwrap();
    p.borrow_mut().fail = true;
    assert_eq!(bus.read(0x20, &mut byte), Err(Error::Nack));
    let n = p.borrow().writes.len();
    bus.read(0x20, &mut byte).unwrap();
    assert_eq!(p.borrow().writes.len(), n + 1);
}
#[test]
fn full_contact_frames_release_missing_contacts_and_cancel_on_fault() {
    use oscar_desktop::protocol::{Input, Message, Packet};
    let (mut bus, _) = sensor();
    let s = rmi4::Sensor::probe(&mut bus).unwrap();
    let seat = rmi4::Seat::new(1, 1080, 2280, &s).unwrap();
    let mut raw = [0; 16];
    raw[0] = 1;
    raw[1..3].copy_from_slice(&1080u16.to_le_bytes());
    raw[3..5].copy_from_slice(&2280u16.to_le_bytes());
    let frame = rmi4::decode_f12(&raw, 2, 1080, 2280).unwrap();
    let event = seat.frame(&frame, 123).unwrap();
    let packet = Packet::new(0, 0, Message::Input(event));
    assert_eq!(Packet::decode(&packet.encode().unwrap()).unwrap(), packet);
    let Input::TouchFrame { count, contacts, .. } = event else { panic!() };
    assert_eq!(count, 1);
    assert_eq!((contacts[0].x, contacts[0].y), (1079, 2279));
    let Input::TouchFrame { count, cancel, .. } = seat.frame(&rmi4::Frame::default(), 124).unwrap() else { panic!() };
    assert_eq!((count, cancel), (0, false));
    let Input::TouchFrame { count, cancel, .. } = seat.cancel(125) else { panic!() };
    assert_eq!((count, cancel), (0, true));
    raw[0] = 0xff;
    assert!(rmi4::decode_f12(&raw, 2, 1080, 2280).is_err());
}

#[test]
fn malformed_descriptor_and_contact_inputs_do_not_escape_bounds() {
    let mut seed = 0x7b13d44eu32;
    for _ in 0..4096 {
        let mut bytes = [0u8; 64];
        for byte in &mut bytes {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *byte = (seed >> 24) as u8;
        }
        let _ = rmi4::descriptor_item(&bytes[..(bytes[0] as usize % 35) + 1], &bytes, bytes[1] as u16);
        let _ = rmi4::decode_f12(&bytes, 8, 1080, 2280);
    }
}

#[test]
fn flash_programming_status_is_refused_before_touch_configuration_writes() {
    let (mut bus, p) = sensor();
    let sensor = rmi4::Sensor::probe(&mut bus).unwrap();
    p.borrow_mut().registers.insert(0x90, std::vec![0x40]);
    let n = p.borrow().writes.len();
    assert_eq!(sensor.configure(&mut bus), Err(Error::Unsupported));
    // One page-select may precede the status read; no device-control write.
    assert!(p.borrow().writes[n..].iter().all(|&(address, _)| address & 255 == 255));
}

#[test]
fn moving_actual_controller_state_never_repeats_setup_and_preserves_poison() {
    let hardware = Rc::new(RefCell::new(Hardware::ready()));
    let controller = Controller::attach_powered(Io(hardware.clone()), 19_200_000).unwrap();
    let (io, mut state) = controller.into_parts();
    let setup = hardware.borrow().writes.clone();
    {
        let _session = state.with_io(io);
    }
    assert_eq!(hardware.borrow().writes, setup);
    let baseline_hw = Rc::new(RefCell::new(Hardware::ready()));
    let mut baseline = Controller::attach_powered(Io(baseline_hw.clone()), 19_200_000).unwrap();
    let mut response = [0; 8];
    baseline.write_read(0x20, &[0x4a], &mut response).unwrap();
    let before = hardware.borrow().writes.len();
    state.with_io(Io(hardware.clone())).write_read(0x20, &[0x4a], &mut response).unwrap();
    assert_eq!(&hardware.borrow().writes[before..], &baseline_hw.borrow().writes[setup.len()..]);
    hardware.borrow_mut().failure = Some(Error::Nack);
    assert!(state.with_io(Io(hardware.clone())).write(0x20, &[0x4a]).is_err());
    assert!(state.poisoned());
    let writes = hardware.borrow().writes.len();
    assert_eq!(state.with_io(Io(hardware.clone())).write(0x20, &[0x4a]), Err(Error::Poisoned));
    assert_eq!(hardware.borrow().writes.len(), writes);
}

#[test]
fn bounded_packet_reads_drain_multiple_fifo_windows_without_setup_or_retry() {
    struct StreamingIo(Io);
    impl Registers for StreamingIo {
        fn read32(&self, o: u32) -> Result<u32> {
            let h = self.0.0.borrow();
            if h.registers.get(&reg::COMMAND).is_some_and(|v| v >> 27 == 2) && h.failure.is_none() && !h.rx.is_empty() {
                let depth = (h.registers[&reg::RX_PARAMETERS] >> 16 & 63) as usize;
                if o == reg::RX_STATUS {
                    return Ok(h.rx.len().min(depth) as u32);
                }
                if o == reg::IRQ_STATUS {
                    return Ok(1 << 26 | u32::from(h.rx.len() <= depth));
                }
            }
            drop(h);
            self.0.read32(o)
        }
        fn write32(&mut self, o: u32, v: u32) -> Result<()> {
            self.0.write32(o, v)
        }
        fn now_us(&self) -> u64 {
            self.0.now_us()
        }
        fn pause(&mut self) {
            self.0.pause()
        }
    }
    let hardware = Rc::new(RefCell::new(Hardware::ready()));
    let controller = Controller::attach_powered(StreamingIo(Io(hardware.clone())), 19_200_000).unwrap();
    let (io, mut state) = controller.into_parts();
    let initial = hardware.borrow().writes.len();
    let mut data = [0; 512];
    state.with_io(io).write_read(0x20, &[0x53], &mut data).unwrap();
    for (i, b) in data.iter().enumerate() {
        assert_eq!(*b, i as u8)
    }
    assert_eq!(hardware.borrow().writes[initial..].iter().filter(|(o, _)| *o == reg::COMMAND).count(), 2);
    assert!(!state.poisoned());
    assert!(
        hardware.borrow().writes[initial..].iter().all(|(o, _)| ![
            0x20,
            0x24,
            0x28,
            reg::CLOCK,
            reg::CLK_SELECT,
            reg::TX_PACK0,
            reg::RX_PACK0
        ]
        .contains(o))
    );
}

#[test]
fn a_dead_owners_active_command_is_aborted_and_its_leftovers_drained() {
    let hardware = Rc::new(RefCell::new(Hardware::ready()));
    {
        let mut h = hardware.borrow_mut();
        h.registers.insert(reg::STATUS, 1);
        h.registers.insert(reg::IRQ_STATUS, 1 << 26);
        h.rx.extend([1, 2]);
        h.registers.insert(reg::RX_STATUS, 2);
    }
    // The model leaves RX_STATUS as written; the drain reads both words and the check sees it cleared.
    struct Draining(Io);
    impl Registers for Draining {
        fn read32(&self, o: u32) -> Result<u32> {
            if o == reg::RX_STATUS {
                return Ok(self.0.0.borrow().rx.len() as u32);
            }
            self.0.read32(o)
        }
        fn write32(&mut self, o: u32, v: u32) -> Result<()> {
            self.0.write32(o, v)
        }
        fn now_us(&self) -> u64 {
            self.0.now_us()
        }
        fn pause(&mut self) {
            self.0.pause()
        }
    }
    let mut io = Draining(Io(hardware.clone()));
    i2c::reset_engine(&mut io).unwrap();
    let h = hardware.borrow();
    assert!(h.writes.contains(&(reg::COMMAND_CTRL, 2)));
    assert!(h.rx.is_empty());
    assert_eq!(h.registers[&reg::IRQ_STATUS], 0);
    drop(h);
    hardware.borrow_mut().registers.insert(reg::RX_STATUS, 0);
    Controller::attach_powered(Io(hardware.clone()), 19_200_000).unwrap();
}
#[test]
fn an_idle_engine_is_only_cleared_and_a_stuck_one_times_out() {
    let hardware = Rc::new(RefCell::new(Hardware::ready()));
    i2c::reset_engine(&mut Io(hardware.clone())).unwrap();
    assert!(!hardware.borrow().writes.iter().any(|(o, _)| *o == reg::COMMAND_CTRL));
    let hardware = Rc::new(RefCell::new(Hardware { abort_ack: false, ..Hardware::ready() }));
    hardware.borrow_mut().registers.insert(reg::STATUS, 1);
    assert_eq!(i2c::reset_engine(&mut Io(hardware.clone())).unwrap_err(), Error::Timeout);
    let hardware = Rc::new(RefCell::new(Hardware::ready()));
    hardware.borrow_mut().registers.insert(reg::FW_REVISION, 2 << 8);
    assert_eq!(i2c::reset_engine(&mut Io(hardware.clone())).unwrap_err(), Error::Unsupported);
    assert!(hardware.borrow().writes.is_empty());
}
