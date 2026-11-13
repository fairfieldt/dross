//! Actual sizing state machine and store boundary over synthetic registers.
use super::*;
use crate::apple::{self, Header, ReadHost};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IoEvent {
    Read(u32),
    Fence,
    Store(u32),
}
struct SizeIo {
    now: u64,
    mask: u32,
    raw: u32,
    events: Vec<IoEvent>,
    at: usize,
    fail: Option<usize>,
    late: Option<(usize, u64)>,
    change_mask: bool,
    bad_restore: bool,
    reads: usize,
}
impl SizeIo {
    fn new(word: BarWord, mask: u32) -> Self {
        Self {
            now: 100,
            mask,
            raw: word.original(),
            events: Vec::new(),
            at: 0,
            fail: None,
            late: None,
            change_mask: false,
            bad_restore: false,
            reads: 0,
        }
    }
    fn step(&mut self) -> Result<(), Fault> {
        self.at += 1;
        self.now += 1;
        if let Some((at, now)) = self.late {
            if self.at == at {
                self.now = now;
            }
        }
        if self.fail == Some(self.at) {
            Err(Fault::Transport)
        } else {
            Ok(())
        }
    }
    fn stores(&self) -> Vec<u32> {
        self.events
            .iter()
            .filter_map(|event| {
                if let IoEvent::Store(value) = event {
                    Some(*value)
                } else {
                    None
                }
            })
            .collect()
    }
}
impl SizingIo for SizeIo {
    fn now(&mut self) -> u64 {
        self.now
    }
    fn read(&mut self, _: u64, _: &mut ClockGuard) -> Result<u32, Fault> {
        self.reads += 1;
        if self.change_mask && self.reads == 3 {
            self.raw ^= 0x1000;
        }
        self.events.push(IoEvent::Read(self.raw));
        self.step()?;
        Ok(self.raw)
    }
    fn prepare_store(&mut self, _: u64, _: &mut ClockGuard) -> Result<(), Fault> {
        self.events.push(IoEvent::Fence);
        self.step()
    }
    fn write(&mut self, value: u32) -> Result<(), Fault> {
        self.events.push(IoEvent::Store(value));
        self.raw = if value == u32::MAX {
            self.mask
        } else {
            value ^ if self.bad_restore { 0x1000 } else { 0 }
        };
        // A failure may follow the physical effect; never model it as proof of
        // nonpublication or permission to issue another store.
        self.step()
    }
}

