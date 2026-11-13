// SPDX-License-Identifier: GPL-2.0-only
use super::*;
use crate::i2c::{Kind, Snapshot, Stage};
use std::{collections::BTreeMap, vec::Vec};

/// Page-windowed register file. Reset restores PWR_CTRL 0x1a and page 0.
struct Amp {
    page: u8,
    regs: BTreeMap<(u8, u8), u8>,
    log: Vec<(u8, u8, u8)>,
    delays: Vec<u64>,
    fail_after: Option<usize>,
    ignore: Option<(u8, u8)>,
    mode_after_reset: u8,
}
impl Amp {
    fn new() -> Self {
        Self {
            page: 0,
            regs: BTreeMap::new(),
            log: Vec::new(),
            delays: Vec::new(),
            fail_after: None,
            ignore: None,
            mode_after_reset: 0x1a,
        }
    }
    fn fault() -> Fault {
        Fault {
            kind: Kind::Nack,
            stage: Stage::Transfer,
            snapshot: Snapshot::default(),
            transfer_may_be_active: true,
        }
    }
}
impl Access for Amp {
    fn read(&mut self, address: u8, offset: u8) -> Result<u8, Fault> {
        assert_eq!(address, 0x3b);
        if offset == PAGE {
            return Ok(self.page);
        }
        Ok(*self.regs.get(&(self.page, offset)).unwrap_or(&if (self.page, offset) == (0, PWR_CTRL) {
            0x1a
        } else {
            0
        }))
    }
    fn write(&mut self, address: u8, offset: u8, value: u8) -> Result<(), Fault> {
        assert_eq!(address, 0x3b);
        if self.fail_after == Some(self.log.len()) {
            return Err(Self::fault());
        }
        self.log.push((self.page, offset, value));
        if offset == PAGE {
            self.page = value;
        } else if (self.page, offset) == (0, SW_RST) {
            self.regs.clear();
            self.regs.insert((0, PWR_CTRL), self.mode_after_reset);
        } else if self.ignore != Some((self.page, offset)) {
            self.regs.insert((self.page, offset), value);
        }
        Ok(())
    }
    fn delay_ms(&mut self, ms: u64) {
        self.delays.push(ms);
    }
}

