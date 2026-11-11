//! Real Engine over CPU fixtures only; no synthetic value is hardware evidence.
use super::*;
struct DModel {
    base: BarsModel,
    params: [u32; 4],
    reads: Vec<DartRegister>,
    guards: usize,
    fail: Option<usize>,
    late: Option<(usize, u64)>,
    drift: Option<(usize, usize)>,
    guard_bad: Option<(usize, usize)>,
    guard_cost: u64,
    change_params: bool,
    override_word: Option<(DartRegister, u32)>,
    group_calls: usize,
    group_fail: Option<usize>,
}
impl DModel {
    fn new() -> Self {
        let mut base = BarsModel::new();
        base.masks = [0xffff0004, 0xff000004];
        base.headers[0].words[9] = 0x00010001;
        base.chip_raw = 0x10074387;
        Self {
            base,
            params: [
                14 << 24,
                (2 << 16) | (4 << 20),
                (42 << 24) | (32 << 16) | 0x0200,
                (8 << 16) | 256,
            ],
            reads: Vec::new(),
            guards: 0,
            fail: None,
            late: None,
            drift: None,
            guard_bad: None,
            guard_cost: 1,
            change_params: false,
            override_word: None,
            group_calls: 0,
            group_fail: None,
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
    fn stores(&self) -> usize {
        self.base.stores
            + self.base.config_stores
            + self
                .base
                .core
                .events
                .iter()
                .filter(|(_, e)| matches!(e, super::super::Event::Write(_)))
                .count()
    }
}
impl Hardware for DModel {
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
impl ReadHost for DModel {
    fn port32(&mut self, o: u16) -> Result<u32, apple::Error> {
        self.base.port32(o)
    }
    fn config32(&mut self, b: u16, o: u16) -> Result<u32, apple::Error> {
        self.base.config32(b, o)
    }
}
impl BarHardware for DModel {
    fn size_word(&mut self, w: BarWord, d: u64, c: &mut ClockGuard) -> Result<WordSize, Fault> {
        self.base.size_word(w, d, c)
    }
}
impl RegisterHardware for DModel {
    fn configure(&mut self, a: ConfigAction, d: u64, c: &mut ClockGuard) -> Result<(), Fault> {
        self.base.configure(a, d, c)
    }
    fn chip_id(&mut self, d: u64, c: &mut ClockGuard) -> Result<u32, Fault> {
        self.base.chip_id(d, c)
    }
}

impl DartHardware for DModel {
    fn dart_group(&mut self, _: u64, _: &mut ClockGuard) -> Result<(BarSnapshot, u32), Fault> {
        self.group_calls += 1;
        if self.group_fail == Some(self.group_calls) {
            return Err(Fault::Transport);
        }
        self.base.core.now += 1;
        Ok((
            BarSnapshot {
                root: self.base.headers[0],
                wifi: self.base.headers[1],
                bluetooth: self.base.headers[2],
                msi_config: self.base.core.words[Register::MsiConfig as usize],
                routes: self.base.core.routes,
            },
            self.base.selector,
        ))
    }

    fn dart_power(&mut self, _: u64) -> Result<DartPower, Fault> {
        self.guards += 1;
        self.base.core.now += self.guard_cost;
        let mut p = DartPower {
            raw: 255,
            measured_ns: self.base.core.now,
            uncertain: false,
        };
        if let Some((at, kind)) = self.guard_bad {
            if at == self.guards {
                match kind {
                    0 => p.raw = 0,
                    1 => p.uncertain = true,
                    2 => p.measured_ns = 0,
                    3 => return Err(Fault::Transport),
                    _ => unreachable!(),
                }
            }
        }
        Ok(p)
    }
    fn dart_read(&mut self, r: DartRegister, _: u64, _: &mut ClockGuard) -> Sample<u32> {
        self.reads.push(r);
        let at = self.reads.len();
        self.base.core.now += 1;
        if self.fail == Some(at) {
            return Sample::failed(Fault::Transport);
        }
        let value = if r.area() == DartArea::Dart && r.offset() < 16 {
            let mut v = self.params[r.offset() as usize / 4];
            if self.change_params && at > 4 {
                v ^= 1;
            }
            v
        } else if r.area() == DartArea::Port && (0x828..=0x924).contains(&r.offset()) {
            self.base.core.routes[(r.offset() as usize - 0x828) / 4]
        } else {
            0
        };
        let value = if let Some((register, raw)) = self.override_word {
            if register == r { raw } else { value }
        } else {
            value
        };
        if let Some((when, kind)) = self.drift {
            if when == at {
                match kind {
                    0 => self.base.headers[2].words[4] ^= 0x1000,
                    1 => self.base.core.routes[8] ^= 1,
                    2 => self.base.headers[1].words[1] |= 4,
                    3 => self.base.selector ^= 0x1000,
                    4 => {
                        self.base.core.words[Register::LinkStatus as usize] = 0;
                        self.base.core.link = u64::MAX
                    }
                    _ => unreachable!(),
                }
            }
        }
        if let Some((when, now)) = self.late {
            if when == at {
                self.base.core.now = now;
            }
        }
        Sample {
            raw: Some(value),
            outcome: Ok(()),
        }
    }
}
#[test]
fn exact_maximum_plan_frame_and_no_new_store() {
    let mut e = DModel::identified();
    let stores = e.hardware.stores();
    let g = e.observe_dart(MAX_RUN_NS).unwrap();
    assert_eq!(g.sids, 256);
    let c = e.dart_capture().unwrap();
    assert_eq!(c.words.len(), MAX_DART_READS);
    assert_eq!(c.guards, 1229);
    assert_eq!(e.hardware.stores(), stores);
    let frame = c.encode().unwrap();
    assert_eq!(frame.len(), MAX_DART_FRAME);
    let c = DartCapture::decode(&frame).unwrap();
    assert_eq!(c.qualified_data(), Ok(g));
    assert!(DiscoveryCapture::decode(&frame).is_err());
    assert_eq!(&dart_saved_ack(&frame).unwrap()[..8], b"AWDOSAVE");
    for end in 0..frame.len() {
        assert!(DartCapture::decode(&frame[..end]).is_err());
    }
}
#[test]
fn each_sid_count_uses_exact_enable_and_tcr_ttbr_bounds() {
    for sids in [1, 31, 32, 33, 64, 255, 256] {
        let mut e = DModel::identified();
        e.hardware.params[3] = sids;
        e.observe_dart(MAX_RUN_NS).unwrap();
        let c = e.dart_capture().unwrap();
        assert!(c.qualified_data().is_ok());
        assert_eq!(
            c.words
                .iter()
                .filter(|w| w.register.area() == DartArea::Dart
                    && (0x1000..0x1400).contains(&w.register.offset()))
                .count(),
            sids as usize
        );
        assert_eq!(
            c.words
                .iter()
                .filter(|w| w.register.area() == DartArea::Dart
                    && (0x1400..0x1800).contains(&w.register.offset()))
                .count(),
            sids as usize
        );
    }
}
#[test]
fn every_load_failure_stops_once_and_preserves_existing_raw() {
    for at in 1..=MAX_DART_READS {
        let mut e = DModel::identified();
        let stores = e.hardware.stores();
        e.hardware.fail = Some(at);
        assert_eq!(
            e.observe_dart(MAX_RUN_NS).unwrap_err().fault,
            Fault::Transport
        );
        let c = e.dart_capture().unwrap();
        assert_eq!(c.words.len(), at - 1);
        assert!(!c.complete);
        assert!(e.retained());
        assert_eq!(e.hardware.reads.len(), at);
        assert_eq!(e.hardware.stores(), stores);
        assert!(e.observe_dart(MAX_RUN_NS).is_err());
        assert_eq!(e.hardware.reads.len(), at);
    }
}
#[test]
fn post_load_deadline_regression_and_changed_group_keep_diagnostic_value() {
    for at in [1, 4, MAX_DART_READS] {
        for now in [0, MAX_RUN_NS] {
            let mut e = DModel::identified();
            e.hardware.late = Some((at, now));
            assert!(e.observe_dart(MAX_RUN_NS).is_err());
            let c = e.dart_capture().unwrap();
            assert_eq!(c.words.len(), at);
            assert!(!c.complete);
            assert_eq!(e.hardware.reads.len(), at);
        }
    }
    for kind in 0..5 {
        let mut e = DModel::identified();
        let stores = e.hardware.stores();
        e.hardware.drift = Some((3, kind));
        assert!(e.observe_dart(MAX_RUN_NS).is_err());
        assert_eq!(e.dart_capture().unwrap().words.len(), 3);
        assert_eq!(e.hardware.stores(), stores);
    }
}
#[test]
fn fresh_private_power_required_pre_post_and_at_final_guard() {
    for at in [1, 2, 1229] {
        for kind in 0..4 {
            let mut e = DModel::identified();
            let stores = e.hardware.stores();
            e.hardware.guard_bad = Some((at, kind));
            assert!(e.observe_dart(MAX_RUN_NS).is_err());
            assert!(!e.dart_capture().unwrap().complete);
            assert_eq!(e.hardware.guards, at);
            assert_eq!(e.hardware.stores(), stores);
        }
    }
}
#[test]
fn version_or_geometry_failure_keeps_four_parameters_without_bank_read() {
    for (index, value) in [
        (0, u32::MAX),
        (0, 12 << 24),
        (2, (42 << 24) | (32 << 16) | 0x202),
        (2, (42 << 24) | (32 << 16) | 0x204),
        (3, 0),
        (3, 257),
    ] {
        let mut e = DModel::identified();
        e.hardware.params[index] = value;
        assert_eq!(
            e.observe_dart(MAX_RUN_NS).unwrap_err().fault,
            Fault::Unsupported
        );
        assert_eq!(e.hardware.reads.len(), 4);
        assert_eq!(e.dart_capture().unwrap().words.len(), 4);
    }
}
#[test]
fn slow_maximum_guards_cannot_rebase_original_budget() {
    let mut e = DModel::identified();
    e.hardware.guard_cost = 2_000_000;
    assert_eq!(
        e.observe_dart(MAX_RUN_NS).unwrap_err().fault,
        Fault::Deadline
    );
    assert!(e.hardware.reads.len() < MAX_DART_READS);
    let count = e.hardware.reads.len();
    assert!(e.observe_dart(2 * MAX_RUN_NS).is_err());
    assert_eq!(e.hardware.reads.len(), count);
    let mut e = DModel::identified();
    assert_eq!(
        e.observe_dart(MAX_RUN_NS + 1).unwrap_err().fault,
        Fault::Deadline
    );
    assert!(e.hardware.reads.is_empty());
}
#[test]
fn private_phase_and_sticky_history_cannot_be_bypassed() {
    let mut e = Engine::new(DModel::new());
    assert_eq!(e.observe_dart(MAX_RUN_NS).unwrap_err().fault, Fault::Reused);
    assert!(e.hardware.reads.is_empty());
    let mut e = DModel::identified();
    e.hardware.base.core.now = 0;
    assert_eq!(e.observe_dart(MAX_RUN_NS).unwrap_err().fault, Fault::Clock);
    assert!(e.hardware.reads.is_empty());
    assert!(e.retained());
    let mut e = DModel::identified();
    e.hardware.change_params = true;
    assert_eq!(
        e.observe_dart(MAX_RUN_NS).unwrap_err().fault,
        Fault::Readback
    );
    assert!(!e.dart_capture().unwrap().complete);
}

#[test]
fn observed_busy_fault_or_changed_raw_route_stops_without_acknowledgement() {
    for (area, offset, value) in [
        (DartArea::Dart, 0x80, 0x80000000),
        (DartArea::Dart, 0x100, 0x80000000),
        (DartArea::Port, 0x124, 1),
        (DartArea::Port, 0x828, 0x80000100),
    ] {
        let mut e = DModel::identified();
        let stores = e.hardware.stores();
        let register = DartRegister::new(area, offset).unwrap();
        e.hardware.override_word = Some((register, value));
        assert!(e.observe_dart(MAX_RUN_NS).is_err());
        let c = e.dart_capture().unwrap();
        assert_eq!(c.words.last().unwrap().value, value);
        assert_eq!(c.words.last().unwrap().register, register);
        assert!(!c.complete);
        assert_eq!(e.hardware.stores(), stores);
    }
}
#[test]
fn inherited_context_bits_are_observed_without_a_dma_or_stop_claim() {
    for (offset, value) in [(0xc00, 3), (0x1000, 7), (0x1400, 0x12340001)] {
        let mut e = DModel::identified();
        let stores = e.hardware.stores();
        let register = DartRegister::new(DartArea::Dart, offset).unwrap();
        e.hardware.override_word = Some((register, value));
        e.observe_dart(MAX_RUN_NS).unwrap();
        let c = e.dart_capture().unwrap();
        assert!(
            c.words
                .iter()
                .any(|w| w.register == register && w.value == value)
        );
        assert_eq!(e.hardware.stores(), stores);
        assert!(e.retained());
    }
}

#[test]
fn pre_post_final_group_transport_loss_withholds_complete_and_stops() {
    for at in [1, 2, 1229] {
        let mut e = DModel::identified();
        let stores = e.hardware.stores();
        e.hardware.group_fail = Some(at);
        assert_eq!(
            e.observe_dart(MAX_RUN_NS).unwrap_err().fault,
            Fault::Transport
        );
        let c = e.dart_capture().unwrap();
        assert!(!c.complete);
        assert_eq!(e.hardware.group_calls, at);
        assert_eq!(e.hardware.stores(), stores);
        assert_eq!(
            c.words.len(),
            if at == 1 {
                0
            } else if at == 2 {
                1
            } else {
                MAX_DART_READS
            }
        );
    }
}
#[test]
fn awdo_consistency_rejects_mutated_controls_records_time_and_header() {
    let mut e = DModel::identified();
    e.observe_dart(MAX_RUN_NS).unwrap();
    let capture = e.dart_capture().unwrap().clone();
    let frame = capture.encode().unwrap();
    for at in [0usize, 4, 6, 8, 12, 16, 18, 28, 68, 76, frame.len() - 1] {
        let mut b = frame.clone();
        b[at] ^= 0x80;
        let end = b.len() - 4;
        if at < end {
            let crc = snapshot_crc32(&b[..end]);
            b[end..].copy_from_slice(&crc.to_le_bytes());
        }
        assert!(DartCapture::decode(&b).is_err());
    }
    for kind in 0..10 {
        let mut c = capture.clone();
        match kind {
            0 => c.guards += 1,
            1 => c.words.swap(0, 1),
            2 => c.selector ^= 0x1000,
            3 => c.last_power.as_mut().unwrap().uncertain = true,
            4 => c.last_power.as_mut().unwrap().measured_ns = 0,
            5 => c.after.as_mut().unwrap().bluetooth.words[1] |= 4,
            6 => {
                c.words
                    .iter_mut()
                    .find(|w| w.register.area() == DartArea::Port && w.register.offset() == 0x124)
                    .unwrap()
                    .value = 1
            }
            7 => {
                c.words.pop();
            }
            8 => c.words[7].sampled_ns = c.deadline,
            9 => c.complete = false,
            _ => unreachable!(),
        };
        let decoded = DartCapture::decode(&c.encode().unwrap()).unwrap();
        assert!(decoded.qualified_data().is_err());
        assert_eq!(decoded.words.len(), c.words.len());
    }
}
