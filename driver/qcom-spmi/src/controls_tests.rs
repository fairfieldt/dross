// SPDX-License-Identifier: GPL-2.0-only
use crate::controls::*;
use crate::fake::FakeArbiter;
use crate::*;

/// The phone as pmic-inv-2 read it: EE 0 owns and takes interrupts for the key, LED and haptics peripherals.
fn phone() -> FakeArbiter {
    let mut f = FakeArbiter::new(0x5000_0000);
    f.map_channel(172, 0x008, 0, true);
    f.map_channel(1, 0x008, 1, false);
    f.map_channel(189, 0x0c4, 0, true);
    f.map_channel(190, 0x0c5, 0, true);
    f.map_channel(246, 0x3b3, 0, true);
    f.map_channel(247, 0x3b4, 0, true);
    f.map_channel(248, 0x3b5, 0, true);
    f.map_channel(250, 0x3c0, 0, true);
    f.map_channel(251, 0x3d0, 0, true);
    for p in [0x008u16, 0x0c4, 0x0c5] {
        f.irq_ppids.insert(p);
    }
    // Haptics as read on the phone: idle, LRA, 2088 mV.
    f.set(3, 0xc00a, 0);
    f.set(3, 0xc04c, 0);
    f.set(3, 0xc051, 0x24);
    f.set(3, 0xc046, 0);
    f.set(3, 0xd046, 0);
    f
}
fn open(f: FakeArbiter) -> Arbiter<FakeArbiter> {
    Arbiter::probe(f, SDM845, 0).map_err(|(_, e)| e).unwrap()
}

#[test]
fn write_lists_are_exact() {
    use Profile::*;
    for (slave, addr) in [(0u8, 0x0811u16), (0, 0x0816), (0, 0xc415), (0, 0xc514)] {
        assert!(write_allowed(Irq, slave, addr), "{addr:04x}");
    }
    for (slave, addr) in [
        (0u8, 0x0840u16), (0, 0x085a), (0, 0x085b), (0, 0x0870), (0, 0x0874), (0, 0x088f), (0, 0x0810), (0, 0x08d0), (0, 0xc440),
        (0, 0xc446), (0, 0x0817), (0, 0x0810), (1, 0x0811), (0, 0x2411), (3, 0x0811),
    ] {
        assert!(!write_allowed(Irq, slave, addr), "{addr:04x}");
    }
    assert!(write_allowed(Led, 3, 0xb341) && write_allowed(Led, 3, 0xb547) && write_allowed(Led, 3, 0xd046) && write_allowed(Led, 3, 0xd045));
    for (slave, addr) in [(3u8, 0xb340u16), (3, 0xb348), (3, 0xb250), (3, 0xb650), (3, 0xb3d0), (3, 0xd044), (3, 0xd047), (3, 0xd0d0), (3, 0xb000), (0, 0xb341), (3, 0xb3e2)] {
        assert!(!write_allowed(Led, slave, addr), "{addr:04x}");
    }
    for low in [0x46u16, 0x4e, 0x54, 0x55, 0x5e, 0x60, 0x67, 0x70] {
        assert!(write_allowed(Vibra, 3, 0xc000 | low));
    }
    for low in [0x00u16, 0x0a, 0x4c, 0x4d, 0x4f, 0x51, 0x52, 0x53, 0x59, 0x5c, 0x68, 0x71, 0xd0, 0xe3, 0x48] {
        assert!(!write_allowed(Vibra, 3, 0xc000 | low), "{low:02x}");
    }
    assert!(!write_allowed(Vibra, 0, 0xc046) && !write_allowed(Vibra, 3, 0xc146));
    // No profile ever writes the unlock register of any peripheral.
    for p in [Irq, Led, Vibra] {
        for slave in 0..16u8 {
            for page in 0..=255u16 {
                assert!(!write_allowed(p, slave, page << 8 | 0xd0));
            }
        }
    }
}

#[test]
fn no_profile_reaches_pon_reset_charger_or_regulators() {
    // Every writable address of every profile, enumerated: none is in PON configuration, or any other page.
    for p in [Profile::Irq, Profile::Led, Profile::Vibra] {
        for slave in 0..16u8 {
            for addr in 0..=0xffffu16 {
                if write_allowed(p, slave, addr) {
                    let page = (addr >> 8) as u8;
                    assert!(matches!((slave, page), (0, 0x08 | 0xc4 | 0xc5) | (3, 0xb3..=0xb5 | 0xc0 | 0xd0)), "{slave}:{addr:04x}");
                    if slave == 0 && page == 0x08 {
                        assert!((0x0811..=0x0816).contains(&addr), "PON {addr:04x}");
                    }
                }
            }
        }
    }
}

