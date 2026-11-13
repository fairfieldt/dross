//! Production Engine/selector/frame over RAM only, never hardware provenance.
use super::*;
const ROM: u32 = 0x18ef0000;
const GCI_BASE: u32 = 0x18824000; // Deliberately synthetic descriptor data.
fn rom() -> Vec<u32> {
    alloc::vec![
        0x4bf80001,
        0x47080201,
        0x18000005,
        0x18100085,
        0x4bf84001,
        0x09000201,
        GCI_BASE | 0x15,
        0x4bf82701,
        0x2d000201,
        0x18830005,
        0x0f
    ]
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    SelectRead,
    SelectFence,
    SelectStore(u32),
    Word(u32, u16),
    Half(u32, u16),
}
struct Model {
    base: BarsModel,
    rom: Vec<u32>,
    otp: Vec<u16>,
    events: Vec<Event>,
    fail: Option<usize>,
    late: Option<(usize, u64)>,
    drift: Option<(usize, usize)>,
    pointer_after: u32,
    bad_selector: Option<usize>,
    selector_stores: usize,
}
impl Model {
    fn new() -> Self {
        let mut base = BarsModel::new();
        base.masks = [0xffff0004, 0xff000004];
        base.headers[0].words[9] = 0x00010001;
        base.chip_raw = 0x10074387;
        Self {
            base,
            rom: rom(),
            otp: alloc::vec![0;OTP_WORDS],
            events: Vec::new(),
            fail: None,
            late: None,
            drift: None,
            pointer_after: ROM,
            bad_selector: None,
            selector_stores: 0,
        }
    }
    fn identified() -> Engine<Self> {
        let mut e = Engine::new(Self::new());
        e.bring_up(MAX_RUN_NS).unwrap();
        e.number_root_bus(MAX_RUN_NS).unwrap();
        e.size_wifi_bars(MAX_RUN_NS).unwrap();
        e.identify_chip(MAX_RUN_NS).unwrap();
        e
    }
    fn guard(&self, page: Option<u32>) -> Result<(), Fault> {
        if self.base.headers.map(|h| h.command()) != [2, 2, 0]
            || self.base.headers[0].words[8..12] != [0xc100c000, 0x0001fff1, 0, 0]
            || self.base.headers[1].raw_bars() != [0xc1000004, 0, 0xc0000004, 0, 0, 0]
        {
            return Err(Fault::Config);
        }
        if self.base.core.words[Register::LinkStatus as usize] & 1 == 0 {
            return Err(Fault::Hardware);
        }
        if page.is_some_and(|p| self.base.selector != p) {
            return Err(Fault::Readback);
        }
        Ok(())
    }
    fn step(&mut self, event: Event) -> Result<(), Fault> {
        self.events.push(event);
        let at = self.events.len();
        self.base.core.now += 1;
        if let Some((index, kind)) = self.drift {
            if index == at {
                match kind {
                    0 => self.base.headers[2].words[4] ^= 0x1000,
                    1 => self.base.core.words[Register::MsiConfig as usize] ^= 0x10,
                    2 => self.base.core.routes[7] ^= 1,
                    3 => self.base.headers[1].words[1] |= 4,
                    4 => {
                        self.base.core.words[Register::LinkStatus as usize] = 0;
                        self.base.core.link = u64::MAX
                    }
                    5 => self.base.headers[0].words[8] ^= 0x100000,
                    6 => self.pointer_after ^= 0x1000,
                    7 => self.base.chip_raw ^= 1 << 20,
                    _ => unreachable!(),
                }
            }
        }
        if let Some((index, now)) = self.late {
            if index == at {
                self.base.core.now = now;
            }
        }
        if self.fail == Some(at) {
            Err(Fault::Transport)
        } else {
            Ok(())
        }
    }
    fn stores(&self) -> Vec<u32> {
        self.events
            .iter()
            .filter_map(|e| {
                if let Event::SelectStore(v) = e {
                    Some(*v)
                } else {
                    None
                }
            })
            .collect()
    }
}
impl Hardware for Model {
    fn now(&mut self) -> u64 {
        self.base.now()
    }
    fn wait_until(&mut self, d: u64) -> Result<(), Fault> {
        self.base.wait_until(d)
    }
    fn read(&mut self, r: Register) -> Result<u32, Fault> {
        self.base.read(r)
    }
    fn route(&mut self, i: usize) -> Result<u32, Fault> {
        self.base.route(i)
    }
    fn write(&mut self, a: Action, d: u64, c: &mut ClockGuard) -> Result<(), Fault> {
        self.base.write(a, d, c)
    }
    fn gpio_state(&mut self, d: u64) -> Result<GpioState, Fault> {
        self.base.gpio_state(d)
    }
    fn radio_state(&mut self, d: u64) -> Result<RadioState, Fault> {
        self.base.radio_state(d)
    }
    fn ensure_pcie_on(&mut self, d: u64) -> Result<(), Fault> {
        self.base.ensure_pcie_on(d)
    }
    fn assert_reset(&mut self, d: u64) -> Result<GpioState, Fault> {
        self.base.assert_reset(d)
    }
    fn ensure_radio_on(&mut self, d: u64) -> Result<RadioState, Fault> {
        self.base.ensure_radio_on(d)
    }
    fn deassert_reset(&mut self, d: u64) -> Result<GpioState, Fault> {
        self.base.deassert_reset(d)
    }
}
impl ReadHost for Model {
    fn port32(&mut self, o: u16) -> Result<u32, apple::Error> {
        self.base.port32(o)
    }
    fn config32(&mut self, b: u16, o: u16) -> Result<u32, apple::Error> {
        self.base.config32(b, o)
    }
}
impl BarHardware for Model {
    fn size_word(&mut self, w: BarWord, d: u64, c: &mut ClockGuard) -> Result<WordSize, Fault> {
        self.base.size_word(w, d, c)
    }
}
impl RegisterHardware for Model {
    fn configure(&mut self, a: ConfigAction, d: u64, c: &mut ClockGuard) -> Result<(), Fault> {
        self.base.configure(a, d, c)
    }
    fn chip_id(&mut self, d: u64, c: &mut ClockGuard) -> Result<u32, Fault> {
        self.base.chip_id(d, c)
    }
}
impl DiscoveryHardware for Model {
    fn select_window(
        &mut self,
        action: WindowSelect,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Result<(), Fault> {
        struct Io<'a>(&'a mut Model);
        impl WindowIo for Io<'_> {
            fn now(&mut self) -> u64 {
                self.0.base.core.now
            }
            fn read(&mut self, _: u64, _: &mut ClockGuard) -> Result<u32, Fault> {
                self.0.guard(None)?;
                self.0.step(Event::SelectRead)?;
                Ok(self.0.base.selector)
            }
            fn prepare_store(&mut self, _: u64, _: &mut ClockGuard) -> Result<(), Fault> {
                self.0.guard(None)?;
                self.0.step(Event::SelectFence)
            }
            fn write(&mut self, value: u32) -> Result<(), Fault> {
                self.0.base.selector = value;
                self.0.selector_stores += 1;
                if self.0.bad_selector == Some(self.0.selector_stores) {
                    self.0.base.selector ^= 0x1000;
                }
                self.0.step(Event::SelectStore(value))
            }
        }
        execute_window(&mut Io(self), action, deadline, clock)
    }
    fn backplane32(
        &mut self,
        page: u32,
        offset: u16,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Sample<u32> {
        if let Err(fault) = self.guard(Some(page)) {
            return Sample::failed(fault);
        }
        let value = match (page, offset) {
            (0x18000000, 0) => self.base.chip_raw,
            (0x18000000, 0xfc) => self.pointer_after,
            (ROM, o) if o % 4 == 0 && o < 4096 => {
                self.rom.get(o as usize / 4).copied().unwrap_or(u32::MAX)
            }
            _ => return Sample::failed(Fault::Hardware),
        };
        let result = self.step(Event::Word(page, offset));
        let time = clock.observe(self.base.core.now, deadline);
        Sample {
            raw: Some(value),
            outcome: time.map(|_| ()).and(result),
        }
    }
    fn backplane16(
        &mut self,
        page: u32,
        offset: u16,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Sample<u16> {
        if let Err(fault) = self.guard(Some(page)) {
            return Sample::failed(fault);
        }
        if page != GCI_BASE + 0x1000 || offset < 0x13c || offset >= 0x41c || offset % 2 != 0 {
            return Sample::failed(Fault::Otp);
        }
        let value = self.otp[(offset as usize - 0x13c) / 2];
        let result = self.step(Event::Half(page, offset));
        let time = clock.observe(self.base.core.now, deadline);
        Sample {
            raw: Some(value),
            outcome: time.map(|_| ()).and(result),
        }
    }
}

#[test]
fn same_engine_receipt_captures_exact_topology_halfwords_restores_and_audits_group() {
    let mut e = Model::identified();
    let proof = e.discover(MAX_RUN_NS).unwrap();
    assert_eq!(e.phase(), Phase::Discovered);
    assert!(e.retained());
    assert_eq!(
        (
            proof.components,
            proof.erom_words,
            proof.gci_base,
            proof.otp_words
        ),
        (3, rom().len(), GCI_BASE, 368)
    );
    assert_eq!(e.hardware.stores(), [ROM, GCI_BASE + 0x1000, 0x18000000]);
    let halves: Vec<_> = e
        .hardware
        .events
        .iter()
        .filter_map(|event| {
            if let Event::Half(p, o) = event {
                Some((*p, *o))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        halves,
        (0..368)
            .map(|i| (GCI_BASE + 0x1000, 0x13c + i * 2))
            .collect::<Vec<_>>()
    );
    let capture = e.discovery_capture().unwrap();
    assert_eq!(capture.erom, rom());
    assert_eq!(capture.otp.len(), 368);
    assert_eq!(capture.selector_after, 0x18000000);
    assert!(capture.qualified_data().is_ok());
    assert_eq!(
        capture.before.unwrap().routes,
        capture.after.unwrap().routes
    );
}
#[test]
fn phase_original_deadline_and_private_chip_receipt_precede_every_discovery_access() {
    let mut e = Engine::new(Model::new());
    assert_eq!(e.discover(MAX_RUN_NS).unwrap_err().fault, Fault::Reused);
    assert!(e.hardware.events.is_empty());
    let mut e = Model::identified();
    assert_eq!(
        e.discover(MAX_RUN_NS + 1).unwrap_err().fault,
        Fault::Deadline
    );
    assert!(e.hardware.events.is_empty());
    assert_eq!(e.discover(MAX_RUN_NS).unwrap_err().fault, Fault::Reused);
    let mut e = Model::identified();
    e.identified = None;
    assert_eq!(e.discover(MAX_RUN_NS).unwrap_err().fault, Fault::Reused);
    assert!(e.hardware.events.is_empty());
    let mut e = Model::identified();
    e.identified.as_mut().unwrap().identity.raw ^= 1 << 16;
    assert_eq!(e.discover(MAX_RUN_NS).unwrap_err().fault, Fault::Chip);
    assert!(e.hardware.events.is_empty());
}
#[test]
fn no_otp_or_restore_is_guessed_from_four_k_missing_or_ambiguous_gci() {
    for kind in 0..4 {
        let mut e = Model::identified();
        match kind {
            0 => e.hardware.rom[6] &= !0x30,
            1 => e.hardware.rom[4] = 0x4bf85501,
            2 => e.hardware.rom[7] = 0x4bf84001,
            3 => {
                e.hardware.rom.pop();
            }
            _ => unreachable!(),
        };
        assert!(e.discover(MAX_RUN_NS).is_err());
        let capture = e.discovery_capture().unwrap();
        assert!(!capture.hardware_complete);
        assert!(capture.otp.is_empty());
        assert!(capture.qualified_data().is_err());
        assert_eq!(e.hardware.stores(), [ROM]);
        if kind != 3 {
            assert!(capture.topology_complete);
            assert_eq!(capture.erom, e.hardware.rom);
        }
    }
}
#[test]
fn every_discovery_io_failure_stops_without_a_late_window_restore_or_retry() {
    let mut reference = Model::identified();
    reference.discover(MAX_RUN_NS).unwrap();
    let events = reference.hardware.events.clone();
    for at in 1..=events.len() {
        let mut e = Model::identified();
        e.hardware.fail = Some(at);
        let fail = e.discover(MAX_RUN_NS).unwrap_err();
        assert_eq!(fail.fault, Fault::Transport);
        assert!(fail.retained);
        assert_eq!(e.hardware.events, &events[..at]);
        let stores = e.hardware.stores();
        assert_eq!(e.discover(MAX_RUN_NS).unwrap_err().fault, Fault::Reused);
        assert_eq!(e.hardware.stores(), stores);
        assert!(e.discovery_capture().unwrap().qualified_data().is_err());
    }
}
#[test]
fn every_late_or_regressed_guard_or_load_keeps_raw_diagnostics_without_authority() {
    let mut reference = Model::identified();
    reference.discover(MAX_RUN_NS).unwrap();
    let events = reference.hardware.events.clone();
    for at in 1..=events.len() {
        for (now, fault) in [(MAX_RUN_NS, Fault::Deadline), (1, Fault::Clock)] {
            let mut e = Model::identified();
            e.hardware.late = Some((at, now));
            assert_eq!(e.discover(MAX_RUN_NS).unwrap_err().fault, fault);
            assert_eq!(e.hardware.events, &events[..at]);
            let capture = e.discovery_capture().unwrap();
            assert!(capture.qualified_data().is_err());
            if matches!(events[at - 1], Event::Half(..)) {
                assert_eq!(
                    capture.otp.len(),
                    events[..at]
                        .iter()
                        .filter(|x| matches!(x, Event::Half(..)))
                        .count()
                );
            }
        }
    }
}
#[test]
fn full_368_word_data_is_not_qualified_when_its_last_read_is_late() {
    let mut reference = Model::identified();
    reference.discover(MAX_RUN_NS).unwrap();
    let at = reference
        .hardware
        .events
        .iter()
        .rposition(|v| matches!(v, Event::Half(..)))
        .unwrap()
        + 1;
    let mut e = Model::identified();
    e.hardware.late = Some((at, MAX_RUN_NS));
    assert_eq!(e.discover(MAX_RUN_NS).unwrap_err().fault, Fault::Deadline);
    let c = e.discovery_capture().unwrap();
    assert_eq!(c.otp.len(), 368);
    assert!(!c.otp_complete);
    assert!(c.qualified_data().is_err());
    assert_eq!(e.hardware.stores(), [ROM, GCI_BASE + 0x1000]);
}
#[test]
fn selector_bad_readback_and_shared_group_or_final_chip_pointer_drift_refuse_proof() {
    for store in 1..=3 {
        let mut e = Model::identified();
        e.hardware.bad_selector = Some(store);
        assert_eq!(e.discover(MAX_RUN_NS).unwrap_err().fault, Fault::Readback);
        assert_eq!(e.hardware.selector_stores, store);
        assert!(e.discovery_capture().unwrap().qualified_data().is_err());
    }
    let mut reference = Model::identified();
    reference.discover(MAX_RUN_NS).unwrap();
    let at = reference
        .hardware
        .events
        .iter()
        .rposition(|v| matches!(v, Event::Half(..)))
        .unwrap()
        + 1;
    for kind in 0..8 {
        let mut e = Model::identified();
        e.hardware.drift = Some((at, kind));
        assert!(e.discover(MAX_RUN_NS).is_err());
        assert!(e.retained());
        assert_eq!(e.discovery_capture().unwrap().otp.len(), 368);
        assert!(e.discovery_capture().unwrap().qualified_data().is_err());
    }
}
#[test]
fn private_frame_roundtrip_has_exact_lengths_group_receipts_and_crc() {
    assert_eq!(snapshot_crc32(b"123456789"), 0xcbf43926);
    let mut e = Model::identified();
    e.discover(MAX_RUN_NS).unwrap();
    let c = e.discovery_capture().unwrap();
    let bytes = c.encode().unwrap();
    assert!(bytes.len() <= MAX_SNAPSHOT_BYTES);
    let decoded = DiscoveryCapture::decode(&bytes).unwrap();
    assert_eq!(decoded.erom, c.erom);
    assert_eq!(decoded.otp, c.otp);
    assert!(decoded.qualified_data().is_ok());
    assert_eq!(decoded.encode().unwrap(), bytes);
    let ack = snapshot_saved_ack(&bytes).unwrap();
    assert_eq!(&ack[12..], &bytes[bytes.len() - 4..]);
    for end in 0..bytes.len() {
        assert!(DiscoveryCapture::decode(&bytes[..end]).is_err());
    }
    for at in 0..bytes.len() {
        let mut bad = bytes.clone();
        bad[at] ^= 1;
        assert!(DiscoveryCapture::decode(&bad).is_err());
    }
}
#[test]
fn exact_partial_snapshot_is_savable_but_never_otp_parse_authority() {
    let mut e = Model::identified();
    e.hardware.rom[6] &= !0x30;
    e.discover(MAX_RUN_NS).unwrap_err();
    let capture = e.discovery_capture().unwrap();
    let frame = capture.encode().unwrap();
    let decoded = DiscoveryCapture::decode(&frame).unwrap();
    assert_eq!(decoded.erom, capture.erom);
    assert!(decoded.topology_complete);
    assert_eq!(decoded.otp.len(), 0);
    assert!(decoded.qualified_data().is_err());
    let mut e = Model::identified();
    e.discover(MAX_RUN_NS).unwrap();
    for count in 0..368 {
        let mut capture = e.discovery_capture().unwrap().clone();
        capture.otp.truncate(count);
        assert!(
            DiscoveryCapture::decode(&capture.encode().unwrap())
                .unwrap()
                .qualified_data()
                .is_err()
        );
    }
    for fault in [
        Fault::Deadline,
        Fault::Clock,
        Fault::Readback,
        Fault::Topology,
        Fault::Otp,
        Fault::Transport,
    ] {
        let mut capture = e.discovery_capture().unwrap().clone();
        capture.fault = Some(fault);
        assert!(
            DiscoveryCapture::decode(&capture.encode().unwrap())
                .unwrap()
                .qualified_data()
                .is_err()
        );
    }
}
