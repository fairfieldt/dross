//! CPU safety tests only. The deterministic register model is never a native backend.
use super::*;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Pcie,
    Assert,
    Radio,
    RadioOff,
    Deassert,
    Write(Action),
    Read(Register),
}
struct Model {
    now: u64,
    words: [u32; 11],
    /// Power cycle: the link bit keeps the old link; LTSSM starts that do not train.
    stale_link: bool,
    missed_starts: usize,
    routes: [u32; RID2SID_ENTRIES],
    gpio: GpioState,
    radio: RadioState,
    events: Vec<(u64, Event)>,
    ack_delay: u64,
    link_delay: u64,
    ack0: u64,
    ack1: u64,
    link: u64,
    call: usize,
    fail: Option<usize>,
    bad_reset_receipt: bool,
    short_wait: bool,
    late_route: bool,
    route_reads: usize,
    lost_gpio_bank: bool,
    gpio_reads: usize,
    link_on_power: bool,
    regress_read: bool,
    regress_radio: bool,
}
impl Model {
    fn new() -> Self {
        let mut words = [0; 11];
        words[Register::AppClock as usize] = 0x100101;
        words[Register::Status as usize] = 1;
        words[Register::Reset as usize] = 1;
        words[Register::PhyConfig as usize] = 0x80000000;
        Self {
            now: 1,
            words,
            stale_link: false,
            missed_starts: 0,
            routes: [0; RID2SID_ENTRIES],
            gpio: GpioState {
                bank_active_stable: true,
                asserted: false,
            },
            radio: RadioState {
                output: true,
                high: false,
            },
            events: Vec::new(),
            ack_delay: 2_000_000,
            link_delay: 3_000_000,
            ack0: u64::MAX,
            ack1: u64::MAX,
            link: u64::MAX,
            call: 0,
            fail: None,
            bad_reset_receipt: false,
            short_wait: false,
            late_route: false,
            route_reads: 0,
            lost_gpio_bank: false,
            gpio_reads: 0,
            link_on_power: false,
            regress_read: false,
            regress_radio: false,
        }
    }
    fn check(&mut self) -> Result<(), Fault> {
        self.call += 1;
        if self.fail == Some(self.call) {
            Err(Fault::Transport)
        } else {
            Ok(())
        }
    }
    fn event(&mut self, event: Event) {
        self.events.push((self.now, event));
    }
    fn mutated(&self) -> bool {
        self.events.iter().any(|(_, e)| {
            matches!(
                e,
                Event::Pcie | Event::Assert | Event::Radio | Event::Deassert | Event::Write(_)
            )
        })
    }
    fn actions(&self) -> Vec<Action> {
        self.events
            .iter()
            .filter_map(|(_, e)| {
                if let Event::Write(a) = e {
                    Some(*a)
                } else {
                    None
                }
            })
            .collect()
    }
}
impl Hardware for Model {
    fn now(&mut self) -> u64 {
        self.now
    }
    fn wait_until(&mut self, until: u64) -> Result<(), Fault> {
        self.check()?;
        if !self.short_wait {
            self.now = until;
        }
        Ok(())
    }
    fn read(&mut self, r: Register) -> Result<u32, Fault> {
        self.check()?;
        if self.regress_read {
            self.now = self.now.saturating_sub(1);
        }
        self.event(Event::Read(r));
        if self.now >= self.ack0 {
            self.words[Register::PhyConfig as usize] |= 4;
        }
        if self.now >= self.ack1 {
            self.words[Register::PhyConfig as usize] |= 8;
        }
        if self.now >= self.link {
            self.words[Register::LinkStatus as usize] = 1;
            self.words[Register::Interrupts as usize] |= LINK_UP_EVENT;
            self.link = u64::MAX;
        }
        Ok(self.words[r as usize])
    }
    fn route(&mut self, index: usize) -> Result<u32, Fault> {
        self.check()?;
        self.route_reads += 1;
        if self.late_route && self.route_reads > RID2SID_ENTRIES && index == 0 {
            return Ok(1 << 31);
        }
        self.routes.get(index).copied().ok_or(Fault::Hardware)
    }
    fn write(&mut self, a: Action, deadline: u64, clock: &mut ClockGuard) -> Result<(), Fault> {
        clock.observe(self.now, deadline)?;
        self.event(Event::Write(a));
        let r = a.register() as usize;
        self.words[r] = a.apply(self.words[r]);
        match a {
            Action::RequestRef0 => self.ack0 = self.now.saturating_add(self.ack_delay),
            Action::RequestRef1 => self.ack1 = self.now.saturating_add(self.ack_delay),
            Action::StartLtssm if self.missed_starts > 0 => self.missed_starts -= 1,
            Action::StartLtssm => self.link = self.now.saturating_add(self.link_delay),
            Action::StopLtssm => {
                self.link = u64::MAX;
                if self.words[Register::LinkStatus as usize] & 1 != 0 {
                    self.words[Register::Interrupts as usize] |= 1 << 14;
                }
                if !self.stale_link {
                    self.words[Register::LinkStatus as usize] = 0;
                }
            }
            // Write one to clear.
            Action::ClearLinkEvents => self.words[r] = 0,
            _ => (),
        }
        // A failed store is injected after its possible effect, not before it.
        let result = self.check();
        clock.observe(self.now, deadline)?;
        result
    }
    fn gpio_state(&mut self, _: u64) -> Result<GpioState, Fault> {
        self.check()?;
        self.gpio_reads += 1;
        if self.lost_gpio_bank && self.gpio_reads > 1 {
            self.gpio.bank_active_stable = false;
        }
        Ok(self.gpio)
    }
    fn radio_state(&mut self, _: u64) -> Result<RadioState, Fault> {
        self.check()?;
        Ok(self.radio)
    }
    fn ensure_pcie_on(&mut self, _: u64) -> Result<(), Fault> {
        self.event(Event::Pcie);
        if self.link_on_power {
            self.words[Register::LinkStatus as usize] = 1;
        }
        self.check()
    }
    fn assert_reset(&mut self, _: u64) -> Result<GpioState, Fault> {
        self.event(Event::Assert);
        self.gpio.asserted = true;
        self.check()?;
        Ok(if self.bad_reset_receipt {
            GpioState {
                asserted: false,
                ..self.gpio
            }
        } else {
            self.gpio
        })
    }
    fn ensure_radio_on(&mut self, _: u64) -> Result<RadioState, Fault> {
        assert!(self.gpio.asserted);
        self.event(Event::Radio);
        self.radio.high = true;
        if self.regress_radio {
            self.now = self.now.saturating_sub(1);
        }
        self.check()?;
        Ok(self.radio)
    }
    fn ensure_radio_off(&mut self, _: u64) -> Result<RadioState, Fault> {
        assert!(self.gpio.asserted && self.words[Register::Ltssm as usize] == 0);
        self.event(Event::RadioOff);
        self.radio.high = false;
        self.check()?;
        Ok(self.radio)
    }
    fn deassert_reset(&mut self, _: u64) -> Result<GpioState, Fault> {
        self.event(Event::Deassert);
        self.gpio.asserted = false;
        self.check()?;
        Ok(self.gpio)
    }
}

