// SPDX-License-Identifier: GPL-2.0-only
use crate::*;

#[test]
fn pages_match_the_buttons_plan_and_the_inventory_grants() {
    assert_eq!(address(24, CTL), Ok(0x03D1_8000));
    assert_eq!(address(52, CTL), Ok(0x0393_4000));
    assert_eq!(address(124, CTL), Ok(0x0357_C000));
    assert_eq!(address(126, CTL), Ok(0x0357_E000));
    assert_eq!(address(126, INTR_STATUS), Ok(0x0357_E00c));
}

#[test]
fn secure_and_touch_pins_can_never_be_addressed() {
    for pin in [0u8, 1, 2, 3, 81, 82, 83, 84] {
        assert_eq!(row(pin), Err(Refusal::Secure));
        assert_eq!(address(pin, CTL), Err(Refusal::Secure));
    }
    for pin in [49u8, 50, 88, 99, 125] {
        assert_eq!(row(pin), Err(Refusal::Touch));
    }
    for pin in [4u8, 80, 85, 127, 150, 255] {
        assert_eq!(row(pin), Err(Refusal::NotListed));
    }
    for r in TABLE {
        assert!(!is_secure(r.pin) && !is_touch(r.pin));
    }
}

#[test]
fn only_the_four_page_registers_exist() {
    for reg in [0x10u64, 0x14, 0x1000, 0x2, 0x100] {
        assert_eq!(address(24, reg), Err(Refusal::NotListed));
    }
}

#[test]
fn ctl_decode() {
    assert_eq!(Ctl::decode(0), Ctl { pull: 0, function: 0, drive: 0, output_enable: false });
    let c = Ctl::decode(0b10_0100_1011);
    assert_eq!((c.pull, c.function, c.drive, c.output_enable), (3, 2, 1, true));
    assert!(Ctl::is_plain_input(0));
    assert!(Ctl::is_plain_input(0xfffffc00));
    for bad in [1u32, 4, 0x40, 0x200] {
        assert!(!Ctl::is_plain_input(bad));
    }
}

#[test]
fn both_edge_follows_the_msm_set_type_sequence() {
    let v = both_edge_config(0);
    let i = IntrCfg::decode(v);
    assert_eq!(i, IntrCfg { enable: false, polarity: true, detection: 3, raw_status: true, target: 3, direct_connect: false });
    assert_eq!(v, 0b0_0111_1110);
    // Other bits (enable, direct connect) are kept as the caller had them; routing and detection are replaced.
    let v = both_edge_config(0xffff_ffff);
    assert_eq!(v, 0xffff_ff7f);
    let v = both_edge_config(0b1_1100_1100);
    assert_eq!(IntrCfg::decode(v).target, 3);
    assert_eq!(IntrCfg::decode(v).detection, 3);
    assert!(IntrCfg::decode(v).direct_connect);
    assert_eq!(enabled(0b10), 0b11);
    assert_eq!(disabled(0b11), 0b10);
}

#[test]
fn takeover_refuses_outputs_direct_connect_and_foreign_interrupts() {
    assert_eq!(may_take_over(0, 0), Ok(()));
    assert_eq!(may_take_over(1 << 9, 0), Err(Refusal::InUse));
    assert_eq!(may_take_over(0, 1 << 8), Err(Refusal::InUse));
    assert_eq!(may_take_over(0, 1), Err(Refusal::InUse));
    // A pull or alternate function is not an output; the caller decides by is_plain_input.
    assert_eq!(may_take_over(5, 0), Ok(()));
}

#[test]
fn level_is_bit_zero() {
    assert!(level(1) && level(3) && !level(2) && !level(0));
}

/// A pin page in memory, logging writes.
struct Fake {
    regs: [u32; 4],
    writes: std::vec::Vec<(u64, u32)>,
    /// INTR_CFG bits that never read back as written.
    stuck_clear: u32,
    stuck_bias: u32,
}
impl Fake {
    fn new(ctl: u32, cfg: u32, status: u32) -> Self {
        Fake { regs: [ctl, 0, cfg, status], writes: std::vec::Vec::new(), stuck_clear: 0, stuck_bias: 0 }
    }
}
impl PinPage for Fake {
    fn read(&mut self, register: u64) -> u32 {
        self.regs[register as usize / 4]
    }
    fn write(&mut self, register: u64, value: u32) {
        self.writes.push((register, value));
        let v = match register { INTR_CFG => value & !self.stuck_clear, CTL => value | self.stuck_bias, _ => value };
        self.regs[register as usize / 4] = v;
    }
}