#[test]
fn irq_arm_sets_both_edges_enables_and_reads_back() {
    let mut a = open(phone());
    assert_eq!(irq_arm(&mut a, 0), Ok(172));
    let f = a.into_regs();
    assert_eq!(f.get(0, 0x0811) & 1, 1);
    assert_eq!(f.get(0, 0x0812) & 1, 1);
    assert_eq!(f.get(0, 0x0813) & 1, 1);
    assert_eq!(f.enabled[&0x008] & 1, 1);
    assert_eq!(f.acc_enable[&172], true);
    // Only registers 0x11-0x15 of the PON page were written, and nothing else anywhere.
    for (key, _) in &f.pmic_writes {
        assert_eq!(key >> 8, 0x008);
        assert!((0x11..=0x15).contains(&(key & 0xff)), "{key:05x}");
    }
}

#[test]
fn irq_arm_preserves_other_bits_and_refuses_an_enabled_source() {
    let mut f = phone();
    f.set(0, 0x0811, 0b10);
    f.set(0, 0x0812, 0b10);
    let mut a = open(f);
    irq_arm(&mut a, 0).unwrap();
    assert_eq!(irq_arm(&mut a, 0), Err(CtlError::Refused("interrupt already enabled")));
    let f = a.into_regs();
    assert_eq!(f.get(0, 0x0811), 0b11);
    assert_eq!(f.get(0, 0x0812), 0b11);
}

#[test]
fn irq_arm_needs_an_interrupt_owner_channel() {
    let mut f = FakeArbiter::new(0x5000_0000);
    f.map_channel(5, 0x0c4, 0, false);
    f.irq_ppids.insert(0x0c4);
    let mut a = open(f);
    assert_eq!(irq_arm(&mut a, 1), Err(CtlError::Spmi(Error::NotOwner)));
    assert_eq!(a.into_regs().pmic_writes.len(), 0);
    let mut f = FakeArbiter::new(0x5000_0000);
    f.map_channel(5, 0x0c4, 3, true);
    let mut a = open(f);
    assert_eq!(irq_arm(&mut a, 1), Err(CtlError::Spmi(Error::NotOwner)));
}

#[test]
fn an_edge_is_seen_serviced_and_acknowledged() {
    let mut a = open(phone());
    irq_arm(&mut a, 1).unwrap();
    a.regs().fire(0x0c4, 0);
    assert_eq!(a.acc_status(189 / 32) & (1 << (189 % 32)), 1 << (189 % 32));
    assert_eq!(a.irq_status(189), 1);
    irq_ack(&mut a, 1).unwrap();
    assert_eq!(a.acc_status(189 / 32), 0);
    assert_eq!(a.irq_status(189), 0);
    assert_eq!(a.regs().latched[&0x0c4], 0);
    // A second edge after the ack is seen again.
    a.regs().fire(0x0c4, 0);
    assert_eq!(a.irq_status(189), 1);
}

#[test]
fn a_disarmed_source_raises_nothing() {
    let mut a = open(phone());
    irq_arm(&mut a, 2).unwrap();
    irq_disarm(&mut a, 2).unwrap();
    a.regs().fire(0x0c5, 0);
    assert_eq!(a.irq_status(190), 0);
    assert_eq!(a.acc_status(190 / 32), 0);
}

#[test]
fn led_duty_is_capped() {
    let mut a = open(phone());
    assert_eq!(led_set(&mut a, LedChannel::Red, LED_MAX_DUTY + 1), Err(CtlError::Invalid));
    assert_eq!(led_set(&mut a, LedChannel::Red, 511), Err(CtlError::Invalid));
    assert_eq!(a.into_regs().pmic_writes.len(), 0);
}

#[test]
fn led_readback_mismatch_is_reported_and_stops_the_sequence() {
    let mut f = phone();
    f.ignore_writes.insert(0x3b344);
    let mut a = open(f);
    assert_eq!(led_set(&mut a, LedChannel::Blue, 10), Err(CtlError::Readback(3, 0xb344, 10, 0)));
    // The enable and TRILED steps after the failed value write were not reached.
    let f = a.into_regs();
    assert_eq!(f.get(3, 0xb346), 0);
    assert_eq!(f.get(3, 0xd046), 0);
}

#[test]
fn irq_arm_readback_failure_is_reported() {
    let mut f = phone();
    f.ignore_writes.insert(0x00811);
    let mut a = open(f);
    assert!(matches!(irq_arm(&mut a, 0), Err(CtlError::Readback(0, 0x0811, 1, 0))));
}