#[test]
fn actual_clock_observation_and_both_perst_delays_precede_link_proof() {
    let mut e = Engine::new(Model::new());
    let observation = e.bring_up(MAX_RUN_NS).unwrap();
    assert_eq!(observation.after.block(), None);
    assert!(e.retained());
    assert_eq!(e.phase(), Phase::Complete);
    let events = &e.hardware.events;
    let at = |event| events.iter().find(|(_, value)| *value == event).unwrap().0;
    assert!(at(Event::Deassert) - at(Event::Radio) >= RESET_HOLD_NS);
    assert!(at(Event::Write(Action::StartLtssm)) - at(Event::Deassert) >= CONFIG_WAIT_NS);
    assert!(
        observation.finished_ns - at(Event::Write(Action::StartLtssm)) >= e.hardware.link_delay
    );
    assert_eq!(
        e.hardware.actions(),
        [
            Action::EnableAppClock,
            Action::AccessPhy,
            Action::RequestRef0,
            Action::RequestRef1,
            Action::FinishPhyAccess,
            Action::EnablePhyRef,
            Action::EnablePortRef,
            Action::ReleasePortReset,
            Action::AllowRefClockGating,
            Action::AllowAppClockGating,
            Action::StartLtssm,
        ]
    );
    let count = e.hardware.events.len();
    assert_eq!(e.bring_up(MAX_RUN_NS).unwrap_err().fault, Fault::Reused);
    assert_eq!(e.hardware.events.len(), count);
}

