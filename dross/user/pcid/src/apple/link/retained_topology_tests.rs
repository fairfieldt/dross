// CPU model only. Captured EROM address words, no OTP/private calibration.
// results/apple-m2/20261110-preflight/wifi-otp/native-3/acceptance.json.
use super::*;
use crate::apple::link::{RetainedTopologyHardware, TopologyRead};
const ROM: u32 = 0x18105000;
const WORDS: &[u32] = &[
    0x4bf80001, 0x45084411, 0x00000003, 0x18000005, 0x1c000135, 0x04000000, 0x181000c5, 0x18103185,
    0x4bf83c01, 0x47084411, 0x00000103, 0x18001005, 0x18002005, 0x18003005, 0x08000135, 0x08000000,
    0x0000013d, 0x80000000, 0x00000008, 0x80000000, 0x181010c5, 0x18102185, 0x4bf83e01, 0x12084411,
    0x00000203, 0x18030005, 0x18034025, 0x00000135, 0x0059b000, 0x00740135, 0x001f9000, 0x181300c5,
    0x1813c185, 0x4bf81201, 0x5508c431, 0x00000303, 0x00000413, 0x00000523, 0x18031005, 0xe8800135,
    0x00800000, 0x181310c5, 0x181341c5, 0x181352c5, 0x18136185, 0x4bf81201, 0x5508c431, 0x00000603,
    0x00000713, 0x00000823, 0x18032005, 0xe8000135, 0x00800000, 0x181320c5, 0x181371c5, 0x181382c5,
    0x18139185, 0x4bf81201, 0x55084411, 0x00000903, 0x18033005, 0xe9000135, 0x00800000, 0x181330c5,
    0x1813a185, 0x4bf85701, 0x02084211, 0x00000a03, 0x19000035, 0x01000000, 0x181080c5, 0x18109085,
    0x4bf85501, 0x03000201, 0x18004005, 0x4bf85501, 0x03000201, 0x18005005, 0x4bf85c01, 0x00000201,
    0x18006005, 0x4bf84101, 0x09000201, 0x18007005, 0x4bf84001, 0x13000201, 0x18010015, 0x4bf82701,
    0x27000201, 0x18012005, 0x4bf84101, 0x09000201, 0x18013005, 0x4bf84101, 0x09000201, 0x18014005,
    0x4bf84a01, 0x0c000201, 0x18015005, 0x18016005, 0x18017005, 0x1801c005, 0x4bf84a01, 0x0e000201,
    0x18018005, 0x1801d005, 0x4bf84a01, 0x0d000201, 0x18019005, 0x1801a005, 0x1801b005, 0x1801e005,
    0x4bf84101, 0x09000201, 0x1801f005, 0x4bf84101, 0x09000201, 0x18020005, 0x43b13501, 0x00080201,
    0x18000075, 0x00006000, 0x18106085, 0x43b13501, 0x00080201, 0x18010075, 0x00010000, 0x18020055,
    0x18107085, 0x43b13501, 0x00080201, 0x18030075, 0x00008000, 0x1813d085, 0x43b36601, 0x00000201,
    0x18105005, 0x43b36601, 0x00000201, 0x18140005, 0x43b30101, 0x00000201, 0x18200035, 0x00100000,
    0x43b30101, 0x00000201, 0x18300035, 0x00100000, 0x43b03101, 0x00080011, 0x00000b03, 0x1810a085,
    0x43b03101, 0x00084011, 0x00000c03, 0x1810b0c5, 0x1813e085, 0x43b03101, 0x00084011, 0x00000d03,
    0x1810c0c5, 0x1813f085, 0x43bfff01, 0x00080201, 0x0059b035, 0x001a5000, 0x00939035, 0x076c7000,
    0x10000035, 0x08000000, 0x18008035, 0x00008000, 0x18021035, 0x0000f000, 0x18038035, 0x000c8000,
    0x1810d035, 0x00023000, 0x18141035, 0x000bf000, 0x18400035, 0x00c00000, 0x1a000035, 0x02000000,
    0x20000035, 0xc8000000, 0xe9800035, 0x16800000, 0x18104085, 0x0000000f,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Mapping(E),
    SelectorRead,
    SelectorFence,
    SelectorStore(u32),
    Word(u32, u16),
}
pub(super) struct State {
    active: bool,
    rom: Vec<u32>,
    events: Vec<Event>,
    fail: Option<usize>,
    late: Option<(usize, u64)>,
    audit_drift: Option<usize>,
    reads: usize,
    pointer: u32,
    pointer_after: u32,
    bad_selector: bool,
    missing_word: Option<usize>,
    chip_after: Option<u32>,
    groups: usize,
    after_drift: Option<usize>,
}
impl State {
    pub(super) fn new() -> Self {
        Self {
            active: false,
            rom: WORDS.to_vec(),
            events: Vec::new(),
            fail: None,
            late: None,
            audit_drift: None,
            reads: 0,
            pointer: ROM,
            pointer_after: ROM,
            bad_selector: false,
            missing_word: None,
            chip_after: None,
            groups: 0,
            after_drift: None,
        }
    }
    fn step(&mut self, event: Event, now: &mut u64) -> Result<(), Fault> {
        self.events.push(event);
        *now += 1;
        if let Some((at, value)) = self.late {
            if at == self.events.len() {
                *now = value;
            }
        }
        if self.fail == Some(self.events.len()) {
            Err(Fault::Transport)
        } else {
            Ok(())
        }
    }
    pub(super) fn mapping_event(&mut self, event: E, now: &mut u64) -> Result<(), Fault> {
        if self.active {
            if event == E::Group {
                self.groups += 1;
            }
            self.step(Event::Mapping(event), now)
        } else {
            Ok(())
        }
    }
    pub(super) fn group_drift(&self, before: Option<usize>) -> Option<usize> {
        if self.active && self.groups > 1 {
            self.after_drift.or(before)
        } else {
            before
        }
    }
}
impl Model {
    fn mapped() -> Engine<Self> {
        let mut e = Self::identified();
        e.map_retained_probe(MAX_RUN_NS).unwrap();
        e.hardware.topology.active = true;
        e
    }
    fn topology_step(&mut self, event: Event) -> Result<(), Fault> {
        self.topology.step(event, &mut self.base.core.now)
    }
    fn topology_guard(&self, page: u32) -> Result<(), Fault> {
        if self.base.selector != page {
            return Err(Fault::Readback);
        }
        if self.base.headers.map(|h| h.command()) != [2, 2, 0]
            || self.base.core.words[Register::LinkStatus as usize] & 1 == 0
        {
            return Err(Fault::Config);
        }
        Ok(())
    }
}
impl RetainedTopologyHardware for Model {
    fn topology_select(
        &mut self,
        action: WindowSelect,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Result<(), Fault> {
        struct Access<'a>(&'a mut Model, WindowSelect);
        impl WindowIo for Access<'_> {
            fn now(&mut self) -> u64 {
                self.0.base.core.now
            }
            fn read(&mut self, _: u64, _: &mut ClockGuard) -> Result<u32, Fault> {
                self.0.topology_step(Event::SelectorRead)?;
                Ok(self.0.base.selector)
            }
            fn prepare_store(&mut self, _: u64, _: &mut ClockGuard) -> Result<(), Fault> {
                self.0.topology_guard(self.1.before())?;
                self.0.topology_step(Event::SelectorFence)
            }
            fn write(&mut self, value: u32) -> Result<(), Fault> {
                assert_eq!(value, self.1.page());
                self.0.base.selector = value
                    ^ if self.0.topology.bad_selector {
                        4096
                    } else {
                        0
                    };
                self.0.topology_step(Event::SelectorStore(value))
            }
        }
        execute_window(&mut Access(self, action), action, deadline, clock)
    }
    fn topology_read(&mut self, read: TopologyRead, _: u64, _: &mut ClockGuard) -> Sample<u32> {
        if let Err(fault) = self.topology_guard(read.page()) {
            return Sample::failed(fault);
        }
        let value = match (read.page(), read.offset()) {
            (0x18000000, 0) => self.topology.chip_after.unwrap_or(self.base.chip_raw),
            (0x18000000, 0xfc) => {
                if self.topology.reads == 0 {
                    self.topology.pointer
                } else {
                    self.topology.pointer_after
                }
            }
            (ROM, offset) => {
                let index = offset as usize / 4;
                let audit = self.topology.reads >= self.topology.rom.len();
                let missing = self.topology.missing_word == Some(self.topology.reads);
                self.topology.reads += 1;
                if missing {
                    return Sample {
                        raw: None,
                        outcome: self.topology_step(Event::Word(read.page(), read.offset())),
                    };
                }
                self.topology.rom[index]
                    ^ u32::from(audit && self.topology.audit_drift == Some(index))
            }
            _ => panic!("non-EROM read: {read:?}"),
        };
        Sample {
            raw: Some(value),
            outcome: self.topology_step(Event::Word(read.page(), read.offset())),
        }
    }
}