#[test]
fn vibra_start_checks_then_configures_buffer_mode_without_overdrive() {
    let mut a = open(phone());
    vibra_start(&mut a, 0x14, 100).unwrap();
    let f = a.into_regs();
    assert_eq!(f.get(3, 0xc04e) & 0x30, 0x10);
    assert_eq!(f.get(3, 0xc054), 0x53);
    assert_eq!(f.get(3, 0xc055), 0x03);
    assert_eq!(f.get(3, 0xc05e) & 0x70, 0x10);
    for i in 0..8 {
        assert_eq!(f.get(3, 0xc060 + i), 0x14);
    }
    assert_eq!(f.get(3, 0xc046), 0x80);
    assert_eq!(f.get(3, 0xc070), 0x80);
    // The voltage register is never written; sample bytes stay below overdrive and sign.
    assert!(f.pmic_writes.iter().all(|w| w.0 != 0x3c051));
    for (k, v) in &f.pmic_writes {
        if (0x3c060..=0x3c067).contains(k) {
            assert!(*v <= 0x28 && v & 0xc0 == 0);
        }
    }
}

#[test]
fn vibra_start_writes_nothing_when_a_precondition_fails() {
    for (reg, val, why) in [
        (0xc00au16, 0x02u8, "haptics busy"),
        (0xc00a, 0x08, "haptics short circuit"),
        (0xc04c, 0x01, "not an LRA"),
        (0xc051, 0x26, "voltage above stock"),
        (0xc051, 0x64, "voltage above stock"),
        (0xc046, 0x80, "haptics already enabled"),
    ] {
        let mut f = phone();
        f.set(3, reg, val);
        let mut a = open(f);
        assert_eq!(vibra_start(&mut a, 0x14, 100), Err(CtlError::Refused(why)), "{reg:04x}");
        assert_eq!(a.into_regs().pmic_writes.len(), 0);
    }
}

#[test]
fn vibra_bounds() {
    let mut a = open(phone());
    for (sample, ms) in [(0u8, 100u32), (0x29, 100), (0x40, 100), (0x80, 100), (0x15, 100), (0x14, 0), (0x14, 201), (0x14, 5000)] {
        assert_eq!(vibra_start(&mut a, sample, ms), Err(CtlError::Invalid), "{sample:02x} {ms}");
    }
    assert_eq!(a.into_regs().pmic_writes.len(), 0);
    let mut a = open(phone());
    vibra_start(&mut a, 0x28, 200).unwrap();
    vibra_stop(&mut a).unwrap();
}

#[test]
fn vibra_stop_clears_play_and_enable_and_reports() {
    let mut a = open(phone());
    vibra_start(&mut a, 0x28, 50).unwrap();
    let r = vibra_stop(&mut a).unwrap();
    assert_eq!(r, VibraReport { status: 0, enable: 0, play: 0 });
    // Stop is also safe when nothing was started.
    assert_eq!(vibra_stop(&mut a).unwrap().enable, 0);
}

#[test]
fn vibra_stop_still_turns_the_module_off_when_the_first_write_fails() {
    let mut a = open(phone());
    vibra_start(&mut a, 0x14, 50).unwrap();
    let mut f = a.into_regs();
    // Make the stop's first write be refused by the arbiter, then recover for the second.
    f.fault_status = 0;
    let mut a = open(f);
    let r = vibra_stop(&mut a).unwrap();
    assert_eq!(r.enable, 0);
}

#[test]
fn pulse_passes_scale_with_the_request() {
    for (ms, code) in [(50u32, 0u8), (67, 0), (68, 1), (100, 1), (135, 1), (136, 2), (200, 2)] {
        let mut a = open(phone());
        vibra_start(&mut a, 0x14, ms).unwrap();
        assert_eq!((a.into_regs().get(3, 0xc05e) >> 4) & 7, code, "{ms}");
    }
}

fn lpg_phone() -> FakeArbiter {
    let mut f = phone();
    for p in [0x3b3u16, 0x3b4, 0x3b5] {
        f.commit_on_sync.insert(p);
    }
    f
}

#[test]
fn triled_readback_is_reported_not_enforced() {
    let mut f = lpg_phone();
    f.ignore_writes.insert(0x3d046);
    let mut a = open(f);
    let r = led_set(&mut a, LedChannel::Green, 64).unwrap();
    assert_eq!(r.triled & 0x40, 0, "reported as not set");
}