#[test]
fn arm_configures_clears_then_enables_as_the_kernel_did() {
    let mut p = Fake::new(0, 0, 1);
    assert_eq!(arm(&mut p), Ok(Armed::Fresh));
    let set = both_edge_config(0);
    assert_eq!(p.writes, [(INTR_CFG, set), (INTR_STATUS, 0), (INTR_CFG, set | 1)]);
    assert!(is_armed_config(p.regs[2]));
}

#[test]
fn arm_refuses_outputs_direct_connect_and_foreign_interrupts_without_writing() {
    for (ctl, cfg) in [(1u32 << 9, 0u32), (0, 1 << 8), (0, 1), (0, 1 | (1 << 8) | both_edge_config(0))] {
        let mut p = Fake::new(ctl, cfg, 0);
        assert_eq!(arm(&mut p), Err(PinError::InUse), "{ctl:#x} {cfg:#x}");
        assert!(p.writes.is_empty());
    }
    // Enabled with another detection (level, one polarity): someone else's.
    let mut p = Fake::new(0, enabled(both_edge_config(0)) & !(3 << 2), 0);
    assert_eq!(arm(&mut p), Err(PinError::InUse));
    assert!(p.writes.is_empty());
}

#[test]
fn a_restarted_owner_takes_its_predecessors_pin_back() {
    let armed = enabled(both_edge_config(0));
    let mut p = Fake::new(0, armed, 1);
    assert_eq!(arm(&mut p), Ok(Armed::Again));
    // Off and cleared first, then armed as fresh.
    assert_eq!(p.writes[..2], [(INTR_CFG, disabled(armed)), (INTR_STATUS, 0)]);
    assert_eq!(p.regs[2], armed);
    assert_eq!(p.regs[3], 0);
}

#[test]
fn arm_leaves_the_interrupt_off_when_enable_does_not_read_back() {
    let mut p = Fake::new(0, 0, 0);
    p.stuck_clear = 1;
    assert_eq!(arm(&mut p), Err(PinError::Readback));
    assert_eq!(p.regs[2] & 1, 0);
}

#[test]
fn disarm_turns_off_and_clears_the_latch() {
    let mut p = Fake::new(0, enabled(both_edge_config(0)), 1);
    assert_eq!(disarm(&mut p), Ok(()));
    assert_eq!(p.regs[2], both_edge_config(0));
    assert_eq!(p.regs[3], 0);
}

#[test]
fn service_clears_only_a_set_status() {
    let mut p = Fake::new(0, 0, 0);
    assert!(!service(&mut p));
    assert!(p.writes.is_empty());
    p.regs[3] = 1;
    assert!(service(&mut p));
    assert_eq!(p.regs[3], 0);
}

#[test]
fn slider_inputs_remove_only_bias_and_preserve_retained_irq() {
    let mut pins = [Fake::new(0x801, 0xe2, 1), Fake::new(0x403, 0, 0),
                    Fake::new(0, enabled(both_edge_config(0)), 1)];
    assert_eq!(prepare_slider_inputs(&mut pins), Ok([0x801, 0x403, 0]));
    assert_eq!(pins[0].writes, [(CTL, 0x800)]);
    assert_eq!(pins[1].writes, [(CTL, 0x400)]);
    assert!(pins[2].writes.is_empty());
    assert_eq!(prepare_slider_inputs(&mut pins), Ok([0x800, 0x400, 0]));
    assert_eq!(pins[0].writes.len(), 1);
    assert_eq!(pins[1].writes.len(), 1);
}

#[test]
fn slider_inputs_refuse_before_touching_any_pin() {
    for (ctl, cfg) in [(1 << 9, 0), (1 << 6, 0), (4, 0), (0, 1 << 8),
                       (0, 1), (1, enabled(both_edge_config(0)))] {
        let mut pins = [Fake::new(1, 0xe2, 0), Fake::new(3, 0xe2, 0), Fake::new(ctl, cfg, 0)];
        assert_eq!(prepare_slider_inputs(&mut pins), Err(PinError::InUse));
        assert!(pins.iter().all(|pin| pin.writes.is_empty()));
    }
}

#[test]
fn slider_readback_failure_restores_prior_bias_and_leaves_next_pin_alone() {
    let mut pins = [Fake::new(0x401, 0, 0), Fake::new(3, 0, 0), Fake::new(1, 0, 0)];
    pins[1].stuck_bias = 1;
    assert_eq!(prepare_slider_inputs(&mut pins), Err(PinError::Readback));
    assert_eq!(pins[0].writes, [(CTL, 0x400), (CTL, 0x401)]);
    assert_eq!(pins[1].writes, [(CTL, 0), (CTL, 3)]);
    assert!(pins[2].writes.is_empty());
}
