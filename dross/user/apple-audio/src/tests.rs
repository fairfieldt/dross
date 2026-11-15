// SPDX-License-Identifier: GPL-2.0-only
use super::*;
use i2c::{Controller, Kind, Register, Registers};
use std::{cell::RefCell, collections::VecDeque, rc::Rc, vec::Vec};

#[derive(Clone)]
struct Fake(Rc<RefCell<Hardware>>);
struct Hardware {
    revision: u32,
    control: u32,
    status: u32,
    mask: u32,
    fifo_counts: u32,
    slave_address_control: u32,
    now: u64,
    tx: Vec<u32>,
    writes: Vec<(u16, u32)>,
    received: VecDeque<u32>,
    values: [u8; 4],
    completion: Option<u32>,
    delay: usize,
    waits: usize,
    clock_step: u64,
    fail_write: Option<usize>,
    fail_read: Option<u16>,
    empty_rx: bool,
    status_time: Option<u64>,
    ack_time: Option<u64>,
    receive_time: Option<u64>,
    /// 16-bit register addresses: reads are five TX words, writes four.
    wide: bool,
    wide_values: Vec<(u16, u8)>,
}
impl Fake {
    fn new() -> Self {
        Self(Rc::new(RefCell::new(Hardware {
            revision: 6,
            control: 0,
            status: i2c::TX_EMPTY,
            mask: 17,
            fifo_counts: 0,
            slave_address_control: 0,
            now: 1,
            tx: Vec::new(),
            writes: Vec::new(),
            received: VecDeque::new(),
            values: [0, 0, 0x32, 0x1a],
            completion: Some(i2c::ENDED | i2c::TX_EMPTY),
            delay: 0,
            waits: 0,
            clock_step: 1_000_000,
            fail_write: None,
            fail_read: None,
            empty_rx: false,
            status_time: None,
            ack_time: None,
            receive_time: None,
            wide: false,
            wide_values: Vec::new(),
        })))
    }
    fn tx(&self) -> Vec<u32> {
        self.0
            .borrow()
            .writes
            .iter()
            .filter(|(o, _)| *o == i2c::TX)
            .map(|(_, v)| *v)
            .collect()
    }
}
impl Registers for Fake {
    fn read32(&mut self, offset: u16) -> Result<u32, ()> {
        let mut h = self.0.borrow_mut();
        if h.fail_read == Some(offset) {
            return Err(());
        }
        Ok(match offset {
            i2c::REVISION => h.revision,
            i2c::CONTROL => h.control,
            i2c::IMASK => h.mask,
            i2c::FIFO_COUNTS => h.fifo_counts,
            i2c::SLAVE_ADDRESS_CONTROL => h.slave_address_control,
            i2c::XFSTA => 0,
            i2c::STATUS => {
                let (read, write) = if h.wide { (5, 4) } else { (4, 3) };
                if h.tx.len() == read {
                    if let Some(now) = h.status_time.take() {
                        h.now = now;
                    }
                }
                let written = h.tx.len() == write && h.tx[write - 1] & (i2c::STOP | i2c::READ) == i2c::STOP;
                if (h.tx.len() == read || written) && h.waits >= h.delay {
                    if let Some(status) = h.completion {
                        h.status = status;
                    }
                }
                h.status
            }
            i2c::RX => {
                if let Some(now) = h.receive_time.take() {
                    h.now = now;
                }
                h.tx.clear();
                if h.empty_rx {
                    i2c::RX_EMPTY
                } else {
                    h.received.pop_front().unwrap_or(i2c::RX_EMPTY)
                }
            }
            _ => return Err(()),
        })
    }
    fn write32(&mut self, offset: u16, value: u32) -> Result<(), ()> {
        let mut h = self.0.borrow_mut();
        h.writes.push((offset, value));
        if h.fail_write == Some(h.writes.len()) {
            return Err(());
        }
        match offset {
            i2c::IMASK => h.mask = value,
            i2c::CONTROL => {
                h.control = value;
                h.tx.clear();
                h.received.clear();
                h.status |= i2c::TX_EMPTY;
            }
            i2c::STATUS => {
                if value == i2c::ENDED && h.tx.len() == 4 {
                    if let Some(now) = h.ack_time.take() {
                        h.now = now;
                    }
                }
                h.status = (h.status & !value) | i2c::TX_EMPTY;
                if value == i2c::ENDED && h.tx.len() == if h.wide { 4 } else { 3 } {
                    h.tx.clear();
                }
            }
            i2c::TX => {
                h.tx.push(value);
                let (read, write) = if h.wide { (5, 4) } else { (4, 3) };
                if h.tx.len() == write && value & (i2c::STOP | i2c::READ) == i2c::STOP {
                    h.waits = 0;
                    h.status = i2c::BUSY;
                    return Ok(());
                }
                if h.wide && h.tx.len() == read {
                    let register = (h.tx[1] << 8 | h.tx[2]) as u16;
                    let Some(&(_, v)) = h.wide_values.iter().find(|(r, _)| *r == register) else { return Err(()) };
                    h.received.push_back(v as u32);
                    h.waits = 0;
                    h.status = i2c::BUSY;
                } else if !h.wide && h.tx.len() == read {
                    let i = match h.tx[1] {
                        0 => 0,
                        0x7f => 1,
                        0x7d => 2,
                        2 => 3,
                        _ => return Err(()),
                    };
                    let v = h.values[i] as u32;
                    h.received.push_back(v);
                    h.waits = 0;
                    h.status = i2c::BUSY;
                }
            }
            _ => return Err(()),
        }
        Ok(())
    }
    fn now(&mut self) -> u64 {
        self.0.borrow().now
    }
    fn wait(&mut self) {
        let mut h = self.0.borrow_mut();
        h.waits += 1;
        h.now = h.now.wrapping_add(h.clock_step);
    }
}
fn pins_ready() -> pins::Snapshot {
    pins::Snapshot {
        raw: [0x220, 0x220, 0x220, 0x220, 3],
    }
}
#[test]
fn pin_bank_access_requires_actual_stable_power_not_just_a_mapping() {
    assert!(pins::stable_gpio_state(255, false));
    assert!(!pins::stable_gpio_state(255, true));
    for raw in [
        0,
        15,
        240,
        0x8f,
        0xff | (1 << 31),
        0xff | (1 << 28),
        0xff | (1 << 11),
        0xff | (1 << 10),
    ] {
        assert!(!pins::stable_gpio_state(raw, false));
    }
}
fn ready(bus: Bus, fake: Fake) -> Controller<Fake> {
    let mut c = Controller::new(bus, fake);
    c.initialize(pins_ready().validate(bus).unwrap()).unwrap();
    c
}