#[test]
fn vibra_start_reports_what_it_read_and_does_not_require_the_enable_bit_to_read_back() {
    let mut f = phone();
    f.ignore_writes.insert(0x3c046);
    let mut a = open(f);
    let r = vibra_start(&mut a, 0x14, 50).unwrap();
    assert_eq!(r.enable, 0);
    // The stop still turns everything off and reports.
    assert_eq!(vibra_stop(&mut a).unwrap().enable, 0);
}

#[test]
fn led_set_follows_the_r11_sequence_for_the_lpg_lite_channel() {
    let mut a = open(lpg_phone());
    let r = led_set(&mut a, LedChannel::Red, 128).unwrap();
    assert_eq!(r.triled, 0x80);
    assert_eq!(r.ctl & 0x04, 0x04);
    let f = a.into_regs();
    assert_eq!(f.get(3, 0xb541), 0x13, "9-bit size (bit 4), 19.2 MHz clock select");
    assert_eq!(f.get(3, 0xb542), 0x05);
    assert_eq!(f.get(3, 0xb544), 128);
    assert_eq!(f.get(3, 0xb545), 0);
    assert_eq!(f.get(3, 0xb547), 1);
    assert_eq!(f.get(3, 0xb543) & 0x20, 0x20, "R11 sets the glitch bit last");
    assert_eq!(f.get(3, 0xd046), 0x80);
    let keys: std::vec::Vec<u32> = f.pmic_writes.iter().map(|w| w.0).collect();
    // Value, then sync, first; the glitch bit last; the TRILED enable before the control write that turns PWM on.
    assert_eq!(&keys[..3], &[0x3b544, 0x3b545, 0x3b547]);
    assert_eq!(keys.last(), Some(&0x3b543));
    let triled = keys.iter().position(|&k| k == 0x3d046).unwrap();
    let on = f.pmic_writes.iter().position(|w| w.0 == 0x3b546 && w.1 == 0xc4).unwrap();
    assert!(triled < on, "TRILED enable before PWM mode on");
    // The value is written again after the control, then synced.
    assert_eq!(&keys[on + 1..on + 4], &[0x3b544, 0x3b545, 0x3b547]);
    for k in keys {
        assert!(write_allowed(Profile::Led, 3, ((k >> 8) as u16 & 0xff) << 8 | (k & 0xff) as u16));
    }
}

#[test]
fn led_channels_map_to_the_right_bits_and_off_returns_the_control_to_the_pwm_source() {
    let mut a = open(lpg_phone());
    for ch in LedChannel::ALL {
        led_set(&mut a, ch, 64).unwrap();
    }
    assert_eq!(a.regs().get(3, 0xd046), 0xe0);
    led_off(&mut a, LedChannel::Green).unwrap();
    assert_eq!(a.regs().get(3, 0xd046), 0xa0);
    led_all_off(&mut a).unwrap();
    let f = a.into_regs();
    assert_eq!(f.get(3, 0xd046), 0);
    for base in [0xb3u16, 0xb4, 0xb5] {
        assert_eq!(f.get(3, base << 8 | 0x46) & 0x44, 0x04);
    }
    // The ATC register (0xd047) is never written.
    assert!(f.pmic_writes.iter().all(|w| w.0 != 0x3d047));
}

#[test]
fn led_source_select_is_set_to_the_phone_supply_and_restored() {
    let mut f = lpg_phone();
    f.set(3, 0xd045, 3);
    f.set(3, 0xd047, 0xe0);
    let mut a = open(f);
    assert_eq!(led_source(&mut a, LED_SOURCE_PHONE_SUPPLY), Ok(3));
    assert_eq!(a.regs().get(3, 0xd045), 1);
    assert_eq!(led_source(&mut a, 3), Ok(1));
    assert_eq!(a.regs().get(3, 0xd045), 3);
    // Only the two source bits are written; nothing else of 0xd0xx.
    let f = a.into_regs();
    assert!(f.pmic_writes.iter().all(|w| w.0 == 0x3d045));
    // Setting the value it already has writes nothing.
    let mut f = lpg_phone();
    f.set(3, 0xd045, 1);
    let mut a = open(f);
    assert_eq!(led_source(&mut a, 1), Ok(1));
    assert_eq!(a.into_regs().pmic_writes.len(), 0);
}

#[test]
fn only_the_source_bit_of_the_control_register_is_verified_because_only_it_reads_back() {
    // Bits 7 and 6 do not read back on the phone (led-2, led-3); a register that drops bit 2 is caught.
    let mut f = lpg_phone();
    f.ignore_writes.insert(0x3b346);
    let mut a = open(f);
    assert_eq!(led_set(&mut a, LedChannel::Blue, 64), Err(CtlError::Readback(3, 0xb346, 0x04, 0x00)));
}