#[test]
fn live_or_unsupported_preconditions_make_no_mutation_attempt() {
    for case in 0..8 {
        let mut h = Model::new();
        match case {
            0 => h.words[Register::LinkStatus as usize] = 1,
            1 => h.words[Register::LinkStatus as usize] = 4,
            2 => h.routes[0] = 1 << 31,
            3 => h.routes[63] = (1 << 31) | 0x101,
            4 => h.gpio.bank_active_stable = false,
            5 => h.radio.output = false,
            6 => h.words[Register::Status as usize] = 0,
            7 => h.words[Register::Status as usize] = u32::MAX,
            _ => unreachable!(),
        }
        let mut e = Engine::new(h);
        let failed = e.bring_up(MAX_RUN_NS).unwrap_err();
        assert!(!failed.retained, "{case}");
        assert!(!e.hardware.mutated(), "{case}");
    }
}

#[test]
fn failed_reset_receipt_never_enables_clock_or_radio() {
    let mut h = Model::new();
    h.bad_reset_receipt = true;
    let mut e = Engine::new(h);
    let failed = e.bring_up(MAX_RUN_NS).unwrap_err();
    assert_eq!(failed.phase, Phase::AssertReset);
    assert_eq!(failed.fault, Fault::Reset);
    assert!(failed.retained);
    assert!(e.hardware.actions().is_empty());
    assert!(!e.hardware.events.iter().any(|(_, v)| *v == Event::Radio));
}

#[test]
fn every_injected_io_failure_stops_without_retry_or_rollback() {
    let mut good = Engine::new(Model::new());
    good.bring_up(MAX_RUN_NS).unwrap();
    let calls = good.hardware.call;
    for call in 1..=calls {
        let mut h = Model::new();
        h.fail = Some(call);
        let mut e = Engine::new(h);
        let failed = e
            .bring_up(MAX_RUN_NS)
            .expect_err("injected transport fault");
        assert_eq!(failed.fault, Fault::Transport);
        assert_eq!(failed.retained, e.hardware.mutated(), "call {call}");
        assert_eq!(e.hardware.call, call);
        let n = e.hardware.events.len();
        assert_eq!(e.bring_up(MAX_RUN_NS).unwrap_err().fault, Fault::Reused);
        assert_eq!(e.hardware.events.len(), n);
    }
}

#[test]
fn source_ack_and_link_deadlines_never_retry_reset_or_start() {
    for ack in [true, false] {
        let mut h = Model::new();
        if ack {
            h.ack_delay = ACK_NS;
        } else {
            h.link_delay = LINK_NS;
        }
        let mut e = Engine::new(h);
        let failure = e.bring_up(MAX_RUN_NS).unwrap_err();
        assert_eq!(failure.fault, Fault::Deadline);
        assert!(failure.retained);
        let actions = e.hardware.actions();
        assert_eq!(
            actions.iter().filter(|&&a| a == Action::StartLtssm).count(),
            usize::from(!ack)
        );
        assert_eq!(
            e.hardware
                .events
                .iter()
                .filter(|(_, x)| *x == Event::Assert)
                .count(),
            1
        );
    }
}

#[test]
fn invalid_deadline_and_broken_wait_cannot_be_success() {
    for deadline in [0, u64::MAX, MAX_RUN_NS + 2] {
        let mut e = Engine::new(Model::new());
        assert_eq!(e.bring_up(deadline).unwrap_err().fault, Fault::Deadline);
        assert!(!e.retained());
        assert!(!e.hardware.mutated());
    }
    let mut h = Model::new();
    h.short_wait = true;
    let mut e = Engine::new(h);
    let failed = e.bring_up(MAX_RUN_NS).unwrap_err();
    assert_eq!(failed.fault, Fault::Hardware);
    assert!(failed.retained);
}

