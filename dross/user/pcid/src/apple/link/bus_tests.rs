//! Uses the actual fixed-bus Engine and RMW helper; never a hardware backend.
use super::*;
use crate::apple::{self, ReadHost};

struct BusModel {
    core: Model,
    root: [u32; 16],
    cfg: Vec<(u16, u16)>,
    stores: usize,
    changed_rmw: Option<u32>,
    corrupt_readback: u32,
    mutation: Option<usize>,
    late_config: Option<(usize, u64)>,
}
impl BusModel {
    fn new() -> Self {
        let mut core = Model::new();
        core.words[Register::MsiConfig as usize] = 0x12340000;
        core.routes[7] = 0x01234567; // Preserve invalid/reserved raw state too.
        let mut root = [0; 16];
        root[0] = 0x100c106b;
        root[1] = 0x00100003; // I/O and memory bits are not changed.
        root[2] = 0x06040001;
        root[3] = 0x00010000;
        root[4] = 0x12300000;
        root[5] = 0x45600000;
        root[6] = 0xa5000000;
        Self {
            core,
            root,
            cfg: Vec::new(),
            stores: 0,
            changed_rmw: None,
            corrupt_readback: 0,
            mutation: None,
            late_config: None,
        }
    }
    fn linked() -> Engine<Self> {
        let mut engine = Engine::new(Self::new());
        engine.bring_up(MAX_RUN_NS).unwrap();
        engine
    }
}
impl Hardware for BusModel {
    fn now(&mut self) -> u64 {
        self.core.now()
    }
    fn wait_until(&mut self, deadline: u64) -> Result<(), Fault> {
        self.core.wait_until(deadline)
    }
    fn read(&mut self, register: Register) -> Result<u32, Fault> {
        if register == Register::RootBusNumbers {
            self.core.check()?;
            Ok(self.root[6])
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
        let mut io = ActionModel::new(self.changed_rmw.unwrap_or(self.root[6]));
        io.now = self.core.now;
        io.corrupt = self.corrupt_readback;
        let result = execute_action(&mut io, action, deadline, clock);
        self.core.now = io.now;
        self.stores += io.writes;
        if io.writes != 0 {
            self.root[6] = io.word;
            self.core.event(Event::Write(action));
            match self.mutation {
                Some(0) => self.root[1] ^= 1,
                Some(1) => self.root[4] ^= 0x1000,
                Some(2) => self.root[5] ^= 0x1000,
                Some(3) => self.core.words[Register::MsiConfig as usize] ^= 1,
                Some(4) => self.core.routes[7] ^= 1,
                Some(5) => self.root[1] ^= 1 << 31, // Status is not COMMAND.
                _ => (),
            }
        }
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
impl ReadHost for BusModel {
    fn port32(&mut self, offset: u16) -> Result<u32, apple::Error> {
        let register = match offset {
            apple::APPCLK => Register::AppClock,
            apple::STATUS => Register::Status,
            apple::RESET => Register::Reset,
            apple::LINKSTS => Register::LinkStatus,
            _ => return Err(apple::Error::Scope),
        };
        self.core.read(register).map_err(|_| apple::Error::Read)
    }
    fn config32(&mut self, bdf: u16, offset: u16) -> Result<u32, apple::Error> {
        apple::config_offset(offset)?;
        if apple::PortState::read(self)?.block().is_some() {
            return Err(apple::Error::LinkChanged);
        }
        self.cfg.push((bdf, offset));
        if let Some((at, now)) = self.late_config {
            if self.cfg.len() == at {
                self.core.now = now;
            }
        }
        let index = offset as usize / 4;
        match bdf {
            apple::ROOT_BDF => self.root.get(index).copied().ok_or(apple::Error::Scope),
            apple::WIFI_BDF | apple::BT_BDF => Ok(match index {
                0 => {
                    if bdf == apple::WIFI_BDF {
                        0x443314e4
                    } else {
                        0x5f7114e4
                    }
                }
                _ => 0,
            }),
            _ => Err(apple::Error::Scope),
        }
    }
}

#[test]
fn fixed_bus_assignment_precedes_endpoint_inventory_and_preserves_controls() {
    let mut e = BusModel::linked();
    assert_eq!(e.inventory(), Err(apple::Error::Scope));
    let before = e.hardware.root;
    let proof = e.number_root_bus(MAX_RUN_NS).unwrap();
    assert!(proof.assigned);
    assert_eq!(proof.before.words, before);
    assert_eq!(proof.after.words[6], 0xa5010100);
    assert_eq!(proof.after.command(), proof.before.command());
    assert_eq!(proof.after.words[4..6], proof.before.words[4..6]);
    assert_eq!(proof.msi_config, 0x12340000);
    assert_eq!(proof.routes[7], 0x01234567);
    assert_eq!(e.hardware.stores, 1);
    assert_eq!(e.phase(), Phase::Numbered);
    assert_eq!(e.hardware.cfg.len(), 32);
    assert!(
        e.hardware
            .cfg
            .iter()
            .all(|&(bdf, _)| bdf == apple::ROOT_BDF)
    );
    assert!(e.inventory().unwrap().wifi.is_some());
    assert!(
        e.hardware
            .cfg
            .iter()
            .any(|&(bdf, _)| bdf == apple::WIFI_BDF)
    );
    let count = e.hardware.cfg.len();
    assert_eq!(
        e.number_root_bus(MAX_RUN_NS).unwrap_err().fault,
        Fault::Reused
    );
    assert_eq!(e.hardware.cfg.len(), count);
}

#[test]
fn fixed_bus_already_canonical_is_observed_without_a_store() {
    let mut e = BusModel::linked();
    e.hardware.root[6] |= ROOT_BUS_NUMBERS;
    let proof = e.number_root_bus(MAX_RUN_NS).unwrap();
    assert!(!proof.assigned);
    assert_eq!(proof.before.words, proof.after.words);
    assert_eq!(e.hardware.stores, 0);
}

#[test]
fn changed_root_after_bus_proof_is_refused_before_any_endpoint_read() {
    for (index, value) in [(0, 0x100d106b), (1, 4), (6, 0x00040100)] {
        let mut e = BusModel::linked();
        e.number_root_bus(MAX_RUN_NS).unwrap();
        e.hardware.root[index] = value;
        assert_eq!(e.inventory(), Err(apple::Error::BridgeBus));
        assert!(
            e.hardware
                .cfg
                .iter()
                .all(|&(bdf, _)| bdf == apple::ROOT_BDF)
        );
        assert_eq!(e.hardware.stores, 1);
    }
}

#[test]
fn wrong_bridge_or_noncanonical_bus_tuple_never_gets_a_store_or_endpoint_read() {
    for (index, value) in [
        (0, 0x100d106b),
        (0, 0x100c14e4),
        (2, 0x03000001),
        (3, 0),
        (1, 4),
        (6, 1),
        (6, 0x00010200),
        (6, 0x00020100),
    ] {
        let mut e = BusModel::linked();
        e.hardware.root[index] = value;
        let failure = e.number_root_bus(MAX_RUN_NS).unwrap_err();
        assert_eq!(failure.fault, Fault::Bridge, "{index}:{value:#x}");
        assert!(failure.retained);
        assert_eq!(e.hardware.stores, 0);
        assert!(
            e.hardware
                .cfg
                .iter()
                .all(|&(bdf, _)| bdf == apple::ROOT_BDF)
        );
        assert_eq!(e.inventory(), Err(apple::Error::Scope));
    }
    let mut e = Engine::new(BusModel::new());
    assert_eq!(
        e.number_root_bus(MAX_RUN_NS).unwrap_err().fault,
        Fault::Reused
    );
    assert!(e.hardware.cfg.is_empty());
}

#[test]
fn bus_store_rechecks_exact_snapshot_and_retains_failed_readback() {
    for word in [0xa6000000, 0xa5010100] {
        let mut e = BusModel::linked();
        e.hardware.changed_rmw = Some(word);
        assert_eq!(
            e.number_root_bus(MAX_RUN_NS).unwrap_err().fault,
            Fault::Bridge
        );
        assert_eq!(e.hardware.stores, 0);
    }
    for bit in [1, 1 << 8, 1 << 16, 1 << 24] {
        let mut e = BusModel::linked();
        e.hardware.corrupt_readback = bit;
        assert_eq!(
            e.number_root_bus(MAX_RUN_NS).unwrap_err().fault,
            Fault::Readback
        );
        assert_eq!(e.hardware.stores, 1);
        assert_eq!(e.hardware.root[6], 0xa5010100, "no guessed rollback");
        assert_eq!(e.inventory(), Err(apple::Error::Scope));
    }
}

#[test]
fn bus_preservation_audit_blocks_changed_command_bar_msi_or_requester_route() {
    for mutation in 0..5 {
        let mut e = BusModel::linked();
        e.hardware.mutation = Some(mutation);
        let failed = e.number_root_bus(MAX_RUN_NS).unwrap_err();
        assert!(failed.retained);
        assert_eq!(e.hardware.stores, 1);
        assert_eq!(
            failed.fault,
            if mutation == 4 {
                Fault::LiveRoute
            } else {
                Fault::Bridge
            }
        );
        assert_eq!(e.inventory(), Err(apple::Error::Scope));
    }
    let mut e = BusModel::linked();
    e.hardware.mutation = Some(5);
    e.number_root_bus(MAX_RUN_NS).unwrap(); // PCI status may evolve independently.
}

#[test]
fn bus_read_deadline_and_regression_use_the_original_sticky_history() {
    let mut e = BusModel::linked();
    assert_eq!(
        e.number_root_bus(MAX_RUN_NS + 1).unwrap_err().fault,
        Fault::Deadline
    );
    assert!(e.hardware.cfg.is_empty());
    assert_eq!(
        e.hardware.stores, 0,
        "the caller cannot rebase the original deadline"
    );
    for expired in [false, true] {
        let mut e = BusModel::linked();
        e.hardware.late_config = Some((8, if expired { MAX_RUN_NS } else { 0 }));
        assert_eq!(
            e.number_root_bus(MAX_RUN_NS).unwrap_err().fault,
            if expired {
                Fault::Deadline
            } else {
                Fault::Clock
            }
        );
        assert_eq!(e.hardware.stores, 0);
        assert_eq!(e.hardware.cfg.len(), 8);
        assert_eq!(e.inventory(), Err(apple::Error::Scope));
    }
}

#[test]
fn fixed_bus_write_preserves_every_latency_byte_and_has_one_exact_address() {
    let action = Action::NumberRootBus { before: 0 };
    assert_eq!(action.register().location(), (Page::Root, 0x18));
    for latency in 0..=255 {
        let before = latency << 24;
        let action = Action::NumberRootBus { before };
        let mut io = ActionModel::new(before);
        let out = execute_action(&mut io, action, 1000, &mut ClockGuard::new()).unwrap();
        assert_eq!(out.actual, before | ROOT_BUS_NUMBERS);
        assert_eq!(io.writes, 1);
    }
    for stage in 0..4 {
        let mut io = ActionModel::new(0);
        match stage {
            0 => io.first_read_time = Some(1000),
            1 => io.fence_time = Some(1000),
            2 => io.write_time = Some(1000),
            3 => io.last_read_time = Some(1000),
            _ => unreachable!(),
        }
        assert_eq!(
            execute_action(&mut io, action, 1000, &mut ClockGuard::new()),
            Err(Fault::Deadline)
        );
        assert_eq!(io.writes, usize::from(stage >= 2));
    }
}