fn armed_all(a: &mut Arbiter<FakeArbiter>) {
    for i in 0..3 {
        irq_arm(a, i).unwrap();
    }
}

#[test]
fn a_second_edge_after_the_first_ack_is_counted_by_a_second_service() {
    // irq-keys-2 saw one wake and then nothing: every edge must be serviced, press then release, again and again.
    let mut a = open(phone());
    armed_all(&mut a);
    let mut counts = IrqCounts::default();
    for round in 1..=5u32 {
        a.regs().fire(0x0c4, 0);
        assert_eq!(irq_service(&mut a, [true; 3], &mut counts), Serviced { edges: 1, stray: false }, "round {round}");
        assert_eq!(counts.edges, [0, round, 0]);
    }
    assert_eq!(counts.stray, 0);
    assert_eq!(a.irq_status(189), 0);
    assert_eq!(a.acc_status(189 / 32), 0);
}

#[test]
fn pending_foreign_channels_that_cannot_raise_the_line_are_ignored() {
    // The accumulated status shows pending channels whether or not their accumulation is enabled.
    let mut f = phone();
    f.arb_status.insert(246, 1);
    f.arb_status.insert(251, 0x20);
    let mut a = open(f);
    armed_all(&mut a);
    a.regs().fire(0x0c4, 0);
    let mut counts = IrqCounts::default();
    assert_eq!(irq_service(&mut a, [true; 3], &mut counts), Serviced { edges: 1, stray: false });
    assert_eq!(counts, IrqCounts { edges: [0, 1, 0], stray: 0, last_stray: 0 });
    // And the foreign bits were not cleared: they are not ours.
    assert_eq!(a.irq_status(246), 1);
}

#[test]
fn a_foreign_channel_with_accumulation_enabled_is_a_stray_and_leaves_the_line_masked() {
    let mut f = phone();
    f.arb_status.insert(246, 1);
    f.acc_enable.insert(246, true);
    let mut a = open(f);
    armed_all(&mut a);
    a.regs().fire(0x0c5, 0);
    let mut counts = IrqCounts::default();
    let r = irq_service(&mut a, [true; 3], &mut counts);
    assert_eq!(r, Serviced { edges: 1, stray: true });
    assert_eq!((counts.stray, counts.last_stray), (1, 246));
}

#[test]
fn a_foreign_channel_that_cannot_be_read_counts_as_a_stray() {
    let mut f = phone();
    f.arb_status.insert(246, 1);
    f.deny_map = true;
    let mut a = open(f);
    armed_all(&mut a);
    let mut counts = IrqCounts::default();
    assert!(irq_service(&mut a, [true; 3], &mut counts).stray);
}

#[test]
fn a_wake_with_nothing_pending_is_a_stray() {
    let mut a = open(phone());
    armed_all(&mut a);
    let mut counts = IrqCounts::default();
    assert_eq!(irq_service(&mut a, [true; 3], &mut counts), Serviced { edges: 0, stray: true });
    assert_eq!((counts.stray, counts.last_stray), (1, u16::MAX));
}

#[test]
fn several_sources_pending_together_are_all_counted_and_acknowledged() {
    let mut a = open(phone());
    armed_all(&mut a);
    for p in [0x008u16, 0x0c4, 0x0c5] {
        a.regs().fire(p, 0);
    }
    let mut counts = IrqCounts::default();
    assert_eq!(irq_service(&mut a, [true; 3], &mut counts), Serviced { edges: 3, stray: false });
    assert_eq!(counts.edges, [1, 1, 1]);
    for apid in [172, 189, 190] {
        assert_eq!(a.irq_status(apid), 0);
    }
}

#[test]
fn other_interrupt_bits_of_an_armed_peripheral_are_neither_counted_nor_cleared() {
    let mut a = open(phone());
    armed_all(&mut a);
    a.regs().arb_status.insert(172, 0b10);
    a.regs().fire(0x008, 0);
    let mut counts = IrqCounts::default();
    assert_eq!(irq_service(&mut a, [true; 3], &mut counts), Serviced { edges: 1, stray: false });
    assert_eq!(a.irq_status(172), 0b10);
}

#[test]
fn an_unarmed_source_is_not_serviced() {
    let mut a = open(phone());
    irq_arm(&mut a, 1).unwrap();
    a.regs().fire(0x0c4, 0);
    let mut counts = IrqCounts::default();
    // The caller says power and volume up are not armed: their channels are then foreign, enabled or not.
    let r = irq_service(&mut a, [false, true, false], &mut counts);
    assert_eq!(r.edges, 1);
}