#[test]
fn descriptor_ceiling_accepts_only_fixed_rw_and_ro_grants() {
    for window in WINDOWS {
        let resource_info = [
            8,
            if window.writable { 0x33 } else { 0x31 },
            PAGE_BYTES,
            2,
            0,
            window.base,
        ];
        let memory_info = [
            1,
            if window.writable { 0x3b } else { 0x39 },
            PAGE_BYTES,
            0,
            0,
            0,
        ];
        assert!(resource(&resource_info, window));
        assert!(memory(&memory_info, window));
        for (index, value) in [
            (0, 1),
            (1, resource_info[1] | 4),
            (1, resource_info[1] ^ 2),
            (2, PAGE_BYTES * 2),
            (3, 1),
            (5, window.base + PAGE_BYTES),
        ] {
            let mut bad = resource_info;
            bad[index] = value;
            assert!(!resource(&bad, window));
        }
        for (index, value) in [
            (0, 8),
            (1, memory_info[1] | 4),
            (1, memory_info[1] ^ 2),
            (2, PAGE_BYTES * 2),
        ] {
            let mut bad = memory_info;
            bad[index] = value;
            assert!(!memory(&bad, window));
        }
        // Every grant carries DUPLICATE: init gives each start of the owner its own copy.
        let mut bad = resource_info;
        bad[1] &= !0x20;
        assert!(!resource(&bad, window), "grant without DUP");
    }
}

#[test]
fn new_route_and_lost_gpio_prerequisite_prevent_later_exposure() {
    let mut h = Model::new();
    h.late_route = true;
    let mut e = Engine::new(h);
    let failure = e.bring_up(MAX_RUN_NS).unwrap_err();
    assert_eq!(failure.fault, Fault::LiveRoute);
    assert!(!failure.retained);
    assert!(!e.hardware.mutated());

    let mut h = Model::new();
    h.lost_gpio_bank = true;
    let mut e = Engine::new(h);
    let failure = e.bring_up(MAX_RUN_NS).unwrap_err();
    assert_eq!(failure.fault, Fault::Reset);
    assert_eq!(failure.phase, Phase::DeassertReset);
    assert!(failure.retained);
    assert!(!e.hardware.actions().contains(&Action::ReleasePortReset));
    assert!(!e.hardware.actions().contains(&Action::StartLtssm));
    assert!(!e.hardware.events.iter().any(|(_, v)| *v == Event::Deassert));
}

#[test]
fn link_that_appears_after_power_request_is_not_reset_or_adopted() {
    let mut h = Model::new();
    h.link_on_power = true;
    let mut e = Engine::new(h);
    let failure = e.bring_up(MAX_RUN_NS).unwrap_err();
    assert_eq!(
        (failure.phase, failure.fault, failure.retained),
        (Phase::Power, Fault::LiveLink, true)
    );
    assert!(e.hardware.actions().is_empty());
    assert!(
        !e.hardware
            .events
            .iter()
            .any(|(_, value)| *value == Event::Assert)
    );
}

#[test]
fn caller_clock_regression_inside_read_or_owner_call_never_rebases_hold() {
    for after_mutation in [false, true] {
        let mut h = Model::new();
        h.regress_read = !after_mutation;
        h.regress_radio = after_mutation;
        let mut e = Engine::new(h);
        let failed = e.bring_up(MAX_RUN_NS).unwrap_err();
        assert_eq!(failed.fault, Fault::Clock);
        assert_eq!(failed.retained, after_mutation);
        assert!(!e.hardware.actions().contains(&Action::AccessPhy));
        if !after_mutation {
            assert!(!e.hardware.mutated());
        }
    }
}