#[test]
fn real_combined_reads_match_fixed_addresses_and_have_no_codec_data_write() {
    for bus in [Bus::I2c1, Bus::I2c3] {
        for address in bus.addresses() {
            let fake = Fake::new();
            let mut c = ready(bus, fake.clone());
            let codec = probe::codec(&mut c, address).unwrap();
            assert_eq!(codec.revision_and_pg, 0x32);
            assert_eq!(codec.revision(), 3);
            assert_eq!(codec.pg_id(), 2);
            assert!(codec.software_shutdown_observed());
            let address = (address as u32) << 1;
            let expected: Vec<_> = [0, 0x7f, 0x7d, 2]
                .into_iter()
                .flat_map(|reg| [0x100 | address, reg, 0x101 | address, 0x601])
                .collect();
            assert_eq!(fake.tx(), expected);
            assert!(!c.poisoned());
        }
    }
}
#[test]
fn fifo_reset_is_controller_only_and_is_recorded_after_idle_inspection() {
    for (revision, value) in [(5, 0x704), (6, 0xf04)] {
        let fake = Fake::new();
        fake.0.borrow_mut().revision = revision;
        let _c = ready(Bus::I2c1, fake.clone());
        let writes = &fake.0.borrow().writes;
        assert_eq!(
            &writes[..3],
            &[
                (i2c::IMASK, 0),
                (i2c::CONTROL, value),
                (i2c::STATUS, i2c::TX_EMPTY)
            ]
        );
        assert!(!writes.iter().any(|(r, _)| *r == i2c::TX));
    }
}
#[test]
fn unknown_or_busy_inherited_state_gets_no_write() {
    for status in [i2c::BUSY, i2c::JAMMED, 1 << 31] {
        let fake = Fake::new();
        fake.0.borrow_mut().status = status;
        let mut c = Controller::new(Bus::I2c1, fake.clone());
        assert!(
            c.initialize(pins_ready().validate(Bus::I2c1).unwrap())
                .is_err()
        );
        assert!(fake.0.borrow().writes.is_empty());
    }
}
#[test]
fn measured_idle_status_initializes_and_is_written_back_unchanged() {
    let fake = Fake::new();
    {
        let mut h = fake.0.borrow_mut();
        h.status = 0x10106;
        h.fifo_counts = 0x01020304;
        h.slave_address_control = 0x60000038;
    }
    let mut controller = Controller::new(Bus::I2c1, fake.clone());
    let snapshot = controller.inspect().unwrap();
    assert_eq!(snapshot.status, 0x10106);
    assert_eq!(snapshot.fifo_counts, 0x01020304);
    assert_eq!(snapshot.slave_address_control, 0x60000038);
    assert!(fake.0.borrow().writes.is_empty());
    controller
        .initialize(pins_ready().validate(Bus::I2c1).unwrap())
        .unwrap();
    assert!(fake.0.borrow().writes.contains(&(i2c::STATUS, 0x10106)));
}
#[test]
fn unnamed_status_bits_beside_the_idle_line_state_still_refuse() {
    for extra in [1 << 0, 1 << 3, 1 << 31] {
        let fake = Fake::new();
        fake.0.borrow_mut().status = 0x10106 | extra;
        let mut controller = Controller::new(Bus::I2c1, fake.clone());
        let fault = controller
            .initialize(pins_ready().validate(Bus::I2c1).unwrap())
            .unwrap_err();
        assert_eq!(fault.kind, Kind::UnknownState);
        assert!(fake.0.borrow().writes.is_empty());
    }
}
#[test]
fn failed_passive_mode_or_fifo_read_stops_before_any_controller_or_codec_write() {
    for offset in [i2c::FIFO_COUNTS, i2c::SLAVE_ADDRESS_CONTROL] {
        let fake = Fake::new();
        fake.0.borrow_mut().fail_read = Some(offset);
        let mut controller = Controller::new(Bus::I2c1, fake.clone());
        let fault = controller
            .initialize(pins_ready().validate(Bus::I2c1).unwrap())
            .unwrap_err();
        assert_eq!(fault.kind, Kind::Io);
        assert_eq!(fault.stage, i2c::Stage::Inspect);
        assert!(fake.0.borrow().writes.is_empty());
    }
}
#[test]
fn actual_pin_state_not_merely_board_metadata_gates_transfers() {
    for index in 0..4 {
        let mut s = pins_ready();
        s.raw[index] = 0;
        assert_eq!(
            s.validate(if index < 2 { Bus::I2c1 } else { Bus::I2c3 })
                .unwrap_err(),
            pins::Error::Pinmux
        );
        s.raw[index] = 0x20; // mux1 with input disabled remains unsupported
        assert!(
            s.validate(if index < 2 { Bus::I2c1 } else { Bus::I2c3 })
                .is_err()
        );
    }
    let mut s = pins_ready();
    s.raw[4] = 2;
    assert_eq!(
        s.validate(Bus::I2c1).unwrap_err(),
        pins::Error::ShutdownAsserted
    );
    for value in [0, 1, 0x23, 0xf] {
        s.raw[4] = value;
        assert_eq!(
            s.validate(Bus::I2c1).unwrap_err(),
            pins::Error::ShutdownMode
        );
    }
}
#[test]
fn a_ready_pin_witness_for_another_bus_does_not_initialize_this_one() {
    let fake = Fake::new();
    let mut c = Controller::new(Bus::I2c1, fake.clone());
    assert_eq!(
        c.initialize(pins_ready().validate(Bus::I2c3).unwrap())
            .unwrap_err()
            .kind,
        Kind::WrongBus
    );
    assert!(fake.0.borrow().writes.is_empty());
}
#[test]
fn uninitialized_and_non_board_addresses_never_transmit() {
    let fake = Fake::new();
    let mut c = Controller::new(Bus::I2c1, fake.clone());
    assert_eq!(
        c.read_register(0x38, Register::Page).unwrap_err().kind,
        Kind::NotInitialized
    );
    c.initialize(pins_ready().validate(Bus::I2c1).unwrap())
        .unwrap();
    for address in [0, 0x3b, 0x3c, 0x7f, 0xff] {
        assert_eq!(
            c.read_register(address, Register::Page).unwrap_err().kind,
            Kind::Address
        );
    }
    assert!(fake.tx().is_empty());
}
#[test]
fn nonzero_page_or_book_refuses_without_selecting_or_resetting_codec() {
    for (index, value, reads) in [(0, 2, 1), (1, 3, 2)] {
        let fake = Fake::new();
        fake.0.borrow_mut().values[index] = value;
        let mut c = ready(Bus::I2c1, fake.clone());
        let error = probe::codec(&mut c, 0x38).unwrap_err();
        assert_eq!(
            error,
            if index == 0 {
                probe::Error::NonzeroPage(value)
            } else {
                probe::Error::NonzeroBook(value)
            }
        );
        assert_eq!(fake.tx().len(), reads * 4);
    }
}
#[test]
fn actual_status_errors_are_reported_without_retry_or_reset() {
    for (status, kind) in [
        (1 << 6, Kind::ControllerTimeout),
        (1 << 23, Kind::PeripheralTimeout),
        (i2c::BUSY, Kind::Busy),
        (1 << 22, Kind::ArbitrationLost),
        (1 << 21, Kind::Nack),
        (1 << 31, Kind::UnknownState),
    ] {
        let fake = Fake::new();
        let mut c = ready(Bus::I2c1, fake.clone());
        fake.0.borrow_mut().completion = Some(i2c::ENDED | status);
        let error = c.read_register(0x38, Register::Revision).unwrap_err();
        assert_eq!(error.kind, kind);
        assert!(error.transfer_may_be_active);
        assert!(c.poisoned());
        let writes = fake.0.borrow().writes.len();
        assert_eq!(
            c.read_register(0x39, Register::Revision).unwrap_err().kind,
            Kind::Poisoned
        );
        assert_eq!(fake.0.borrow().writes.len(), writes);
        assert_eq!(fake.tx().len(), 4);
    }
}
#[test]
fn jam_detected_completion_retains_data_and_never_clears_or_retries() {
    let fake = Fake::new();
    let mut c = ready(Bus::I2c1, fake.clone());
    fake.0.borrow_mut().completion = Some(i2c::ENDED | (1 << 25));
    let error = c.read_register(0x38, Register::Revision).unwrap_err();
    assert_eq!(error.kind, Kind::Busy);
    assert!(error.transfer_may_be_active);
    assert!(c.poisoned());
    assert_eq!(fake.0.borrow().received.len(), 1);
    let writes = fake.0.borrow().writes.clone();
    assert_eq!(writes.iter().filter(|(r, _)| *r == i2c::CONTROL).count(), 1);
    assert!(!writes.contains(&(i2c::STATUS, i2c::ENDED)));
    assert_eq!(
        c.read_register(0x39, Register::Revision).unwrap_err().kind,
        Kind::Poisoned
    );
    assert_eq!(fake.0.borrow().writes, writes);
    assert_eq!(fake.tx().len(), 4);
}
#[test]
fn delayed_or_regressed_status_ack_and_receive_never_authorize_data() {
    // Clocks change inside actual device accesses rather than wait(). The
    // STATUS→RX regression stays >=start, testing the fresh STATUS timestamp.
    for (status_time, ack_time, receive_time, expected) in [
        (Some(100_000_001), None, None, Kind::Timeout),
        (Some(0), None, None, Kind::Clock),
        (None, Some(100_000_001), None, Kind::Timeout),
        (None, None, Some(100_000_001), Kind::Timeout),
        (None, None, Some(0), Kind::Clock),
        (Some(2), None, Some(1), Kind::Clock),
    ] {
        let fake = Fake::new();
        let mut c = ready(Bus::I2c1, fake.clone());
        {
            let mut h = fake.0.borrow_mut();
            h.status_time = status_time;
            h.ack_time = ack_time;
            h.receive_time = receive_time;
        }
        let error = c.read_register(0x38, Register::Revision).unwrap_err();
        assert_eq!(error.kind, expected);
        assert!(error.transfer_may_be_active);
        assert!(c.poisoned());
        let writes = fake.0.borrow().writes.clone();
        assert_eq!(
            c.read_register(0x39, Register::Revision).unwrap_err().kind,
            Kind::Poisoned
        );
        assert_eq!(fake.0.borrow().writes, writes);
    }
    let fake = Fake::new();
    let mut c = ready(Bus::I2c1, fake.clone());
    fake.0.borrow_mut().receive_time = Some(100_000_000);
    assert_eq!(c.read_register(0x38, Register::Revision), Ok(0x32));
    assert!(!c.poisoned());
}
#[test]
fn stuck_controller_has_absolute_and_poll_count_bounds_even_with_stuck_clock() {
    for clock_step in [0, 1_000_000] {
        let fake = Fake::new();
        let mut c = ready(Bus::I2c1, fake.clone());
        fake.0.borrow_mut().completion = None;
        fake.0.borrow_mut().clock_step = clock_step;
        let error = c.read_register(0x38, Register::Revision).unwrap_err();
        assert_eq!(
            error.kind,
            if clock_step == 0 {
                Kind::Clock
            } else {
                Kind::Timeout
            }
        );
        assert!(fake.0.borrow().waits <= i2c::POLL_LIMIT + 1);
        assert!(c.poisoned());
        assert_eq!(fake.tx().len(), 4);
    }
}
#[test]
fn late_completion_and_clock_regression_never_authorize_data() {
    for (step, delay, kind) in [(100_000_000, 1, Kind::Timeout), (u64::MAX, 1, Kind::Clock)] {
        let fake = Fake::new();
        let mut c = ready(Bus::I2c1, fake.clone());
        fake.0.borrow_mut().clock_step = step;
        fake.0.borrow_mut().delay = delay;
        assert_eq!(
            c.read_register(0x38, Register::Revision).unwrap_err().kind,
            kind
        );
        assert!(c.poisoned());
    }
}
#[test]
fn no_completion_or_data_is_fabricated_from_stale_xen_or_empty_fifo() {
    let fake = Fake::new();
    fake.0.borrow_mut().status |= i2c::ENDED;
    let mut c = ready(Bus::I2c1, fake.clone());
    fake.0.borrow_mut().completion = None;
    assert_eq!(
        c.read_register(0x38, Register::Revision).unwrap_err().kind,
        Kind::Timeout
    );
    let fake = Fake::new();
    let mut c = ready(Bus::I2c1, fake.clone());
    fake.0.borrow_mut().empty_rx = true;
    assert_eq!(
        c.read_register(0x38, Register::Revision).unwrap_err().kind,
        Kind::EmptyReceive
    );
}
#[test]
fn every_partial_initialization_or_transfer_write_failure_is_sticky() {
    for fail_at in 1..=3 {
        let fake = Fake::new();
        fake.0.borrow_mut().fail_write = Some(fail_at);
        let mut c = Controller::new(Bus::I2c1, fake.clone());
        assert!(
            c.initialize(pins_ready().validate(Bus::I2c1).unwrap())
                .is_err()
        );
        assert!(c.poisoned());
        assert_eq!(c.inspect().unwrap_err().kind, Kind::Poisoned);
    }
    for fail_at in 4..=9 {
        let fake = Fake::new();
        let mut c = ready(Bus::I2c1, fake.clone());
        fake.0.borrow_mut().fail_write = Some(fail_at);
        assert!(c.read_register(0x38, Register::Revision).is_err());
        assert!(c.poisoned());
    }
}
#[test]
fn dropping_poisoned_software_does_not_claim_or_perform_device_stop() {
    let fake = Fake::new();
    let mut c = ready(Bus::I2c1, fake.clone());
    fake.0.borrow_mut().completion = None;
    assert!(c.read_register(0x38, Register::Revision).is_err());
    let count = fake.0.borrow().writes.len();
    drop(c);
    assert_eq!(fake.0.borrow().writes.len(), count);
}
#[test]
fn raw_sn012776_revision_and_power_are_observations_without_magic_identity() {
    for value in [0, 0x30, 0x32, 0xff] {
        let fake = Fake::new();
        fake.0.borrow_mut().values[2] = value;
        fake.0.borrow_mut().values[3] = 0;
        let mut c = ready(Bus::I2c1, fake);
        let codec = probe::codec(&mut c, 0x38).unwrap();
        assert_eq!(codec.revision_and_pg, value);
        assert!(!codec.software_shutdown_observed());
    }
}
#[test]
fn register_write_is_start_address_offset_then_value_with_stop() {
    let fake = Fake::new();
    let mut c = ready(Bus::I2c3, fake.clone());
    c.write_byte(0x3c, 0x1d, 0x83).unwrap();
    assert_eq!(fake.tx(), [0x100 | (0x3c << 1), 0x1d, 0x200 | 0x83]);
    assert!(!c.poisoned());
    assert_eq!(c.read_byte(0x3c, 2).unwrap(), 0x1a);
    assert!(c.write_byte(0x38, 0x1d, 0).is_err());
}
#[test]
fn a_nacked_write_poisons_the_bus() {
    let fake = Fake::new();
    let mut c = ready(Bus::I2c1, fake.clone());
    fake.0.borrow_mut().completion = Some(i2c::ENDED | (1 << 21));
    assert_eq!(c.write_byte(0x38, 1, 1).unwrap_err().kind, Kind::Nack);
    assert!(c.poisoned());
}