#[test]
fn size_cycle_matches_per_word_probe_and_exact_restore_with_readback() {
    for (word, mask) in [
        (BarWord::Bar0Low, 0xffff8004),
        (BarWord::Bar0High, u32::MAX),
        (BarWord::Bar2Low, 0xffc00004),
        (BarWord::Bar2High, u32::MAX),
    ] {
        let mut io = SizeIo::new(word, mask);
        let result = execute_size_word(&mut io, word, 1000, &mut ClockGuard::new()).unwrap();
        assert_eq!(
            io.events,
            [
                IoEvent::Read(word.original()),
                IoEvent::Fence,
                IoEvent::Store(u32::MAX),
                IoEvent::Read(mask),
                IoEvent::Read(mask),
                IoEvent::Fence,
                IoEvent::Store(word.original()),
                IoEvent::Read(word.original())
            ]
        );
        assert_eq!(result.original, word.original());
        assert_eq!(result.mask, mask);
        assert_eq!(result.restored, word.original());
        assert_eq!(io.raw, word.original());
    }
}
#[test]
fn original_read_and_final_fence_deadlines_prevent_their_next_store() {
    for stage in [1, 2, 4, 5, 6] {
        for (new_now, expected) in [(1000, Fault::Deadline), (1, Fault::Clock)] {
            let mut io = SizeIo::new(BarWord::Bar0Low, 0xffff8004);
            io.late = Some((stage, new_now));
            let mut clock = ClockGuard::new();
            assert_eq!(
                execute_size_word(&mut io, BarWord::Bar0Low, 1000, &mut clock),
                Err(expected)
            );
            assert_eq!(io.stores().len(), if stage < 3 { 0 } else { 1 });
            assert_eq!(clock.observe(150, 2000), Err(expected));
        }
    }
}
#[test]
fn late_effective_store_or_readback_never_causes_a_late_restore() {
    for stage in [3, 7, 8] {
        let mut io = SizeIo::new(BarWord::Bar0Low, 0xffff8004);
        io.late = Some((stage, 1000));
        assert_eq!(
            execute_size_word(&mut io, BarWord::Bar0Low, 1000, &mut ClockGuard::new()),
            Err(Fault::Deadline)
        );
        assert_eq!(io.stores().len(), if stage == 3 { 1 } else { 2 });
    }
}
#[test]
fn every_injected_size_io_failure_stops_at_that_operation_without_cleanup() {
    for stage in 1..=8 {
        let mut io = SizeIo::new(BarWord::Bar0Low, 0xffff8004);
        io.fail = Some(stage);
        assert_eq!(
            execute_size_word(&mut io, BarWord::Bar0Low, 1000, &mut ClockGuard::new()),
            Err(Fault::Transport)
        );
        assert_eq!(io.at, stage);
        assert_eq!(
            io.stores().len(),
            match stage {
                1 | 2 => 0,
                3..=6 => 1,
                _ => 2,
            }
        );
    }
}
#[test]
fn changed_original_mask_or_restore_never_becomes_a_size_proof() {
    let mut io = SizeIo::new(BarWord::Bar0Low, 0xffff8004);
    io.raw = 0x10004;
    assert_eq!(
        execute_size_word(&mut io, BarWord::Bar0Low, 1000, &mut ClockGuard::new()),
        Err(Fault::Bar)
    );
    assert!(io.stores().is_empty());
    let mut io = SizeIo::new(BarWord::Bar0Low, 0xffff8004);
    io.change_mask = true;
    assert_eq!(
        execute_size_word(&mut io, BarWord::Bar0Low, 1000, &mut ClockGuard::new()),
        Err(Fault::Readback)
    );
    assert_eq!(io.stores(), [u32::MAX]);
    let mut io = SizeIo::new(BarWord::Bar0Low, 0xffff8004);
    io.bad_restore = true;
    assert_eq!(
        execute_size_word(&mut io, BarWord::Bar0Low, 1000, &mut ClockGuard::new()),
        Err(Fault::Readback)
    );
    assert_eq!(io.stores(), [u32::MAX, 4]);
    let mut io = SizeIo::new(BarWord::Bar0Low, u32::MAX);
    assert_eq!(
        execute_size_word(&mut io, BarWord::Bar0Low, 1000, &mut ClockGuard::new()),
        Err(Fault::Bar)
    );
    assert_eq!(io.stores(), [u32::MAX]);
}
fn sized(word: BarWord, mask: u32, time: u64) -> WordSize {
    WordSize {
        word,
        original: word.original(),
        mask,
        restored: word.original(),
        started_ns: time,
        finished_ns: time + 1,
    }
}
#[test]
fn canonical_64bit_masks_decode_without_overflow_or_assumed_bar_sizes() {
    for bit in 4..64 {
        let size = 1u64 << bit;
        let mask = !(size - 1);
        let low = sized(BarWord::Bar0Low, mask as u32 | 4, 1);
        let high = sized(BarWord::Bar0High, (mask >> 32) as u32, 3);
        assert_eq!(BarSize::from_words(low, high).unwrap().bytes, size);
    }
    for (low, high) in [
        (4, 0),
        (0xffff8004, 0xfffffffd),
        (0xffff8006, u32::MAX),
        (0xffff8005, u32::MAX),
    ] {
        assert_eq!(
            BarSize::from_words(
                sized(BarWord::Bar0Low, low, 1),
                sized(BarWord::Bar0High, high, 3)
            ),
            Err(Fault::Bar)
        );
    }
    assert_eq!(
        BarSize::from_words(
            sized(BarWord::Bar0Low, 0xffff8004, 1),
            sized(BarWord::Bar2High, u32::MAX, 3)
        ),
        Err(Fault::Bar)
    );
    assert_eq!(
        BarSize::from_words(
            sized(BarWord::Bar0Low, 0xffff8004, 3),
            sized(BarWord::Bar0High, u32::MAX, 1)
        ),
        Err(Fault::Bar)
    );
}