struct ActionModel {
    now: u64,
    word: u32,
    reads: usize,
    writes: usize,
    first_read_time: Option<u64>,
    write_time: Option<u64>,
    last_read_time: Option<u64>,
    corrupt: u32,
    all_ones: bool,
    now_calls: usize,
    clock_edge: Option<(usize, u64)>,
    fence_time: Option<u64>,
}
impl ActionModel {
    fn new(word: u32) -> Self {
        Self {
            now: 100,
            word,
            reads: 0,
            writes: 0,
            first_read_time: None,
            write_time: None,
            last_read_time: None,
            corrupt: 0,
            all_ones: false,
            now_calls: 0,
            clock_edge: None,
            fence_time: None,
        }
    }
}
impl ActionIo for ActionModel {
    fn prepare_store(&mut self) -> Result<(), Fault> {
        if let Some(now) = self.fence_time {
            self.now = now;
        }
        Ok(())
    }
    fn now(&mut self) -> u64 {
        self.now_calls += 1;
        if let Some((at, now)) = self.clock_edge {
            if at == self.now_calls {
                self.now = now;
            }
        }
        self.now
    }
    fn read(&mut self) -> Result<u32, Fault> {
        self.reads += 1;
        if self.reads == 1 {
            if let Some(now) = self.first_read_time {
                self.now = now;
            }
            Ok(self.word)
        } else {
            if let Some(now) = self.last_read_time {
                self.now = now;
            }
            Ok(if self.all_ones {
                u32::MAX
            } else {
                self.word ^ self.corrupt
            })
        }
    }
    fn write(&mut self, value: u32) -> Result<(), Fault> {
        self.word = value;
        self.writes += 1;
        if let Some(now) = self.write_time {
            self.now = now;
        }
        Ok(())
    }
}

#[test]
fn actual_rmw_boundary_refuses_late_or_regressed_read_before_store() {
    for time in [99, 1000] {
        let mut io = ActionModel::new(0);
        io.first_read_time = Some(time);
        let mut clock = ClockGuard::new();
        clock.observe(100, 1000).unwrap();
        let expected = if time < 100 {
            Fault::Clock
        } else {
            Fault::Deadline
        };
        assert_eq!(
            execute_action(&mut io, Action::EnableAppClock, 1000, &mut clock),
            Err(expected)
        );
        assert_eq!(io.writes, 0);
        io.now = 200;
        assert_eq!(
            execute_action(&mut io, Action::EnableAppClock, 2000, &mut clock),
            Err(expected)
        );
        assert_eq!(io.writes, 0, "expired/regressed history cannot be rebased");
    }
    let mut io = ActionModel::new(u32::MAX);
    assert_eq!(
        execute_action(&mut io, Action::StartLtssm, 1000, &mut ClockGuard::new()),
        Err(Fault::Readback)
    );
    assert_eq!(io.writes, 0);
    for time in [99, 1000] {
        let mut io = ActionModel::new(0);
        io.clock_edge = Some((4, time));
        let expected = if time < 100 {
            Fault::Clock
        } else {
            Fault::Deadline
        };
        assert_eq!(
            execute_action(
                &mut io,
                Action::EnableAppClock,
                1000,
                &mut ClockGuard::new()
            ),
            Err(expected)
        );
        assert_eq!(io.writes, 0, "the final pre-store checkpoint is mandatory");
    }
    let mut io = ActionModel::new(0);
    io.fence_time = Some(1000);
    assert_eq!(
        execute_action(
            &mut io,
            Action::EnableAppClock,
            1000,
            &mut ClockGuard::new()
        ),
        Err(Fault::Deadline)
    );
    assert_eq!(
        io.writes, 0,
        "a delayed pre-store fence precedes the final time check"
    );
}

#[test]
fn actual_rmw_boundary_retains_uncertainty_after_late_store_or_readback() {
    for at_readback in [false, true] {
        let mut io = ActionModel::new(0);
        if at_readback {
            io.last_read_time = Some(1000);
        } else {
            io.write_time = Some(1000);
        }
        let mut clock = ClockGuard::new();
        assert_eq!(
            execute_action(&mut io, Action::EnableAppClock, 1000, &mut clock),
            Err(Fault::Deadline)
        );
        assert_eq!(io.writes, 1);
        assert_eq!(io.word, 1, "the possible effect is never rolled back");
        io.now = 200;
        assert_eq!(
            execute_action(&mut io, Action::AccessPhy, 2000, &mut clock),
            Err(Fault::Deadline)
        );
        assert_eq!(io.writes, 1);
    }
}