#[test]
fn sixteen_bit_registers_send_the_high_byte_first() {
    let fake = Fake::new();
    fake.0.borrow_mut().wide = true;
    fake.0.borrow_mut().wide_values = std::vec![(0x73fe, 0xa1)];
    let mut c = ready(Bus::I2c3, fake.clone());
    let a = (jack::ADDRESS as u32) << 1;
    assert_eq!(c.read_byte16(jack::ADDRESS, 0x73fe).unwrap(), 0xa1);
    assert_eq!(fake.tx(), [0x100 | a, 0x73, 0xfe, 0x101 | a, 0x601]);
    fake.0.borrow_mut().writes.clear();
    c.write_byte16(jack::ADDRESS, 0x1234, 0x56).unwrap();
    assert_eq!(fake.tx(), [0x100 | a, 0x12, 0x34, 0x200 | 0x56]);
    assert!(!c.poisoned());
}
#[test]
fn only_i2c3_reaches_the_headphone_codec() {
    assert!(Bus::I2c3.admits(jack::ADDRESS) && !Bus::I2c1.admits(jack::ADDRESS));
    let fake = Fake::new();
    let mut c = ready(Bus::I2c1, fake.clone());
    assert_eq!(c.read_byte16(jack::ADDRESS, 0).unwrap_err().kind, Kind::Address);
    assert!(fake.tx().is_empty());
}
#[test]
fn cs42l84_is_identified_by_its_packed_device_id_and_revision() {
    assert_eq!(jack::device_id([0x42, 0xa8, 0x40]), jack::CHIP_ID);
    let fake = Fake::new();
    fake.0.borrow_mut().wide = true;
    fake.0.borrow_mut().wide_values = std::vec![(0, 0x42), (1, 0xa8), (2, 0x4b), (0x73fe, 0xa1)];
    let mut c = ready(Bus::I2c3, fake.clone());
    assert_eq!(jack::identify(&mut c), Ok(jack::Identity { devid: 0x42a84, revision: 0xa1 }));
    let a = (jack::ADDRESS as u32) << 1;
    let writes: Vec<_> = fake.tx().chunks(5).map(|w| w[0] == 0x100 | a && w[3] == 0x101 | a).collect();
    assert_eq!(writes, [true; 4]);
    let fake = Fake::new();
    fake.0.borrow_mut().wide = true;
    fake.0.borrow_mut().wide_values = std::vec![(0, 0x42), (1, 0xa5), (2, 0x40)];
    let mut c = ready(Bus::I2c3, fake);
    assert_eq!(jack::identify(&mut c), Err(jack::Error::WrongChip(0x42a54)));
}
#[test]
fn tip_state_decodes_like_linux() {
    assert_eq!(jack::tip(0b1100), Some(true));
    assert_eq!(jack::tip(0b0000), Some(false));
    assert_eq!(jack::tip(0b0100), None);
    assert_eq!(jack::tip(0b1111), Some(true));
    let fake = Fake::new();
    fake.0.borrow_mut().wide = true;
    fake.0.borrow_mut().wide_values = std::vec![(0x1288, 0x0c), (0x1283, 0x9b), (0x1473, 0xc0), (0x1802, 0x10)];
    let mut c = ready(Bus::I2c3, fake.clone());
    assert_eq!(jack::observe(&mut c), Ok([0x0c, 0x9b, 0xc0, 0x10]));
    assert!(fake.tx().chunks(5).all(|w| w.len() == 5 && w[4] == 0x601));
}
#[test]
fn reset_release_matches_linux_direction_output() {
    // Input with a peripheral function and input enable: becomes GPIO out, high.
    let raw = 0x0003_0000 | 0x60 | 1 << 9 | 7 << 1 | 1 << 7;
    let out = jack::released(raw);
    assert_eq!(out, 0x0003_0000 | 1 << 7 | 1 << 1 | 1);
    assert!(jack::reset_released(out) && !jack::reset_released(raw));
    assert!(!jack::reset_released(jack::released(raw) & !1));
}
#[test]
fn tip_sense_setup_disconnects_bias_first_and_touches_only_tip_fields() {
    let fake = Fake::new();
    fake.0.borrow_mut().wide = true;
    fake.0.borrow_mut().wide_values = std::vec![(0x1477, 0x00), (0x1473, 0x00), (0x1283, 0x40), (0x1802, 0x01), (0x1288, 0x0c)];
    let mut c = ready(Bus::I2c3, fake.clone());
    assert!(jack::setup_tip_sense(&mut c).is_ok());
    let a = (jack::ADDRESS as u32) << 1;
    let writes: Vec<(u32, u32, u32)> = fake
        .0
        .borrow()
        .writes
        .iter()
        .filter(|(o, _)| *o == i2c::TX)
        .map(|(_, v)| *v)
        .collect::<Vec<_>>()
        .split(|v| *v == (0x100 | a))
        .filter(|w| w.len() == 3 && w[2] & 0x200 != 0)
        .map(|w| (w[0], w[1], w[2] & 0xff))
        .collect();
    assert_eq!(
        writes,
        [(0x18, 0x12, 0xf3), (0x14, 0x77, 0x02), (0x14, 0x73, 0xc0), (0x12, 0x83, 0x40 | 0x80 | 0x08 | 0x03), (0x18, 0x02, 0x09)]
    );
}

/// The kernel's hardware capsule states the clocks this driver runs the buses at, and `from_bootstrap`
/// refuses one that differs: a change on one side alone leaves the speakers off (hallow, e4045c80e).
#[test]
fn the_kernel_capsule_states_these_bus_clocks() {
    let kernel = include_str!("../../../kernel/src/platform/aarch64/audio.rs");
    for (name, hz) in [("ref-clock-hz", crate::REF_CLOCK_HZ), ("bus-clock-hz", crate::BUS_CLOCK_HZ)] {
        assert!(kernel.contains(&std::format!("\\n{name} {hz}\\n")), "kernel capsule {name} is not {hz}");
    }
}
