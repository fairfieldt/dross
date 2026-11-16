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
    for low in [0x46u16, 0x4e, 0x54, 0x55, 0x5e, 0x60, 0x67, 0x70] {
        assert!(write_allowed(Vibra, 3, 0xc000 | low));
    }
    for low in [0x00u16, 0x0a, 0x4c, 0x4d, 0x4f, 0x51, 0x52, 0x53, 0x59, 0x5c, 0x68, 0x71, 0xd0, 0xe3, 0x48] {
        assert!(!write_allowed(Vibra, 3, 0xc000 | low), "{low:02x}");
    }
    assert!(!write_allowed(Vibra, 0, 0xc046) && !write_allowed(Vibra, 3, 0xc146));
    assert!(write_allowed(Reboot, 0, 0x088f));
    for (slave, addr) in [(0u8, 0x088eu16), (0, 0x0890), (0, 0x0811), (0, 0x0840), (1, 0x088f), (2, 0x088f), (0, 0x08d0)] {
        assert!(!write_allowed(Reboot, slave, addr), "{slave}:{addr:04x}");
    }
    // No profile ever writes the unlock register of any peripheral.
    for p in [Irq, Vibra, Reboot] {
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
    for p in [Profile::Irq, Profile::Vibra, Profile::Reboot] {
        for slave in 0..16u8 {
            for addr in 0..=0xffffu16 {
                if write_allowed(p, slave, addr) {
                    // The one exception: the spare register the bootloader reads the restart reason from.
                    if p == Profile::Reboot {
                        assert_eq!((slave, addr), (0, PON_SOFT_RB_SPARE));
                        continue;
                    }
                    let page = (addr >> 8) as u8;
                    assert!(matches!((slave, page), (0, 0x08 | 0xc4 | 0xc5) | (3, 0xc0)), "{slave}:{addr:04x}");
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
    assert_eq!(irq_arm(&mut a, 0), Ok(()));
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

#[test]
fn the_bootloader_reason_goes_in_bits_7_to_1_and_keeps_bit_0() {
    for (before, after) in [(0x00u8, 0x04u8), (0x01, 0x05), (0xff, 0x05), (0x04, 0x04)] {
        let mut f = phone();
        f.set(0, 0x088f, before);
        let mut a = open(f);
        assert_eq!(reboot_reason(&mut a, REASON_BOOTLOADER), Ok((before, after)), "{before:02x}");
        let f = a.into_regs();
        assert_eq!(f.get(0, 0x088f), after);
        // One write, to the spare register only.
        assert!(f.pmic_writes.iter().all(|w| w.0 == 0x0088f), "{:x?}", f.pmic_writes);
    }
    let mut a = open(phone());
    assert_eq!(reboot_reason(&mut a, 0x80), Err(CtlError::Invalid));
    assert_eq!(a.into_regs().pmic_writes.len(), 0);
}

#[test]
fn a_reason_that_does_not_read_back_is_reported() {
    let mut f = phone();
    f.set(0, 0x088f, 0);
    f.ignore_writes.insert(0x0088f);
    let mut a = open(f);
    assert_eq!(reboot_reason(&mut a, REASON_BOOTLOADER), Err(CtlError::Readback(0, 0x088f, 0x04, 0x00)));
}

#[test]
fn a_pulse_waits_its_length_then_stops() {
    let mut a = open(phone());
    let mut waited = None;
    let (started, stopped) = vibra_pulse(&mut a, 0x14, 120, |ms| waited = Some(ms)).unwrap();
    assert_eq!(waited, Some(120));
    assert_eq!(started.enable, 0x80);
    assert_eq!((stopped.enable, stopped.play), (0, 0));
}

#[test]
fn a_refused_pulse_writes_nothing_and_does_not_wait() {
    let mut f = phone();
    f.set(3, 0xc00a, 0x02);
    let mut a = open(f);
    let mut waited = false;
    assert_eq!(vibra_pulse(&mut a, 0x14, 50, |_| waited = true), Err(CtlError::Refused("haptics busy")));
    assert!(!waited);
    assert_eq!(a.into_regs().pmic_writes.len(), 0);
}

#[test]
fn a_pulse_that_fails_after_writing_still_switches_the_module_off() {
    let mut f = phone();
    // The rate register doesn't read back: the start fails part way, after the mode was written.
    f.ignore_writes.insert(0x3c054);
    let mut a = open(f);
    assert!(matches!(vibra_pulse(&mut a, 0x14, 50, |_| panic!("no wait")), Err(CtlError::Readback(3, 0xc054, ..))));
    let f = a.into_regs();
    assert_eq!((f.get(3, 0xc046), f.get(3, 0xc070)), (0, 0));
    assert!(f.pmic_writes.iter().any(|w| w.0 == 0x3c046));
}

#[test]
fn a_grant_reads_and_writes_only_its_profiles_registers() {
    let mut a = open(phone());
    let w = |slave, address, len| Request::Write { slave, address, data: [0; 8], len };
    let r = |slave, address, len| Request::Read { slave, address, len };
    // Vibration: the haptics page is readable; the voltage and configuration registers are not writable.
    assert_eq!(serve(&mut a, Profile::Vibra, r(3, 0xc051, 1)), Ok(0x24));
    for (address, len) in [(0xc051u16, 1usize), (0xc04c, 1), (0xc045, 2), (0xc0d0, 1), (0xc067, 2)] {
        assert_eq!(serve(&mut a, Profile::Vibra, w(3, address, len)), Err(CtlError::NotAllowed), "{address:04x}");
    }
    assert_eq!(serve(&mut a, Profile::Vibra, w(3, 0xc060, 8)), Ok(0));
    // Another profile's registers, the PON page beyond the interrupt registers and the restart reason are refused.
    assert_eq!(serve(&mut a, Profile::Vibra, r(0, 0x0810, 1)), Err(CtlError::NotAllowed));
    assert_eq!(serve(&mut a, Profile::Irq, w(3, 0xc046, 1)), Err(CtlError::NotAllowed));
    assert_eq!(serve(&mut a, Profile::Irq, w(0, PON_SOFT_RB_SPARE, 1)), Err(CtlError::NotAllowed));
    assert_eq!(serve(&mut a, Profile::Irq, w(0, 0x0816, 2)), Err(CtlError::NotAllowed));
    assert_eq!(serve(&mut a, Profile::Irq, r(0, 0x08ff, 2)), Err(CtlError::NotAllowed));
    assert_eq!(serve(&mut a, Profile::Irq, r(0, 0xfffe, 4)), Err(CtlError::NotAllowed));
    for len in [0usize, 9] {
        assert_eq!(serve(&mut a, Profile::Irq, r(0, 0x0810, len)), Err(CtlError::Invalid));
        assert_eq!(serve(&mut a, Profile::Irq, w(0, 0x0811, len)), Err(CtlError::Invalid));
    }
    let f = a.into_regs();
    assert_eq!(f.pmic_writes.iter().map(|w| w.0).collect::<std::vec::Vec<_>>(), (0x3c060..=0x3c067).collect::<std::vec::Vec<_>>());
}

#[test]
fn only_the_key_profile_reaches_the_key_interrupt_channels() {
    let mut a = open(phone());
    for ppid in [0x008u16, 0x0c4, 0x0c5] {
        assert_eq!(serve(&mut a, Profile::Irq, Request::IrqEnable { ppid, on: true }), Ok(0));
        assert_eq!(serve(&mut a, Profile::Vibra, Request::IrqStatus { ppid }), Err(CtlError::NotAllowed));
    }
    for ppid in [0x3c0u16, 0x3b3, 0x0c6] {
        assert_eq!(serve(&mut a, Profile::Irq, Request::IrqEnable { ppid, on: true }), Err(CtlError::NotAllowed));
    }
    assert_eq!(serve(&mut a, Profile::Vibra, Request::Foreign), Err(CtlError::NotAllowed));
    assert_eq!(serve(&mut a, Profile::Irq, Request::Foreign), Ok(0));
    // Volume down's interrupt enabled at the peripheral, through the grant, then an edge.
    let mut data = [0; 8];
    data[0] = 1;
    assert_eq!(serve(&mut a, Profile::Irq, Request::Write { slave: 0, address: 0xc415, data, len: 1 }), Ok(0));
    a.regs().fire(0x0c4, 0);
    assert_eq!(serve(&mut a, Profile::Irq, Request::IrqStatus { ppid: 0x0c4 }), Ok(1));
    assert_eq!(serve(&mut a, Profile::Irq, Request::IrqClear { ppid: 0x0c4, bits: 1 }), Ok(0));
    assert_eq!(a.irq_status(189), 0);
    // A foreign channel with accumulation enabled is reported with its APID.
    a.regs().arb_status.insert(246, 1);
    a.regs().acc_enable.insert(246, true);
    assert_eq!(serve(&mut a, Profile::Irq, Request::Foreign), Ok(1 | 246 << 32));
}

#[test]
fn profiles_by_grant_number() {
    assert_eq!(profile(1), Some(Profile::Irq));
    assert_eq!(profile(2), Some(Profile::Vibra));
    for n in [0u64, 3, 255] {
        assert_eq!(profile(n), None);
    }
    assert!(irq_ppids(Profile::Vibra).is_empty() && irq_ppids(Profile::Reboot).is_empty());
}