struct BarsModel {
    core: Model,
    headers: [Header; 3],
    cycles: Vec<WordSize>,
    stores: usize,
    fail: Option<(usize, usize)>,
    mutate: Option<usize>,
    late: Option<u64>,
    config_reads: usize,
    masks: [u32; 2],
    selector: u32,
    actions: Vec<ConfigAction>,
    config_stores: usize,
    config_fail: Option<(usize, usize)>,
    config_late: Option<(usize, usize, u64)>,
    config_mutate: Option<(usize, usize)>,
    chip_reads: usize,
    chip_raw: u32,
    chip_mutate: Option<usize>,
}
impl BarsModel {
    fn new() -> Self {
        let mut headers = [Header { words: [0; 16] }; 3];
        for (index, id) in [0x100c106b, 0x443314e4, 0x5f7114e4].into_iter().enumerate() {
            headers[index].words[0] = id;
            headers[index].words[1] = 0x100000;
            headers[index].words[2] = if index == 0 { 0x06040001 } else { 0x02800007 };
            headers[index].words[3] = if index == 0 { 0x10000 } else { 0x800000 };
            if index != 0 {
                headers[index].words[4] = 4;
                headers[index].words[6] = 4;
            }
        }
        let mut core = Model::new();
        core.routes[7] = 0x1234;
        Self {
            core,
            headers,
            cycles: Vec::new(),
            stores: 0,
            fail: None,
            mutate: None,
            late: None,
            config_reads: 0,
            masks: [0xffff8004, 0xffc00004],
            selector: 0,
            actions: Vec::new(),
            config_stores: 0,
            config_fail: None,
            config_late: None,
            config_mutate: None,
            chip_reads: 0,
            chip_raw: 0x10774387,
            chip_mutate: None,
        }
    }
    fn numbered() -> Engine<Self> {
        let mut e = Engine::new(Self::new());
        e.bring_up(MAX_RUN_NS).unwrap();
        e.number_root_bus(MAX_RUN_NS).unwrap();
        e
    }
}
impl Hardware for BarsModel {
    fn now(&mut self) -> u64 {
        self.core.now()
    }
    fn wait_until(&mut self, deadline: u64) -> Result<(), Fault> {
        self.core.wait_until(deadline)
    }
    fn read(&mut self, register: Register) -> Result<u32, Fault> {
        if register == Register::RootBusNumbers {
            Ok(self.headers[0].words[6])
        } else {
            self.core.read(register)
        }
    }
    fn route(&mut self, index: usize) -> Result<u32, Fault> {
        self.core.route(index)
    }
    fn write(
        &mut self,
        action: Action,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Result<(), Fault> {
        if !matches!(action, Action::NumberRootBus { .. }) {
            return self.core.write(action, deadline, clock);
        }
        let mut io = ActionModel::new(self.headers[0].words[6]);
        io.now = self.core.now;
        let result = execute_action(&mut io, action, deadline, clock);
        self.core.now = io.now;
        self.headers[0].words[6] = io.word;
        result.map(|_| ())
    }
    fn gpio_state(&mut self, deadline: u64) -> Result<GpioState, Fault> {
        self.core.gpio_state(deadline)
    }
    fn radio_state(&mut self, deadline: u64) -> Result<RadioState, Fault> {
        self.core.radio_state(deadline)
    }
    fn ensure_pcie_on(&mut self, deadline: u64) -> Result<(), Fault> {
        self.core.ensure_pcie_on(deadline)
    }
    fn assert_reset(&mut self, deadline: u64) -> Result<GpioState, Fault> {
        self.core.assert_reset(deadline)
    }
    fn ensure_radio_on(&mut self, deadline: u64) -> Result<RadioState, Fault> {
        self.core.ensure_radio_on(deadline)
    }
    fn deassert_reset(&mut self, deadline: u64) -> Result<GpioState, Fault> {
        self.core.deassert_reset(deadline)
    }
}
impl ReadHost for BarsModel {
    fn port32(&mut self, offset: u16) -> Result<u32, apple::Error> {
        let r = match offset {
            apple::APPCLK => Register::AppClock,
            apple::STATUS => Register::Status,
            apple::RESET => Register::Reset,
            apple::LINKSTS => Register::LinkStatus,
            _ => return Err(apple::Error::Scope),
        };
        self.read(r).map_err(|_| apple::Error::Read)
    }
    fn config32(&mut self, bdf: u16, offset: u16) -> Result<u32, apple::Error> {
        let index = match bdf {
            apple::ROOT_BDF => 0,
            apple::WIFI_BDF => 1,
            apple::BT_BDF => 2,
            _ => return Err(apple::Error::Scope),
        };
        apple::config_offset(offset)?;
        self.config_reads += 1;
        if let Some(now) = self.late {
            self.core.now = now;
        }
        if bdf == apple::WIFI_BDF && offset == 0x80 {
            return Ok(self.selector);
        }
        self.headers[index]
            .words
            .get(offset as usize / 4)
            .copied()
            .ok_or(apple::Error::Scope)
    }
}
impl BarHardware for BarsModel {
    fn size_word(
        &mut self,
        word: BarWord,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Result<WordSize, Fault> {
        if self.headers.iter().any(|h| h.command() != 0) {
            return Err(Fault::Bar);
        }
        let mask = match word {
            BarWord::Bar0Low => self.masks[0],
            BarWord::Bar2Low => self.masks[1],
            _ => u32::MAX,
        };
        let mut io = SizeIo::new(word, mask);
        io.now = self.core.now;
        if let Some((cycle, at)) = self.fail {
            if cycle == self.cycles.len() {
                io.fail = Some(at);
            }
        }
        let result = execute_size_word(&mut io, word, deadline, clock);
        self.core.now = io.now;
        self.stores += io.stores().len();
        self.headers[1].words[word.offset() as usize / 4] = io.raw;
        if let Ok(proof) = result {
            self.cycles.push(proof)
        }
        if self.cycles.len() == 4 {
            match self.mutate {
                Some(0) => self.headers[0].words[1] ^= 1,
                Some(1) => self.headers[2].words[4] ^= 0x1000,
                Some(2) => self.headers[1].words[8] ^= 0x1000,
                Some(3) => self.core.words[Register::MsiConfig as usize] ^= 0x10,
                Some(4) => self.core.routes[7] ^= 1,
                Some(5) => {
                    self.core.words[Register::LinkStatus as usize] = 0;
                    self.core.link = u64::MAX;
                }
                Some(6) => self.headers[1].words[1] ^= 1 << 31,
                Some(7) => self.headers[0].words[7] ^= 1 << 31,
                Some(8) => self.headers[0].words[8] ^= 0x100000,
                _ => (),
            }
        }
        result
    }
}

#[path = "discovery_tests.rs"]
mod discovery;
#[path = "registers_tests.rs"]
mod registers;

#[test]
fn actual_numbered_engine_sizes_four_words_and_audits_the_whole_group() {
    let mut e = BarsModel::numbered();
    let before = e.hardware.headers;
    let proof = e.size_wifi_bars(MAX_RUN_NS).unwrap();
    assert_eq!(e.phase(), Phase::Sized);
    assert!(e.retained());
    assert_eq!(proof.sizes.map(|s| s.bytes), [0x8000, 0x400000]);
    assert_eq!(e.hardware.headers, before);
    assert_eq!(e.hardware.stores, 8);
    assert_eq!(proof.words.map(|w| w.word), BarWord::ALL);
    assert_eq!(proof.before.routes, proof.after.routes);
    assert_eq!(proof.before.routes[7], 0x1234);
    let count = e.hardware.config_reads;
    assert_eq!(
        e.size_wifi_bars(MAX_RUN_NS).unwrap_err().fault,
        Fault::Reused
    );
    assert_eq!(e.hardware.config_reads, count);
}
#[test]
fn sizing_requires_real_phase_and_original_deadline_before_any_config_or_store() {
    let mut e = Engine::new(BarsModel::new());
    assert_eq!(
        e.size_wifi_bars(MAX_RUN_NS).unwrap_err().fault,
        Fault::Reused
    );
    assert_eq!(e.hardware.config_reads, 0);
    let mut e = BarsModel::numbered();
    let count = e.hardware.config_reads;
    assert_eq!(
        e.size_wifi_bars(MAX_RUN_NS + 1).unwrap_err().fault,
        Fault::Deadline
    );
    assert_eq!(e.hardware.config_reads, count);
    assert_eq!(e.hardware.stores, 0);
}
#[test]
fn nonzero_decode_or_bme_or_existing_bar_assignment_refuses_before_sizing() {
    for function in 0..3 {
        for command in [1, 2, 4, 0x400] {
            let mut e = BarsModel::numbered();
            e.hardware.headers[function].words[1] |= command;
            assert_eq!(e.size_wifi_bars(MAX_RUN_NS).unwrap_err().fault, Fault::Bar);
            assert_eq!(e.hardware.stores, 0);
        }
    }
    for (word, value) in [(4, 0x10004), (5, 1), (6, 0x10004), (7, 1), (8, 1), (9, 1)] {
        let mut e = BarsModel::numbered();
        e.hardware.headers[1].words[word] = value;
        assert_eq!(e.size_wifi_bars(MAX_RUN_NS).unwrap_err().fault, Fault::Bar);
        assert_eq!(e.hardware.stores, 0);
    }
    let mut e = BarsModel::numbered();
    e.hardware.core.words[Register::MsiConfig as usize] = 1;
    assert_eq!(e.size_wifi_bars(MAX_RUN_NS).unwrap_err().fault, Fault::Bar);
    assert_eq!(e.hardware.stores, 0);
    let mut e = BarsModel::numbered();
    e.hardware.core.routes[63] = 1 << 31;
    assert_eq!(e.size_wifi_bars(MAX_RUN_NS).unwrap_err().fault, Fault::Bar);
    assert_eq!(e.hardware.stores, 0);
}
#[test]
fn wrong_function_root_identity_or_bus_tuple_refuses_before_any_probe() {
    for function in 0..3 {
        for word in [0, 2, 3] {
            let mut e = BarsModel::numbered();
            e.hardware.headers[function].words[word] ^= 0x10000;
            assert!(e.size_wifi_bars(MAX_RUN_NS).is_err());
            assert_eq!(e.hardware.stores, 0);
        }
    }
    let mut e = BarsModel::numbered();
    e.hardware.headers[0].words[6] = 0x20100;
    assert_eq!(e.size_wifi_bars(MAX_RUN_NS).unwrap_err().fault, Fault::Bar);
    assert_eq!(e.hardware.stores, 0);
}
#[test]
fn post_sizing_other_function_bar_window_msi_or_route_change_cannot_publish_proof() {
    for mutation in [0, 1, 2, 3, 4, 5, 8] {
        let mut e = BarsModel::numbered();
        e.hardware.mutate = Some(mutation);
        let error = e.size_wifi_bars(MAX_RUN_NS).unwrap_err();
        assert!(error.retained);
        assert_eq!(error.phase, Phase::Sizing);
        assert_eq!(e.hardware.stores, 8);
        assert_eq!(
            e.size_wifi_bars(MAX_RUN_NS).unwrap_err().fault,
            Fault::Reused
        );
    }
    for status in [6, 7] {
        let mut e = BarsModel::numbered();
        e.hardware.mutate = Some(status);
        assert!(e.size_wifi_bars(MAX_RUN_NS).is_ok());
    }
}
#[test]
fn every_partial_probe_or_restore_error_retains_phase_and_permits_no_retry() {
    for cycle in 0..4 {
        for at in 1..=8 {
            let mut e = BarsModel::numbered();
            e.hardware.fail = Some((cycle, at));
            let error = e.size_wifi_bars(MAX_RUN_NS).unwrap_err();
            assert_eq!(error.fault, Fault::Transport);
            assert_eq!(error.phase, Phase::Sizing);
            assert!(error.retained);
            let stores = e.hardware.stores;
            assert_eq!(
                e.size_wifi_bars(MAX_RUN_NS).unwrap_err().fault,
                Fault::Reused
            );
            assert_eq!(e.hardware.stores, stores);
        }
    }
}
#[test]
fn late_or_regressed_snapshot_never_rebases_the_write_deadline() {
    for (time, fault) in [(MAX_RUN_NS, Fault::Deadline), (0, Fault::Clock)] {
        let mut e = BarsModel::numbered();
        e.hardware.late = Some(time);
        let error = e.size_wifi_bars(MAX_RUN_NS).unwrap_err();
        assert_eq!(error.fault, fault);
        assert!(error.retained);
        assert_eq!(e.hardware.stores, 0);
    }
}

#[path = "dart_tests.rs"]
mod dart;

#[path = "retained_map_tests.rs"]
mod retained_mapping;
