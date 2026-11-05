#[path = "../src/command_guard.rs"]
mod command_guard;
use deck_hdacheck::memory_observe::{self, Command, Facts, Observer, Refusal, Stage};
use deck_hdacheck::{BAR_BYTES, BUDGET_US, Error, Inventory, Reader, Register};
#[path = "../../pcid/src/ecam.rs"]
mod actual_ecam;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Config(u16, u8),
    Write(Command),
    Map,
    Mmio(usize, u8),
    Stage(Stage),
    Stop,
}
#[derive(Clone, Copy)]
enum Fault {
    None,
    AtStage(Stage, u16, u8, u32),
    WriteError(usize, bool),
    BadReadback(usize),
    ExpireAtStage(Stage),
    LateEnable,
    MmioError,
    ChangeAfterFirstMmio(u16, u8, u32),
}
struct Fake {
    cfg: [u32; 64],
    bar: [u8; BAR_BYTES],
    events: Vec<Event>,
    observed: Vec<(Register, u32)>,
    stopped: bool,
    mapped: bool,
    writes: usize,
    now: u64,
    cost: u64,
    fault: Fault,
}
fn identity() -> Inventory {
    Inventory {
        bdf: 0x401,
        vendor: 0x1002,
        device: 0x1640,
        class: 0x040300,
        bar_base: 0x803c0000,
        bar_size: BAR_BYTES as u64,
        bar_flags: 0,
    }
}
impl Fake {
    fn new(fault: Fault) -> Self {
        let bytes = include_bytes!("data/stock0401-config.bin");
        let mut cfg = [0; 64];
        for (i, b) in bytes.as_chunks::<4>().0.iter().enumerate() {
            cfg[i] = u32::from_le_bytes(*b);
        }
        let mut f = Self {
            cfg,
            bar: [0; BAR_BYTES],
            events: vec![],
            observed: vec![],
            stopped: false,
            mapped: false,
            writes: 0,
            now: 0,
            cost: 10,
            fault,
        };
        f.put(4, 2, 0);
        f.put(0x54, 2, 0);
        f.put(0xa2, 2, 0x80);
        f.bar[0xc] = 0x40;
        f.bar[0xe] = 0x10;
        f
    }
    fn put(&mut self, at: u16, width: u8, value: u32) {
        // Only CPU RAM. Exercise the actual pcid subword store used by RPC.
        unsafe { actual_ecam::write(self.cfg.as_mut_ptr() as u64 + at as u64, width, value) };
    }
    fn get(&self, at: u16, width: u8) -> u32 {
        self.cfg[at as usize / 4] >> ((at % 4) * 8)
            & match width {
                1 => 0xff,
                2 => 0xffff,
                _ => u32::MAX,
            }
    }
    fn commands(&self) -> Vec<u16> {
        self.events
            .iter()
            .filter_map(|e| match e {
                Event::Write(c) => Some(c.value()),
                _ => None,
            })
            .collect()
    }
    fn no_device_traffic_after_stop(&self) {
        assert!(self.stopped);
        let at = self.events.iter().position(|e| *e == Event::Stop).unwrap();
        assert!(
            self.events[at + 1..]
                .iter()
                .all(|e| matches!(e, Event::Stage(_)))
        );
    }
}
impl Reader for Fake {
    fn config(&mut self, at: u16, width: u8) -> deck_hdacheck::Result<u32> {
        assert!(!self.stopped);
        self.events.push(Event::Config(at, width));
        self.now += self.cost;
        Ok(self.get(at, width))
    }
    fn map_read_only(&mut self, base: u64, size: usize) -> deck_hdacheck::Result<()> {
        assert!(!self.stopped);
        assert_eq!(self.get(4, 2), 0x402);
        assert_eq!(base, identity().bar_base);
        assert_eq!(size, BAR_BYTES);
        self.events.push(Event::Map);
        self.mapped = true;
        Ok(())
    }
    fn mmio(&mut self, at: usize, width: u8) -> deck_hdacheck::Result<u32> {
        assert!(!self.stopped);
        assert!(self.mapped);
        assert_eq!(self.get(4, 2), 0x402);
        assert_eq!(self.get(0x54, 2) & 0x8103, 0);
        assert_eq!(self.get(0xa2, 2) & 1, 0);
        self.events.push(Event::Mmio(at, width));
        self.now += self.cost;
        if matches!(self.fault, Fault::MmioError) {
            return Err(Error::Transport);
        }
        let value = (0..width as usize)
            .map(|i| (self.bar[at + i] as u32) << (8 * i))
            .sum();
        if let Fault::ChangeAfterFirstMmio(offset, n, v) = self.fault {
            self.put(offset, n, v);
            self.fault = Fault::None;
        }
        Ok(value)
    }
    fn now_us(&mut self) -> u64 {
        self.now
    }
    fn observed(&mut self, r: Register, v: u32) {
        self.observed.push((r, v));
    }
}
impl Observer for Fake {
    fn command(&mut self, c: Command) -> deck_hdacheck::Result<()> {
        assert!(!self.stopped);
        assert!(self.now < BUDGET_US);
        assert!(self.writes < 2);
        assert_eq!(
            self.get(4, 2),
            match c {
                Command::MaskIntx => 0,
                Command::EnableMemory => 0x400,
            }
        );
        self.writes += 1;
        self.events.push(Event::Write(c));
        let status = self.get(6, 2);
        let applied = !matches!(self.fault,Fault::BadReadback(n) if n==self.writes)
            && !matches!(self.fault,Fault::WriteError(n,false) if n==self.writes);
        if applied {
            self.put(4, 2, c.value() as u32);
        }
        assert_eq!(
            self.get(6, 2),
            status,
            "command stores must preserve adjacent W1C status"
        );
        if matches!(self.fault, Fault::LateEnable) && c == Command::EnableMemory {
            self.now = BUDGET_US - 100;
            self.cost = 200;
        }
        if matches!(self.fault,Fault::WriteError(n,_) if n==self.writes) {
            return Err(Error::Timeout);
        }
        Ok(())
    }
    fn stop(&mut self) {
        self.stopped = true;
        self.events.push(Event::Stop);
    }
    fn stage(&mut self, s: Stage, _: Option<Facts>) {
        self.events.push(Event::Stage(s));
        match self.fault {
            Fault::AtStage(at, offset, width, value) if at == s => {
                self.put(offset, width, value);
                self.fault = Fault::None;
            }
            Fault::ExpireAtStage(at) if at == s => self.now = BUDGET_US,
            _ => {}
        }
    }
}
#[test]
fn actual_sequence_two_checked_word_stores_then_readonly_reset_snapshot() {
    let mut f = Fake::new(Fault::None);
    let status = f.get(6, 2);
    let r = memory_observe::snapshot(&mut f, identity()).unwrap();
    assert_eq!(f.commands(), [0x400, 0x402]);
    assert_eq!(f.get(4, 2), 0x402);
    assert_eq!(f.get(6, 2), status);
    assert_eq!((r.gctl, r.wakeen, r.statests), (0, 0x40, 0x10));
    assert_eq!(r.active, None);
    let first = f
        .events
        .iter()
        .position(|e| matches!(e, Event::Mmio(_, _)))
        .unwrap();
    assert_eq!(f.events[first], Event::Mmio(8, 4));
    assert!(f.events[..first].contains(&Event::Stage(Stage::MaskConfirmed)));
    assert!(f.events[..first].contains(&Event::Stage(Stage::MemoryConfirmed)));
    assert_eq!(
        f.events
            .iter()
            .filter_map(|e| match e {
                Event::Mmio(at, w) => Some((*at, *w)),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [(8, 4), (0xc, 2), (0xe, 2), (8, 4)]
    );
    f.no_device_traffic_after_stop();
}
#[test]
fn initial_intx_mask_skips_redundant_write() {
    let mut f = Fake::new(Fault::None);
    f.put(4, 2, 0x400);
    memory_observe::snapshot(&mut f, identity()).unwrap();
    assert_eq!(f.commands(), [0x402]);
    f.no_device_traffic_after_stop();
}
#[test]
fn initial_bme_mse_io_or_unknown_command_refuse_without_mutation() {
    for command in [1, 2, 4, 6, 0x40, 0x404] {
        let mut f = Fake::new(Fault::None);
        f.put(4, 2, command);
        assert_eq!(
            memory_observe::snapshot(&mut f, identity()),
            Err(Refusal::Command)
        );
        assert!(f.commands().is_empty());
        assert!(!f.mapped);
        f.no_device_traffic_after_stop();
    }
}
#[test]
fn d3_pme_irq_pending_error_and_link_training_refuse_without_mutation() {
    for (at, value, want) in [
        (0x54, 3, Refusal::Power),
        (0x54, 0x100, Refusal::Power),
        (0x54, 0x8000, Refusal::Power),
        (0xa2, 0x81, Refusal::Interrupt),
        (6, 0x18, Refusal::Interrupt),
        (0x6e, 0x20, Refusal::Pending),
        (0x76, 0x1903, Refusal::Pending),
        (6, 0x8010, Refusal::Status),
        (0x6e, 4, Refusal::Status),
    ] {
        let mut f = Fake::new(Fault::None);
        f.put(at, 2, value);
        assert_eq!(memory_observe::snapshot(&mut f, identity()), Err(want));
        assert!(f.commands().is_empty());
        assert!(!f.mapped);
        f.no_device_traffic_after_stop();
    }
}
#[test]
fn immutable_identity_bar_layout_and_msix_refuse_before_writes() {
    for (at, width, value) in [
        (8, 4, 0x04030001),
        (0x2c, 4, 0),
        (0x10, 4, 0x803c0004),
        (0x48, 1, 0x11),
        (0x66, 2, 0x11),
    ] {
        let mut f = Fake::new(Fault::None);
        f.put(at, width, value);
        assert!(memory_observe::snapshot(&mut f, identity()).is_err());
        assert!(f.commands().is_empty());
        assert!(!f.mapped);
        f.no_device_traffic_after_stop();
    }
}
#[test]
fn second_fresh_capture_catches_msi_change() {
    let mut f = Fake::new(Fault::AtStage(Stage::Captured, 0xa2, 2, 0x81));
    assert_eq!(
        memory_observe::snapshot(&mut f, identity()),
        Err(Refusal::Interrupt)
    );
    assert!(f.commands().is_empty());
    assert!(!f.mapped);
    f.no_device_traffic_after_stop();
}
#[test]
fn pre_mask_capture_after_logging_catches_layout_replacement() {
    let mut f = Fake::new(Fault::AtStage(Stage::MaskRequested, 0x52, 2, 0xf203));
    assert_eq!(
        memory_observe::snapshot(&mut f, identity()),
        Err(Refusal::Changed)
    );
    assert!(f.commands().is_empty());
    assert!(!f.mapped);
    f.no_device_traffic_after_stop();
}
#[test]
fn first_bad_readback_permanently_blocks_mse_and_mapping() {
    let mut f = Fake::new(Fault::BadReadback(1));
    assert_eq!(
        memory_observe::snapshot(&mut f, identity()),
        Err(Refusal::Readback)
    );
    assert_eq!(f.commands(), [0x400]);
    assert!(!f.mapped);
    f.no_device_traffic_after_stop();
}
#[test]
fn second_bad_readback_retains_masked_mseoff_state_without_cleanup() {
    let mut f = Fake::new(Fault::BadReadback(2));
    assert_eq!(
        memory_observe::snapshot(&mut f, identity()),
        Err(Refusal::Readback)
    );
    assert_eq!(f.commands(), [0x400, 0x402]);
    assert_eq!(f.get(4, 2), 0x400);
    assert!(!f.mapped);
    f.no_device_traffic_after_stop();
}
#[test]
fn write_timeouts_whether_or_not_applied_stop_every_device_operation() {
    for count in [1, 2] {
        for applied in [false, true] {
            let mut f = Fake::new(Fault::WriteError(count, applied));
            assert_eq!(
                memory_observe::snapshot(&mut f, identity()),
                Err(Refusal::Read(Error::Timeout))
            );
            assert_eq!(f.writes, count);
            assert!(!f.mapped);
            let last = f
                .events
                .iter()
                .rposition(|e| matches!(e, Event::Write(_)))
                .unwrap();
            assert!(
                f.events[last + 1..]
                    .iter()
                    .all(|e| matches!(e, Event::Stop | Event::Stage(_)))
            );
            f.no_device_traffic_after_stop();
        }
    }
}
#[test]
fn identity_bar_power_msi_or_pending_change_after_mask_never_reaches_mse() {
    for (at, width, value) in [
        (0, 4, 0x16411002),
        (0x10, 4, 0x803c4000),
        (0x54, 2, 3),
        (0xa2, 2, 0x81),
        (0x6e, 2, 0x20),
    ] {
        let mut f = Fake::new(Fault::AtStage(Stage::MaskConfirmed, at, width, value));
        assert!(memory_observe::snapshot(&mut f, identity()).is_err());
        assert_eq!(f.commands(), [0x400]);
        assert!(!f.mapped);
        f.no_device_traffic_after_stop();
    }
}
#[test]
fn pre_mse_check_after_logging_catches_interrupt_drift() {
    let mut f = Fake::new(Fault::AtStage(Stage::MemoryRequested, 6, 2, 0x18));
    assert_eq!(
        memory_observe::snapshot(&mut f, identity()),
        Err(Refusal::Interrupt)
    );
    assert_eq!(f.commands(), [0x400]);
    assert!(!f.mapped);
    f.no_device_traffic_after_stop();
}
#[test]
fn deadlines_at_either_request_do_not_dispatch_late_writes() {
    for (stage, commands) in [
        (Stage::MaskRequested, vec![]),
        (Stage::MemoryRequested, vec![0x400]),
    ] {
        let mut f = Fake::new(Fault::ExpireAtStage(stage));
        assert_eq!(
            memory_observe::snapshot(&mut f, identity()),
            Err(Refusal::Read(Error::Timeout))
        );
        assert_eq!(f.commands(), commands);
        assert!(!f.mapped);
        f.no_device_traffic_after_stop();
    }
}
#[test]
fn single_deadline_is_not_reset_after_memory_decode_enable() {
    let mut f = Fake::new(Fault::LateEnable);
    assert_eq!(
        memory_observe::snapshot(&mut f, identity()),
        Err(Refusal::Read(Error::Timeout))
    );
    assert_eq!(f.commands(), [0x400, 0x402]);
    assert!(!f.mapped);
    f.no_device_traffic_after_stop();
}
#[test]
fn d3_before_mapping_stops_after_two_writes_without_mmio_or_cleanup() {
    let mut f = Fake::new(Fault::AtStage(Stage::MemoryConfirmed, 0x54, 2, 3));
    assert!(memory_observe::snapshot(&mut f, identity()).is_err());
    assert_eq!(f.commands(), [0x400, 0x402]);
    assert!(!f.mapped);
    f.no_device_traffic_after_stop();
}
#[test]
fn bme_msi_or_intx_drift_during_scan_stops_before_next_mmio() {
    for (at, value) in [(4, 0x406), (4, 2), (0xa2, 0x81), (6, 0x18)] {
        let mut f = Fake::new(Fault::ChangeAfterFirstMmio(at, 2, value));
        assert!(memory_observe::snapshot(&mut f, identity()).is_err());
        assert_eq!(
            f.events
                .iter()
                .filter(|e| matches!(e, Event::Mmio(_, _)))
                .count(),
            1
        );
        assert!(f.mapped);
        assert_eq!(f.commands(), [0x400, 0x402]);
        f.no_device_traffic_after_stop();
    }
}
#[test]
fn mmio_error_retains_mapping_and_current_command_no_cleanup_store() {
    let mut f = Fake::new(Fault::MmioError);
    assert_eq!(
        memory_observe::snapshot(&mut f, identity()),
        Err(Refusal::Read(Error::Transport))
    );
    assert!(f.mapped);
    assert_eq!(f.get(4, 2), 0x402);
    assert_eq!(f.commands(), [0x400, 0x402]);
    f.no_device_traffic_after_stop();
}
#[test]
fn success_does_not_claim_active_engines_inactive() {
    let mut f = Fake::new(Fault::None);
    f.bar[8] = 1;
    f.bar[0] = 1;
    f.bar[1] = 0x11;
    f.bar[3] = 1;
    f.bar[0x4c] = 3;
    f.bar[0x5c] = 7;
    f.bar[0x80] = 0x1e;
    let r = memory_observe::snapshot(&mut f, identity())
        .unwrap()
        .active
        .unwrap();
    assert_eq!((r.corbctl, r.rirbctl, r.stream_controls[0]), (3, 7, 0x1e));
    assert_eq!(f.commands(), [0x400, 0x402]);
    f.no_device_traffic_after_stop();
}
#[test]
fn unknown_auxiliary_engines_still_refuse_after_decode_without_cleanup() {
    let mut f = Fake::new(Fault::None);
    f.bar[8] = 1;
    f.bar[0] = 1;
    f.bar[1] = 0x11;
    f.bar[3] = 1;
    f.bar[0x15] = 7;
    assert_eq!(
        memory_observe::snapshot(&mut f, identity()),
        Err(Refusal::Read(Error::AuxiliaryEngines))
    );
    assert!(f.mapped);
    assert_eq!(f.get(4, 2), 0x402);
    assert_eq!(f.commands(), [0x400, 0x402]);
    f.no_device_traffic_after_stop();
}