#[test]
fn action_readbacks_validate_known_controls_without_assuming_status_stability() {
    for action in [
        Action::EnableAppClock,
        Action::AccessPhy,
        Action::RequestRef0,
        Action::RequestRef1,
        Action::FinishPhyAccess,
        Action::EnablePhyRef,
        Action::EnablePortRef,
        Action::ReleasePortReset,
        Action::AllowRefClockGating,
        Action::AllowAppClockGating,
    ] {
        let mut io = ActionModel::new(0x101);
        io.corrupt = 1 << action.stable_mask().trailing_zeros();
        assert_eq!(
            execute_action(&mut io, action, 1000, &mut ClockGuard::new()),
            Err(Fault::Readback)
        );
        assert_eq!(io.writes, 1);
    }
    let mut io = ActionModel::new(1);
    io.corrupt = 1; // RequestRef1 must preserve existing REQ0.
    assert_eq!(
        execute_action(&mut io, Action::RequestRef1, 1000, &mut ClockGuard::new()),
        Err(Fault::Readback)
    );
    let mut io = ActionModel::new(0);
    io.corrupt = 4 | 8; // Actual PHY ACK bits may change.
    assert!(execute_action(&mut io, Action::RequestRef0, 1000, &mut ClockGuard::new()).is_ok());
    let mut io = ActionModel::new(0);
    io.corrupt = 1; // No assumed START persistence.
    assert_eq!(
        execute_action(&mut io, Action::StartLtssm, 1000, &mut ClockGuard::new())
            .unwrap()
            .actual,
        0
    );
    let mut io = ActionModel::new(0);
    io.all_ones = true;
    assert_eq!(
        execute_action(&mut io, Action::StartLtssm, 1000, &mut ClockGuard::new()),
        Err(Fault::Readback)
    );
}

#[path = "bars_tests.rs"]
mod bars;
#[path = "bus_tests.rs"]
mod bus;

#[test]
fn power_cycles_repeat_after_bring_up_with_cold_reset_timing() {
    let mut model = Model::new();
    Engine::new(&mut model).bring_up(model_deadline()).unwrap();
    for _ in 0..3 {
        let first = model.events.len();
        let deadline = model.now + MAX_RUN_NS;
        let mut off = Engine::new(&mut model);
        off.power_off(deadline).unwrap();
        assert_eq!(off.power_off(deadline).unwrap_err().fault, Fault::Reused);
        let deadline = model.now + MAX_RUN_NS;
        let took = Engine::new(&mut model).relink(deadline).unwrap();
        assert!(took >= RESET_HOLD_NS + CONFIG_WAIT_NS + model.link_delay);
        let cycle: Vec<_> = model.events[first..].iter().filter(|(_, e)| !matches!(e, Event::Read(_))).copied().collect();
        let kinds: Vec<_> = cycle.iter().map(|(_, e)| *e).collect();
        assert_eq!(kinds, [
            Event::Assert,
            Event::Write(Action::StopLtssm),
            Event::RadioOff,
            Event::Radio,
            Event::Deassert,
            Event::Write(Action::StopLtssm),
            Event::Write(Action::ClearLinkEvents),
            Event::Write(Action::StartLtssm),
            Event::Write(Action::ClearLinkEvents),
        ]);
        let at = |event| cycle.iter().find(|(_, value)| *value == event).unwrap().0;
        assert!(at(Event::Deassert) - at(Event::Radio) >= RESET_HOLD_NS);
        assert!(at(Event::Write(Action::StartLtssm)) - at(Event::Deassert) >= CONFIG_WAIT_NS);
        // The functions get 100 ms after the link-up event.
        assert!(model.now - at(Event::Write(Action::StartLtssm)) >= model.link_delay + CONFIG_WAIT_NS);
        assert!(model.radio.high && !model.gpio.asserted);
        assert_eq!(model.words[Register::LinkStatus as usize] & 5, 1);
        // PORT_PERST_OFF stays set: the root complex keeps its configuration.
        assert_eq!(model.words[Register::Reset as usize] & 1, 1);
    }
}

#[test]
fn relink_refuses_without_the_endpoint_held_in_reset() {
    let mut model = Model::new();
    Engine::new(&mut model).bring_up(model_deadline()).unwrap();
    let before = model.events.len();
    let deadline = model.now + MAX_RUN_NS;
    let failure = Engine::new(&mut model).relink(deadline).unwrap_err();
    assert_eq!(failure.fault, Fault::Reset);
    assert!(!model.events[before..].iter().any(|(_, e)| matches!(e, Event::Radio | Event::Write(_))));
}