#[test]
fn same_session_map_then_two_fresh_erom_passes_without_core_or_dma_operations() {
    let mut e = Model::mapped();
    let map_calls = e.hardware.events.clone();
    let stores = e.hardware.stores();
    e.inventory_retained_topology(MAX_RUN_NS).unwrap();
    assert_eq!(e.phase(), Phase::RetainedTopologyComplete);
    let capture = e.retained_topology_capture().unwrap();
    assert!(capture.complete);
    assert!(capture.fault.is_none());
    assert_eq!(capture.raw, WORDS);
    assert_eq!(capture.audit, WORDS);
    assert_eq!(capture.topology.as_ref().unwrap().components.len(), 31);
    let cores = capture.cores.unwrap();
    assert_eq!(cores.cr4.wrapper.base, 0x18130000);
    assert_eq!(
        cores.d11.map(|c| c.wrapper.base),
        [0x18131000, 0x18132000, 0x18133000]
    );
    assert!(capture.chip_finished_ns <= capture.mapping.started_ns);
    assert!(capture.mapping.finished_ns <= capture.started_ns);
    assert!(capture.started_ns < capture.finished_ns && capture.finished_ns < capture.deadline);
    assert_eq!(capture.deadline, MAX_RUN_NS);
    assert_eq!(capture.before, capture.after);
    assert_eq!(capture.chip_after, Some(0x10074387));
    assert_eq!(capture.erom_pointer, Some(ROM));
    assert_eq!(capture.erom_pointer_after, Some(ROM));
    assert_eq!(&e.hardware.events[..map_calls.len()], &map_calls);
    assert_eq!(
        &e.hardware.events[map_calls.len()..],
        [E::Power, E::Group, E::Power, E::Group]
    );
    assert_eq!(e.hardware.stores(), stores);
    assert_eq!(e.hardware.base.selector, 0x18000000);
    let selector_stores: Vec<_> = e
        .hardware
        .topology
        .events
        .iter()
        .filter_map(|event| {
            if let Event::SelectorStore(value) = event {
                Some(*value)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(selector_stores, [ROM, 0x18000000]);
    let before = e.hardware.topology.events.clone();
    assert_eq!(
        e.inventory_retained_topology(MAX_RUN_NS).unwrap_err().fault,
        Fault::Reused
    );
    assert_eq!(
        e.map_retained_probe(MAX_RUN_NS).unwrap_err().fault,
        Fault::Reused
    );
    assert_eq!(e.hardware.topology.events, before);
}

#[test]
fn every_io_failure_expiry_and_regression_stops_at_the_exact_prefix_without_restore() {
    let mut reference = Model::mapped();
    reference.inventory_retained_topology(MAX_RUN_NS).unwrap();
    let events = reference.hardware.topology.events.clone();
    for at in 1..=events.len() {
        for mode in 0..3 {
            let mut e = Model::mapped();
            let stores = e.hardware.stores();
            let calls = e.hardware.events.len();
            let expected = match mode {
                0 => {
                    e.hardware.topology.fail = Some(at);
                    Fault::Transport
                }
                1 => {
                    e.hardware.topology.late = Some((at, MAX_RUN_NS));
                    Fault::Deadline
                }
                _ => {
                    e.hardware.topology.late = Some((at, 1));
                    Fault::Clock
                }
            };
            let failure = e.inventory_retained_topology(MAX_RUN_NS).unwrap_err();
            assert_eq!(failure.fault, expected, "operation {at}, mode {mode}");
            assert!(failure.retained);
            assert_eq!(e.hardware.topology.events, &events[..at]);
            assert_eq!(e.hardware.stores(), stores);
            assert!(
                e.hardware.events[calls..]
                    .iter()
                    .all(|event| matches!(event, E::Power | E::Group))
            );
            let capture = e.retained_topology_capture().unwrap();
            assert!(!capture.complete);
            assert_eq!(capture.fault, Some(expected));
            let read_words = events[..at]
                .iter()
                .filter(|e| matches!(e, Event::Word(ROM, _)))
                .count();
            assert_eq!(capture.raw.len() + capture.audit.len(), read_words);
            assert_eq!(
                e.inventory_retained_topology(MAX_RUN_NS).unwrap_err().fault,
                Fault::Reused
            );
            assert_eq!(e.hardware.topology.events, &events[..at]);
        }
    }
}

#[test]
fn private_mapping_receipt_and_original_chip_deadline_cannot_be_borrowed_or_rebased() {
    let mut e = Model::identified();
    assert_eq!(
        e.inventory_retained_topology(MAX_RUN_NS).unwrap_err().fault,
        Fault::Reused
    );
    for mode in 0..7 {
        let mut e = Model::mapped();
        match mode {
            0 => e.mapped = None,
            1 => e.mapping_session = None,
            2 => e.identified = None,
            3 => e.identified.as_mut().unwrap().finished_ns += 1,
            4 => e.identified.as_mut().unwrap().snapshot.routes[0] ^= 1,
            5 => e.retained = false,
            _ => {
                // Both models have identical clocks/values. Object identity,
                // not a public timestamp or proof, rejects the substitution.
                let mut other = Model::mapped();
                e.mapped = other.mapped.take();
            }
        }
        assert_eq!(
            e.inventory_retained_topology(MAX_RUN_NS).unwrap_err().fault,
            Fault::Reused
        );
        assert!(e.hardware.topology.events.is_empty());
    }
    for deadline in [MAX_RUN_NS - 1, MAX_RUN_NS + 1, u64::MAX] {
        let mut e = Model::mapped();
        assert_eq!(
            e.inventory_retained_topology(deadline).unwrap_err().fault,
            Fault::Deadline
        );
        assert!(e.hardware.topology.events.is_empty());
        assert_eq!(
            e.inventory_retained_topology(MAX_RUN_NS).unwrap_err().fault,
            Fault::Reused
        );
    }
    for (now, expected) in [(MAX_RUN_NS, Fault::Deadline), (1, Fault::Clock)] {
        let mut e = Model::mapped();
        e.hardware.base.core.now = now;
        assert_eq!(
            e.inventory_retained_topology(MAX_RUN_NS).unwrap_err().fault,
            expected
        );
        assert!(e.hardware.topology.events.is_empty());
    }
}

#[test]
fn failed_or_partial_map_never_allows_topology_from_an_enum_phase() {
    let mut good = Model::mapped();
    // CREATE, MAP and the post-MAP audit are all possibly effective failures.
    for at in [6, 9, 10, 11] {
        let mut e = Model::identified();
        e.hardware.fail = Some(at);
        assert!(e.map_retained_probe(MAX_RUN_NS).is_err());
        assert!(e.mapped.is_none());
        // Merely matching an enum phase cannot manufacture private history.
        e.phase = Phase::DmaMapped;
        e.hardware.topology.active = true;
        assert_eq!(
            e.inventory_retained_topology(MAX_RUN_NS).unwrap_err().fault,
            Fault::Reused
        );
        assert!(e.hardware.topology.events.is_empty());
    }
    // The private receipt is not transferable even with matching metadata.
    let mut e = Model::identified();
    e.phase = Phase::DmaMapped;
    e.mapped = good.mapped.take();
    assert_eq!(
        e.inventory_retained_topology(MAX_RUN_NS).unwrap_err().fault,
        Fault::Reused
    );
}

#[test]
fn unsupported_duplicate_missing_or_ambiguous_core_descriptors_stop_before_audit() {
    for mode in 0..13 {
        let mut e = Model::mapped();
        let words = &mut e.hardware.topology.rom;
        match mode {
            0 => words[23] ^= 1 << 24,   // CR4 revision
            1 => words[22] = 0x43b83e01, // manufacturer
            2 => words[25] += 4096,      // CR4 register base
            3 => words[31] += 4096,      // first CR4 wrapper
            4 => {
                let copy = words[22..33].to_vec();
                words.splice(22..22, copy);
            }
            5 => {
                words.drain(33..45);
            }
            6 => {
                let copy = words[33..45].to_vec();
                words.splice(33..33, copy);
            }
            7 => {
                words.insert(32, 0x181300c5);
            } // duplicate wrapper port0
            8 => {
                words.insert(26, 0x18030005);
            } // ambiguous register region
            9 => words[0] = 0x4bf84701, // alternative CPU
            10 => words[34] ^= 1 << 24, // D11 revision
            11 => {
                words.insert(43, 0x181341c5);
            } // duplicate secondary wrapper port
            _ => {
                words.remove(42);
            } // missing advertised secondary wrapper
        }
        assert!(
            e.inventory_retained_topology(MAX_RUN_NS).is_err(),
            "mode {mode}"
        );
        let capture = e.retained_topology_capture().unwrap();
        assert!(!capture.complete);
        assert!(capture.cores.is_none());
        assert!(capture.audit.is_empty());
        assert_eq!(e.hardware.base.selector, ROM);
        assert!(e.retained());
    }
}

#[test]
fn changing_any_erom_word_is_diagnostic_only_and_never_restores_after_drift() {
    for index in 0..WORDS.len() {
        let mut e = Model::mapped();
        e.hardware.topology.audit_drift = Some(index);
        assert_eq!(
            e.inventory_retained_topology(MAX_RUN_NS).unwrap_err().fault,
            Fault::Topology
        );
        let capture = e.retained_topology_capture().unwrap();
        assert_eq!(capture.raw, WORDS);
        assert_eq!(capture.audit.len(), index + 1);
        assert_ne!(capture.raw[index], capture.audit[index]);
        assert!(!capture.complete);
        assert_eq!(e.hardware.base.selector, ROM);
    }
}

#[test]
fn malformed_unbounded_pointer_selector_and_group_changes_remain_fail_closed() {
    for pointer in [0, ROM + 4, ROM + 4096, u32::MAX] {
        let mut e = Model::mapped();
        e.hardware.topology.pointer = pointer;
        assert_eq!(
            e.inventory_retained_topology(MAX_RUN_NS).unwrap_err().fault,
            Fault::Topology
        );
        assert_eq!(
            e.retained_topology_capture().unwrap().erom_pointer,
            Some(pointer)
        );
        assert_eq!(e.hardware.base.selector, 0x18000000);
    }
    let mut e = Model::mapped();
    e.hardware.topology.pointer_after = ROM + 4096;
    assert_eq!(
        e.inventory_retained_topology(MAX_RUN_NS).unwrap_err().fault,
        Fault::Topology
    );
    assert!(!e.retained_topology_capture().unwrap().complete);
    let mut e = Model::mapped();
    e.hardware.topology.rom = alloc::vec![0; EROM_MAX_WORDS];
    assert_eq!(
        e.inventory_retained_topology(MAX_RUN_NS).unwrap_err().fault,
        Fault::Topology
    );
    assert_eq!(
        e.retained_topology_capture().unwrap().raw.len(),
        EROM_MAX_WORDS
    );
    assert_eq!(
        e.retained_topology_capture()
            .unwrap()
            .parser_error
            .unwrap()
            .kind,
        EromErrorKind::Limit
    );
    let mut e = Model::mapped();
    e.hardware.topology.rom[0] = u32::MAX;
    assert_eq!(
        e.inventory_retained_topology(MAX_RUN_NS).unwrap_err().fault,
        Fault::Topology
    );
    assert_eq!(e.retained_topology_capture().unwrap().raw, [u32::MAX]);
    let mut e = Model::mapped();
    e.hardware.topology.bad_selector = true;
    assert_eq!(
        e.inventory_retained_topology(MAX_RUN_NS).unwrap_err().fault,
        Fault::Readback
    );
    assert!(e.retained_topology_capture().unwrap().raw.is_empty());
    for index in 0..115 {
        let mut e = Model::mapped();
        e.hardware.drift = Some(index);
        assert!(e.inventory_retained_topology(MAX_RUN_NS).is_err());
        assert!(e.retained_topology_capture().unwrap().raw.is_empty());
        assert_eq!(e.hardware.base.selector, 0x18000000);
    }
}

#[test]
fn missing_samples_and_late_group_or_chip_drift_never_complete_the_diagnostic_capture() {
    for index in [0, WORDS.len() - 1, WORDS.len(), 2 * WORDS.len() - 1] {
        let mut e = Model::mapped();
        e.hardware.topology.missing_word = Some(index);
        assert_eq!(
            e.inventory_retained_topology(MAX_RUN_NS).unwrap_err().fault,
            Fault::Hardware
        );
        let c = e.retained_topology_capture().unwrap();
        assert_eq!(c.raw.len() + c.audit.len(), index);
        assert!(!c.complete);
        assert_eq!(e.hardware.base.selector, ROM);
    }
    for index in 0..115 {
        let mut e = Model::mapped();
        e.hardware.topology.after_drift = Some(index);
        assert!(e.inventory_retained_topology(MAX_RUN_NS).is_err());
        let c = e.retained_topology_capture().unwrap();
        assert_eq!(c.raw, WORDS);
        assert_eq!(c.audit, WORDS);
        assert!(!c.complete);
        assert!(c.after.is_none());
    }
    let mut e = Model::mapped();
    e.hardware.topology.chip_after = Some(0x10064387);
    assert_eq!(
        e.inventory_retained_topology(MAX_RUN_NS).unwrap_err().fault,
        Fault::Chip
    );
    let c = e.retained_topology_capture().unwrap();
    assert_eq!(c.chip_after, Some(0x10064387));
    assert!(!c.complete);
}