#[test]
fn linux_probe_order_leaves_software_shutdown_and_page_zero() {
    let mut amp = Amp::new();
    let r = muted_init(&mut amp, 0x3b).unwrap();
    assert_eq!(amp.log[0], (0, SW_RST, 1));
    assert_eq!(amp.delays, [2]);
    assert_eq!(&amp.log[1..6], &INT_MASKS.map(|(o, v)| (0, o, v)));
    assert_eq!(amp.log[6], (0, TDM_CFG5, 0x40 | 6));
    assert_eq!(amp.log[7], (0, TDM_CFG6, 0x40 | 4));
    assert_eq!(amp.log[8], (0, PWR_CTRL, 0x9a));
    for i in 0..24 {
        assert_eq!(amp.log[9 + i], (0, BOP_CFG0 + i as u8, BOP_PRESETS[i]));
    }
    let quirks: Vec<_> = amp.log[33..]
        .iter()
        .filter(|(_, o, _)| *o != PAGE)
        .take(QUIRKS.len())
        .copied()
        .collect();
    assert_eq!(quirks, QUIRKS);
    assert_eq!(amp.page, 0);
    assert_eq!(r.power_control, 0x9a);
    assert_eq!((r.tdm_cfg5, r.tdm_cfg6), (0x46, 0x44));
    assert!(amp.log.iter().all(|&(p, o, v)| (p, o) != (0, PWR_CTRL) || v & 7 == 2));
}
#[test]
fn every_j413_amp_gets_its_own_sense_slots() {
    assert_eq!(sense_slots(0x38), Some((0, 2)));
    assert_eq!(sense_slots(0x39), Some((8, 10)));
    assert_eq!(sense_slots(0x3b), Some((4, 6)));
    assert_eq!(sense_slots(0x3c), Some((12, 14)));
    assert_eq!(sense_slots(0x3a), None);
}
#[test]
fn a_reset_that_does_not_reach_software_shutdown_stops_before_configuration() {
    let mut amp = Amp::new();
    amp.mode_after_reset = 0x18;
    assert_eq!(muted_init(&mut amp, 0x3b), Err(Error::NotShutdown(0x18)));
    assert_eq!(amp.log, [(0, SW_RST, 1)]);
}
#[test]
fn a_write_that_does_not_stick_is_reported_with_its_location() {
    let mut amp = Amp::new();
    amp.ignore = Some((1, 0x37));
    assert_eq!(muted_init(&mut amp, 0x3b), Err(Error::Readback(1, 0x37, 0x3a, 0)));
}
#[test]
fn a_transport_fault_stops_the_sequence_without_further_writes() {
    for at in [0, 5, 20, 40, 57] {
        let mut amp = Amp::new();
        amp.fail_after = Some(at);
        assert!(matches!(muted_init(&mut amp, 0x3b), Err(Error::Transport(_))));
        assert_eq!(amp.log.len(), at);
    }
}
#[test]
fn reserved_interrupt_mask_bits_are_recorded_not_refused() {
    let mut amp = Amp::new();
    amp.ignore = Some((0, 0x3c));
    let r = muted_init(&mut amp, 0x3b).unwrap();
    assert_eq!(r.int_masks, [0xff, 0x00, 0xff, 0xff, 0xff]);
}
#[test]
fn right_woofer_gets_slot_one_and_zero_idle_mask() {
    let mut amp = Amp::new();
    muted_init(&mut amp, 0x3b).unwrap();
    amp.log.clear();
    let cfg = tdm_config(&mut amp, 0x3b).unwrap();
    assert_eq!(cfg, [0x08, 0x03, 0x0e, 0x11, 0x00]);
    assert!(amp.log.contains(&(1, SDOUT_HIZ_1, 0x0f)));
    assert!(amp.log.contains(&(1, SDOUT_HIZ_1 + 1, 0x0f)));
    assert!(amp.log.contains(&(1, SDOUT_HIZ_9, 0x80)));
    assert_eq!(amp.page, 0);
    assert_eq!(mute(&mut amp, 0x3b).unwrap(), 0x81);
    assert!(amp.log.iter().all(|&(p, o, v)| (p, o) != (0, PWR_CTRL) || v & 7 != 0));
}
#[test]
fn speaker_slots_follow_macaudio_masks() {
    assert_eq!([0x38, 0x39, 0x3b, 0x3c].map(|a| playback_slot(a).unwrap().0), [0, 2, 1, 3]);
    assert_eq!(idle_mask(0x39), None);
}
#[test]
fn active_mode_is_only_entered_with_the_digital_volume_at_mute() {
    let mut amp = Amp::new();
    muted_init(&mut amp, 0x3b).unwrap();
    amp.log.clear();
    assert_eq!(activate_digitally_muted(&mut amp, 0x3b).unwrap(), 0x98);
    assert_eq!(amp.log, [(0, DVC, DVC_MUTE), (0, PWR_CTRL, 0x98)]);
    amp.log.clear();
    mute(&mut amp, 0x3b).unwrap();
    assert_eq!(activate_digitally_muted(&mut amp, 0x3b).unwrap(), 0x80);
    let mut stuck = Amp::new();
    muted_init(&mut stuck, 0x3b).unwrap();
    stuck.ignore = Some((0, DVC));
    assert_eq!(activate_digitally_muted(&mut stuck, 0x3b), Err(Error::Readback(0, DVC, DVC_MUTE, 0)));
    assert!(stuck.log.iter().all(|&(p, o, v)| (p, o) != (0, PWR_CTRL) || v & 7 != 0));
}
#[test]
fn latch_classes_follow_the_datasheet_and_cover_every_bit_once() {
    let r = reserved_bits();
    for i in 0..6 {
        assert_eq!(FAULT_BITS[i] & NOTICE_BITS[i], 0);
        assert_eq!(FAULT_BITS[i] | NOTICE_BITS[i] | r[i], 0xff);
    }
    assert_eq!(r, [0x00, 0x87, 0x5f, 0x00, 0x00, 0xf8]);
    // hallow's steady LTCH1 0x02: reserved, not a fault, still reported.
    let steady = Latches { raw: [0, 0x02, 0, 0, 0, 0] };
    assert!(!steady.faulted());
    assert_eq!(steady.reserved(), [0, 0x02, 0, 0, 0, 0]);
    for (reg, bit) in [(0, 0x01), (0, 0x02), (0, 0x04), (0, 0x80), (1, 0x08), (1, 0x10), (2, 0x80), (3, 0x01), (4, 0x80)] {
        let mut raw = [0; 6];
        raw[reg] = bit;
        assert!(Latches { raw }.faulted(), "{reg} {bit:#x}");
    }
    assert!(!Latches { raw: [0x08, 0, 0, 0, 0x10, 0x04] }.faulted());
}
#[test]
fn j413_speaker_settings_match_macaudio() {
    let mut amp = Amp::new();
    muted_init(&mut amp, 0x3b).unwrap();
    amp.regs.insert((0, CHNL_0), 0x28);
    amp.regs.insert((0, DC_BLK0), 0x21);
    amp.regs.insert((0, TDM_CFG2), 0x0e);
    assert_eq!(speaker_settings(&mut amp, 0x3b).unwrap(), [0x1e, 0x21, 0x20, 0x1e]);
    assert_eq!(AMP_GAIN_MB, 1850);
    assert!(tweeter(0x3c) && !tweeter(0x3b));
    let mut stuck = Amp::new();
    muted_init(&mut stuck, 0x3b).unwrap();
    stuck.ignore = Some((0, CHNL_0));
    assert!(matches!(speaker_settings(&mut stuck, 0x3b), Err(Error::Readback(0, CHNL_0, _, _))));
}
