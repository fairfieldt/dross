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
