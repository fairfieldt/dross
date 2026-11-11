//! Production placement/store/identity state machines over RAM, not hardware.
use super::*;

struct RegIo {
    raw: u32,
    now: u64,
    width: AccessWidth,
    events: Vec<IoEvent>,
    at: usize,
    fail: Option<usize>,
    late: Option<(usize, u64)>,
    corrupt: bool,
}
impl RegIo {
    fn new(action: ConfigAction, raw: u32) -> Self {
        Self {
            raw,
            now: 100,
            width: action.location().2,
            events: Vec::new(),
            at: 0,
            fail: None,
            late: None,
            corrupt: false,
        }
    }
    fn step(&mut self) -> Result<(), Fault> {
        self.at += 1;
        self.now += 1;
        if let Some((at, now)) = self.late {
            if at == self.at {
                self.now = now;
            }
        }
        if self.fail == Some(self.at) {
            Err(Fault::Transport)
        } else {
            Ok(())
        }
    }
    fn stores(&self) -> usize {
        self.events
            .iter()
            .filter(|e| matches!(e, IoEvent::Store(_)))
            .count()
    }
}
impl ConfigIo for RegIo {
    fn now(&mut self) -> u64 {
        self.now
    }
    fn read(&mut self, _: u64, _: &mut ClockGuard) -> Result<u32, Fault> {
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
        self.raw = match self.width {
            AccessWidth::Word16 => (self.raw & 0xffff0000) | (value & 0xffff),
            AccessWidth::Dword32 => value,
        };
        if self.corrupt {
            self.raw ^= 0x10;
        }
        self.step()
    }
}
const ACTIONS: [ConfigAction; 9] = [
    ConfigAction::Bar2Low,
    ConfigAction::Bar2High,
    ConfigAction::Bar0Low,
    ConfigAction::Bar0High,
    ConfigAction::MemoryWindow,
    ConfigAction::DisablePrefetch,
    ConfigAction::SelectChipCommon { before: 0 },
    ConfigAction::RootMemory,
    ConfigAction::WifiMemory,
];
fn measured() -> Engine<BarsModel> {
    let mut h = BarsModel::new();
    h.masks = [0xffff0004, 0xff000004];
    h.headers[0].words[9] = 0x00010001;
    let mut e = Engine::new(h);
    e.bring_up(MAX_RUN_NS).unwrap();
    e.number_root_bus(MAX_RUN_NS).unwrap();
    e.size_wifi_bars(MAX_RUN_NS).unwrap();
    e
}
fn mutate(h: &mut BarsModel, kind: usize) {
    match kind {
        0 => h.headers[2].words[4] ^= 0x1000,
        1 => h.core.words[Register::MsiConfig as usize] ^= 0x10,
        2 => h.core.routes[7] ^= 1,
        3 => h.headers[0].words[8] ^= 0x100000,
        4 => h.headers[1].words[1] |= 4,
        5 => h.selector ^= 0x1000,
        6 => {
            h.core.words[Register::LinkStatus as usize] = 0;
            h.core.link = u64::MAX;
        }
        7 => h.headers[1].words[4] ^= 0x10000,
        _ => unreachable!(),
    }
}
impl RegisterHardware for BarsModel {
    fn configure(
        &mut self,
        action: ConfigAction,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Result<(), Fault> {
        if self.headers.map(|h| h.command()) != action.expected_commands() {
            return Err(Fault::Config);
        }
        let index = self.actions.len();
        self.actions.push(action);
        let (bdf, offset, _) = action.location();
        let page = if bdf == apple::ROOT_BDF { 0 } else { 1 };
        let raw = if offset == 0x80 {
            self.selector
        } else {
            self.headers[page].words[offset as usize / 4]
        };
        let mut io = RegIo::new(action, raw);
        io.now = self.core.now;
        if let Some((i, at)) = self.config_fail {
            if i == index {
                io.fail = Some(at);
            }
        }
        if let Some((i, at, now)) = self.config_late {
            if i == index {
                io.late = Some((at, now));
            }
        }
        let result = execute_config_action(&mut io, action, deadline, clock);
        self.core.now = io.now;
        self.config_stores += io.stores();
        if offset == 0x80 {
            self.selector = io.raw;
        } else {
            self.headers[page].words[offset as usize / 4] = io.raw;
        }
        if let Some((i, kind)) = self.config_mutate {
            if i == index {
                mutate(self, kind);
            }
        }
        result.map(|_| ())
    }
    fn chip_id(&mut self, _: u64, _: &mut ClockGuard) -> Result<u32, Fault> {
        assert_eq!(self.headers.map(|h| h.command()), [2, 2, 0]);
        assert_eq!(
            self.headers[1].raw_bars(),
            [0xc1000004, 0, 0xc0000004, 0, 0, 0]
        );
        assert_eq!(self.headers[0].words[8..12], [0xc100c000, 0x0001fff1, 0, 0]);
        assert_eq!(self.selector, 0x18000000);
        self.chip_reads += 1;
        self.core.now += 1;
        if let Some(kind) = self.chip_mutate {
            mutate(self, kind);
        }
        Ok(self.chip_raw)
    }
}

#[test]
fn only_actual_masks_determine_fixed_aligned_bus_cpu_and_bridge_addresses() {
    let mut e = measured();
    let sizes = e.sized.unwrap().sizes;
    assert_eq!(
        measured_placement(sizes),
        Ok(Placement {
            bar0_bus: 0xc1000000,
            bar0_cpu: 0x6c1000000,
            bar2_bus: 0xc0000000,
            memory_window: 0xc100c000,
            disabled_prefetch: 0x0001fff1
        })
    );
    for field in 0..8 {
        let mut bad = sizes;
        match field {
            0 => bad[0].offset ^= 4,
            1 => bad[0].mask_low ^= 0x10000,
            2 => bad[0].mask_high ^= 1,
            3 => bad[0].bytes *= 2,
            4 => bad[1].offset ^= 4,
            5 => bad[1].mask_low ^= 0x1000000,
            6 => bad[1].mask_high ^= 1,
            7 => bad[1].bytes *= 2,
            _ => unreachable!(),
        };
        assert_eq!(measured_placement(bad), Err(Fault::Bar));
    }
    e.sized.as_mut().unwrap().sizes[0].bytes *= 2;
    assert_eq!(e.identify_chip(MAX_RUN_NS).unwrap_err().fault, Fault::Bar);
    assert!(e.hardware.actions.is_empty());
    let mut generic = BarsModel::numbered();
    generic.size_wifi_bars(MAX_RUN_NS).unwrap();
    assert_eq!(
        generic.identify_chip(MAX_RUN_NS).unwrap_err().fault,
        Fault::Bar
    );
    assert_eq!(generic.hardware.config_stores, 0);
}
#[test]
fn fixed_actions_are_nine_exact_tuples_and_command_does_not_replay_status() {
    let expected = [
        (apple::WIFI_BDF, 0x18, AccessWidth::Dword32, 0xc0000004),
        (apple::WIFI_BDF, 0x1c, AccessWidth::Dword32, 0),
        (apple::WIFI_BDF, 0x10, AccessWidth::Dword32, 0xc1000004),
        (apple::WIFI_BDF, 0x14, AccessWidth::Dword32, 0),
        (apple::ROOT_BDF, 0x20, AccessWidth::Dword32, 0xc100c000),
        (apple::ROOT_BDF, 0x24, AccessWidth::Dword32, 0x0001fff1),
        (apple::WIFI_BDF, 0x80, AccessWidth::Dword32, 0x18000000),
        (apple::ROOT_BDF, 4, AccessWidth::Word16, 2),
        (apple::WIFI_BDF, 4, AccessWidth::Word16, 2),
    ];
    for (action, (bdf, off, width, value)) in ACTIONS.into_iter().zip(expected) {
        assert_eq!(action.location(), (bdf, off, width));
        assert_eq!(action.written(), value);
        let raw = action.before()
            | if width == AccessWidth::Word16 {
                0xf9ff0000
            } else {
                0
            };
        let mut io = RegIo::new(action, raw);
        let result = execute_config_action(&mut io, action, 1000, &mut ClockGuard::new()).unwrap();
        assert_eq!(
            io.events,
            [
                IoEvent::Read(raw),
                IoEvent::Fence,
                IoEvent::Store(value),
                IoEvent::Read(io.raw)
            ]
        );
        assert_eq!(result.actual & action.compare_mask(), value);
        if width == AccessWidth::Word16 {
            assert_eq!(io.raw & 0xffff0000, 0xf9ff0000);
        }
    }
}
#[test]
fn every_config_io_failure_or_clock_fault_has_at_most_its_single_possible_store() {
    for action in ACTIONS {
        for at in 1..=4 {
            let mut io = RegIo::new(action, action.before());
            io.fail = Some(at);
            assert_eq!(
                execute_config_action(&mut io, action, 1000, &mut ClockGuard::new()),
                Err(Fault::Transport)
            );
            assert_eq!(io.at, at);
            assert_eq!(io.stores(), usize::from(at >= 3));
            for (now, fault) in [(1000, Fault::Deadline), (1, Fault::Clock)] {
                let mut io = RegIo::new(action, action.before());
                io.late = Some((at, now));
                let mut clock = ClockGuard::new();
                assert_eq!(
                    execute_config_action(&mut io, action, 1000, &mut clock),
                    Err(fault)
                );
                assert_eq!(io.stores(), usize::from(at >= 3));
                assert_eq!(clock.observe(150, 2000), Err(fault));
            }
        }
    }
}
#[test]
fn changed_config_original_or_bad_readback_is_never_accepted() {
    for action in ACTIONS {
        let mut io = RegIo::new(action, action.before() ^ 0x10);
        assert_eq!(
            execute_config_action(&mut io, action, 1000, &mut ClockGuard::new()),
            Err(Fault::Config)
        );
        assert_eq!(io.stores(), 0);
        let mut io = RegIo::new(action, action.before());
        io.corrupt = true;
        assert_eq!(
            execute_config_action(&mut io, action, 1000, &mut ClockGuard::new()),
            Err(Fault::Readback)
        );
        assert_eq!(io.stores(), 1);
    }
}
#[test]
fn actual_engine_places_then_decodes_then_reads_chip_with_bme_off() {
    let mut e = measured();
    let before = e.hardware.headers;
    let proof = e.identify_chip(MAX_RUN_NS).unwrap();
    assert_eq!(e.phase(), Phase::ChipIdentified);
    assert!(e.retained());
    assert_eq!(e.hardware.actions, ACTIONS);
    assert_eq!(e.hardware.config_stores, 9);
    assert_eq!(e.hardware.chip_reads, 1);
    assert_eq!(e.hardware.headers[2], before[2]);
    assert_eq!(
        proof.identity,
        ChipIdentity {
            raw: 0x10774387,
            chip: 0x4387,
            revision: 7,
            package: 7,
            core_count_field: 0,
            soc_type: 1
        }
    );
    assert_eq!(proof.after.routes, proof.before.routes);
    assert_eq!(proof.after.msi_config, proof.before.msi_config);
    let reads = e.hardware.config_reads;
    assert_eq!(
        e.identify_chip(MAX_RUN_NS).unwrap_err().fault,
        Fault::Reused
    );
    assert_eq!(e.hardware.config_reads, reads);
}
#[test]
fn old_or_wrong_phase_deadline_or_sizing_receipt_fails_before_assignment() {
    let mut e = BarsModel::numbered();
    assert_eq!(
        e.identify_chip(MAX_RUN_NS).unwrap_err().fault,
        Fault::Reused
    );
    assert!(e.hardware.actions.is_empty());
    let mut e = measured();
    assert_eq!(
        e.identify_chip(MAX_RUN_NS + 1).unwrap_err().fault,
        Fault::Deadline
    );
    assert!(e.hardware.actions.is_empty());
    let mut e = measured();
    e.sized = None;
    assert_eq!(
        e.identify_chip(MAX_RUN_NS).unwrap_err().fault,
        Fault::Reused
    );
    assert!(e.hardware.actions.is_empty());
    let mut e = measured();
    e.sized.as_mut().unwrap().finished_ns = MAX_RUN_NS;
    assert_eq!(e.identify_chip(MAX_RUN_NS).unwrap_err().fault, Fault::Clock);
    assert!(e.hardware.actions.is_empty());
}
#[test]
fn group_or_bridge_drift_and_bad_selector_are_rejected_before_assignment() {
    for kind in [0, 1, 2, 3, 4, 6, 7] {
        let mut e = measured();
        mutate(&mut e.hardware, kind);
        assert!(e.identify_chip(MAX_RUN_NS).is_err());
        assert!(e.hardware.actions.is_empty());
        assert_eq!(e.hardware.chip_reads, 0);
    }
    for word in 8..12 {
        let mut e = measured();
        e.hardware.headers[0].words[word] ^= 1;
        assert!(e.identify_chip(MAX_RUN_NS).is_err());
        assert!(e.hardware.actions.is_empty());
    }
    for selector in [u32::MAX, 1, 0x18000001] {
        let mut e = measured();
        e.hardware.selector = selector;
        assert_eq!(
            e.identify_chip(MAX_RUN_NS).unwrap_err().fault,
            Fault::Config
        );
        assert!(e.hardware.actions.is_empty());
    }
    // The inherited selector need not already point at ChipCommon. It must be
    // observed and matched before the sole fixed selection store.
    let mut e = measured();
    e.hardware.selector = 0x18001000;
    assert_eq!(
        e.identify_chip(MAX_RUN_NS).unwrap().selector_before,
        0x18001000
    );
}
#[test]
fn every_partial_assignment_retains_group_and_cannot_retry_or_read_chip() {
    for index in 0..9 {
        for at in 1..=4 {
            let mut e = measured();
            e.hardware.config_fail = Some((index, at));
            let fail = e.identify_chip(MAX_RUN_NS).unwrap_err();
            assert_eq!(fail.fault, Fault::Transport);
            assert_eq!(fail.phase, Phase::Configuring);
            assert!(fail.retained);
            assert_eq!(e.hardware.actions.len(), index + 1);
            assert_eq!(e.hardware.config_stores, index + usize::from(at >= 3));
            assert_eq!(e.hardware.chip_reads, 0);
            let stores = e.hardware.config_stores;
            assert_eq!(
                e.identify_chip(MAX_RUN_NS).unwrap_err().fault,
                Fault::Reused
            );
            assert_eq!(e.hardware.config_stores, stores);
        }
    }
}
#[test]
fn late_assignment_never_rolls_back_or_uses_a_new_deadline() {
    for index in 0..9 {
        for at in 1..=4 {
            for (now, fault) in [(MAX_RUN_NS, Fault::Deadline), (1, Fault::Clock)] {
                let mut e = measured();
                e.hardware.config_late = Some((index, at, now));
                assert_eq!(e.identify_chip(MAX_RUN_NS).unwrap_err().fault, fault);
                assert_eq!(e.hardware.actions.len(), index + 1);
                assert_eq!(e.hardware.config_stores, index + usize::from(at >= 3));
                assert_eq!(e.hardware.chip_reads, 0);
            }
        }
    }
}
#[test]
fn assignment_or_post_chip_group_drift_cannot_publish_a_chip_proof() {
    for kind in 0..8 {
        let mut e = measured();
        e.hardware.config_mutate = Some((6, kind));
        assert!(e.identify_chip(MAX_RUN_NS).is_err());
        assert_eq!(e.hardware.chip_reads, 0);
        assert!(e.retained());
    }
    for kind in 0..8 {
        let mut e = measured();
        e.hardware.chip_mutate = Some(kind);
        assert!(e.identify_chip(MAX_RUN_NS).is_err());
        assert_eq!(e.hardware.chip_reads, 1);
        assert!(e.retained());
    }
}
#[test]
fn chip_identity_comes_from_bar0_and_requires_supported_ai_soc() {
    for raw in [0, u32::MAX, 0x10004388, 0x20004387, 0x00004387] {
        assert_eq!(ChipIdentity::parse(raw), Err(Fault::Chip));
        let mut e = measured();
        e.hardware.chip_raw = raw;
        assert_eq!(e.identify_chip(MAX_RUN_NS).unwrap_err().fault, Fault::Chip);
        assert_eq!(e.hardware.chip_reads, 1);
    }
    let mut e = measured();
    e.hardware.chip_raw = 0x1abc4387;
    let id = e.identify_chip(MAX_RUN_NS).unwrap().identity;
    assert_eq!((id.revision, id.package, id.core_count_field), (12, 11, 10));
}