fn model_deadline() -> u64 {
    MAX_RUN_NS
}

#[test]
fn relink_waits_for_a_fresh_link_up_event_not_the_stale_link_bit() {
    let mut model = Model::new();
    Engine::new(&mut model).bring_up(model_deadline()).unwrap();
    model.stale_link = true;
    let deadline = model.now + MAX_RUN_NS;
    Engine::new(&mut model).power_off(deadline).unwrap();
    assert_eq!(model.words[Register::LinkStatus as usize] & 1, 1, "stale link bit");
    // The first start after power-on does not train; the second does.
    model.missed_starts = 1;
    let deadline = model.now + MAX_RUN_NS;
    let took = Engine::new(&mut model).relink(deadline).unwrap();
    assert!(took >= LINK_NS + model.link_delay);
    assert_eq!(model.actions().iter().rev().filter(|a| **a == Action::StartLtssm).take(2).count(), 2);
    // Never trains: refused, with the rail still on and nothing else touched.
    let deadline = model.now + MAX_RUN_NS;
    Engine::new(&mut model).power_off(deadline).unwrap();
    model.missed_starts = 99;
    let deadline = model.now + MAX_RUN_NS;
    let failure = Engine::new(&mut model).relink(deadline).unwrap_err();
    assert!(matches!(failure.fault, Fault::LiveLink | Fault::Deadline));
}

#[test]
fn a_cold_start_after_this_owners_power_off_admits_its_stale_link_bit_and_trains_on_a_fresh_event() {
    // Run 280: after the owner's own power-off the link bit still reads up; a restarted owner's cold path must
    // admit it as stale (training stopped, endpoint in reset, rail low) and prove training by a fresh event.
    let mut model = Model::new();
    Engine::new(&mut model).bring_up(model_deadline()).unwrap();
    model.stale_link = true;
    let deadline = model.now + MAX_RUN_NS;
    Engine::new(&mut model).power_off(deadline).unwrap();
    assert_eq!(model.words[Register::LinkStatus as usize] & 1, 1, "stale link bit");
    model.events.clear();
    let deadline = model.now + MAX_RUN_NS;
    Engine::new(&mut model).bring_up(deadline).unwrap();
    let actions = model.actions();
    let start = actions.iter().position(|a| *a == Action::StartLtssm).unwrap();
    assert_eq!(actions[start - 1], Action::ClearLinkEvents, "events cleared just before training starts");
    // A missed first start is retried.
    let mut model = Model::new();
    Engine::new(&mut model).bring_up(model_deadline()).unwrap();
    model.stale_link = true;
    let deadline = model.now + MAX_RUN_NS;
    Engine::new(&mut model).power_off(deadline).unwrap();
    model.missed_starts = 1;
    let deadline = model.now + MAX_RUN_NS;
    Engine::new(&mut model).bring_up(deadline).unwrap();
    // No fresh event after the start: refused, whatever the bit says.
    let mut model = Model::new();
    Engine::new(&mut model).bring_up(model_deadline()).unwrap();
    model.stale_link = true;
    let deadline = model.now + MAX_RUN_NS;
    Engine::new(&mut model).power_off(deadline).unwrap();
    model.missed_starts = 99;
    let deadline = model.now + MAX_RUN_NS;
    assert_eq!(Engine::new(&mut model).bring_up(deadline).unwrap_err().fault, Fault::LiveLink);
}

#[test]
fn a_set_link_bit_with_training_running_or_the_endpoint_out_of_reset_is_still_a_live_link() {
    for case in 0..2 {
        let mut model = Model::new();
        model.words[Register::LinkStatus as usize] = 1;
        if case == 0 {
            model.gpio.asserted = true;
            model.words[Register::Ltssm as usize] = 1;
        }
        let deadline = model.now + MAX_RUN_NS;
        let failure = Engine::new(&mut model).bring_up(deadline).unwrap_err();
        assert_eq!(failure.fault, Fault::LiveLink, "case {case}");
        assert!(!model.mutated(), "case {case}: refused before any store");
    }
}
