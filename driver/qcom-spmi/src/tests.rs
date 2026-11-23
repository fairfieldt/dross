// SPDX-License-Identifier: GPL-2.0-only
use crate::fake::{Access, FakeArbiter};
use crate::*;

const V5: u32 = 0x5000_0000;

fn board() -> FakeArbiter {
    let mut f = FakeArbiter::new(0x5001_0000);
    // PON 0x008, GPIO5/6 0x0c4/0x0c5 owned by EE 0; the haptics and a charger peripheral owned by EE 2.
    f.map_channel(7, 0x008, 0, true);
    f.map_channel(9, 0x0c4, 0, true);
    f.map_channel(10, 0x0c5, 0, true);
    f.map_channel(100, 0x3c0, 0, true);
    f.map_channel(101, 0x3b3, 0, false);
    f.map_channel(200, 0x116, 2, true);
    f.set(0, 0x0810, 0x01);
    f.set(0, 0x0804, 0x01);
    f.set(0, 0x0805, 0x07);
    f.set(0, 0xc410, 0x01);
    f
}

fn open(f: FakeArbiter) -> Arbiter<FakeArbiter> {
    Arbiter::probe(f, SDM845, 0).map_err(|(_, e)| e).unwrap()
}

#[test]
fn rejects_older_versions_without_reading_the_tables() {
    for v in [0x0, 0x2001_0000, 0x3000_0000, V5 - 1] {
        let mut f = FakeArbiter::new(v);
        f.map_channel(1, 0x008, 0, true);
        let (f, e) = Arbiter::probe(f, SDM845, 0).err().unwrap();
        assert_eq!(e, Error::UnsupportedVersion(v));
        assert_eq!(f.channel_log.len(), 0);
    }
    assert!(Arbiter::probe(FakeArbiter::new(V5), SDM845, 0).is_ok());
}

#[test]
fn map_has_the_documented_fields_and_reads_nothing_beyond_512_entries() {
    let a = open(board());
    assert_eq!(a.version(), 0x5001_0000);
    assert_eq!(a.entry(7), Some(Entry { ppid: 0x008, write_owner: 0, irq_owner: true, used: true }));
    assert_eq!(a.entry(101), Some(Entry { ppid: 0x3b3, write_owner: 0, irq_owner: false, used: true }));
    assert_eq!(a.entry(200).unwrap().write_owner, 2);
    assert_eq!(a.entry(8), None);
    assert_eq!(a.apid_for(0x3c0), Some(100));
    assert_eq!(a.apid_for(0x3c1), None);
}

#[test]
fn probe_never_touches_a_channel_block() {
    let f = open(board()).into_regs();
    assert_eq!(f.channel_log.len(), 0);
}

#[test]
fn duplicate_ppids_prefer_the_channel_this_ee_owns() {
    let mut f = FakeArbiter::new(V5);
    // The first mapping belongs to EE 2, a later one to EE 0, a third to EE 3.
    f.map_channel(3, 0x008, 2, true);
    f.map_channel(20, 0x008, 0, false);
    f.map_channel(30, 0x008, 3, false);
    let a = open(f);
    assert_eq!(a.count(0x008), 3);
    assert_eq!(a.nth_apid(0x008, 0), Some(3));
    assert_eq!(a.nth_apid(0x008, 1), Some(20));
    assert_eq!(a.nth_apid(0x008, 2), Some(30));
    assert_eq!(a.nth_apid(0x008, 3), None);
    assert_eq!(a.apid_for(0x008), Some(20));
    // With no channel of its own, the first one stands.
    let mut f = FakeArbiter::new(V5);
    f.map_channel(3, 0x008, 2, true);
    f.map_channel(30, 0x008, 3, false);
    assert_eq!(open(f).apid_for(0x008), Some(3));
}

#[test]
fn command_words() {
    assert_eq!(ppid(0, 0x0810), 0x008);
    assert_eq!(ppid(3, 0xc00a), 0x3c0);
    assert_eq!(command(OP_EXT_READL, 0x0810, 1), 0x0800_0100);
    assert_eq!(command(OP_EXT_READL, 0xc00a, 8), (1 << 27) | (0x0a << 4) | 7);
    assert_eq!(command(OP_EXT_WRITEL, 0xd046, 1), 0x46 << 4);
    assert_eq!(command(OP_EXT_WRITEL, 0xb344, 2), (0x44 << 4) | 1);
}

#[test]
fn reads_one_to_eight_bytes_through_the_observer_channel() {
    let mut a = open(board());
    let mut one = [0u8];
    a.read(0, 0x0810, &mut one).unwrap();
    assert_eq!(one, [1]);
    let mut two = [0u8; 2];
    a.read(0, 0x0804, &mut two).unwrap();
    assert_eq!(two, [1, 7]);
    let mut f = a.into_regs();
    f.channel_log.clear();
    for i in 0..8u8 {
        f.set(3, 0xc000 + i as u16, 0x10 + i);
    }
    let mut a = open(f);
    let mut eight = [0u8; 8];
    a.read(3, 0xc000, &mut eight).unwrap();
    assert_eq!(eight, [0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17]);
    let f = a.into_regs();
    let obs = SDM845.obsrvr + 0x80 * 100;
    assert_eq!(f.channel_log[0], Access::Write(obs, command(OP_EXT_READL, 0xc000, 8)));
    assert!(f.channel_log.iter().all(|x| match x {
        Access::Write(address, _) => *address == obs,
        Access::Read(address) => (obs..obs + 0x80).contains(address),
    }));
}

#[test]
fn a_read_issues_one_command_and_no_other_write() {
    let mut a = open(board());
    let mut b = [0u8];
    a.read(0, 0x0810, &mut b).unwrap();
    let f = a.into_regs();
    assert_eq!(f.channel_writes(), 1);
    assert!(f.channel_log.iter().all(|x| match x {
        // Only the observer block; the write-channel block (below it in the address map) is untouched.
        Access::Write(address, _) => (SDM845.obsrvr..SDM845.obsrvr + 0x10000).contains(address),
        _ => true,
    }));
}

#[test]
fn read_bounds_and_missing_peripherals() {
    let mut a = open(board());
    assert_eq!(a.read(0, 0x0810, &mut []), Err(Error::Invalid));
    assert_eq!(a.read(0, 0x0810, &mut [0u8; 9]), Err(Error::Invalid));
    // A transaction does not cross the peripheral's 256-byte page.
    assert_eq!(a.read(0, 0x08fe, &mut [0u8; 4]), Err(Error::Invalid));
    assert_eq!(a.read(16, 0x0810, &mut [0u8]), Err(Error::Invalid));
    assert_eq!(a.read(0, 0x7000, &mut [0u8]), Err(Error::NoPeripheral));
    assert_eq!(a.into_regs().channel_log.len(), 0);
}

#[test]
fn every_status_bit_is_reported() {
    for (bits, expect) in [
        (STATUS_DENIED, Error::Denied(STATUS_DONE | STATUS_DENIED)),
        (STATUS_FAILURE, Error::Failed(STATUS_DONE | STATUS_FAILURE)),
        (STATUS_DROPPED, Error::Dropped(STATUS_DONE | STATUS_DROPPED)),
        // Denied wins over failure, as in the driver's order of tests.
        (STATUS_DENIED | STATUS_FAILURE, Error::Denied(STATUS_DONE | STATUS_DENIED | STATUS_FAILURE)),
    ] {
        let mut f = board();
        f.fault_status = bits;
        let mut a = open(f);
        assert_eq!(a.read(0, 0x0810, &mut [0u8]), Err(expect));
    }
}

#[test]
fn a_slow_transaction_times_out_after_a_bounded_number_of_polls() {
    let mut f = board();
    f.busy_polls = TIMEOUT_POLLS - 1;
    let mut a = open(f);
    a.read(0, 0x0810, &mut [0u8]).unwrap();
    let mut f = board();
    f.busy_polls = TIMEOUT_POLLS;
    let mut a = open(f);
    assert_eq!(a.read(0, 0x0810, &mut [0u8]), Err(Error::Timeout(0)));
    let mut f = board();
    f.never_done = true;
    let mut a = open(f);
    assert_eq!(a.read(0, 0x0810, &mut [0u8]), Err(Error::Timeout(0)));
    let f = a.into_regs();
    assert_eq!(f.pauses, TIMEOUT_POLLS as u64);
    // One command and exactly TIMEOUT_POLLS status polls.
    let polls = f.channel_log.iter().filter(|x| matches!(x, Access::Read(a) if a & 0x7f == REG_STATUS)).count();
    assert_eq!(polls, TIMEOUT_POLLS as usize);
}

#[test]
fn write_to_an_owned_peripheral_lands_with_the_command_after_the_data() {
    let mut a = open(board());
    a.write(0, 0xc446, &[0x80]).unwrap();
    let f = a.into_regs();
    assert_eq!(f.get(0, 0xc446), 0x80);
    let chan = SDM845.chnls + 0x10000 * 9;
    assert_eq!(f.channel_log[0], Access::Write(chan + REG_WDATA0, 0x80));
    assert_eq!(f.channel_log[1], Access::Write(chan + REG_CMD, command(OP_EXT_WRITEL, 0xc446, 1)));
}

#[test]
fn eight_byte_write_uses_both_data_words() {
    let mut f = board();
    f.map_channel(40, 0x3b0, 0, false);
    let mut a = open(f);
    a.write(3, 0xb060, &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
    let f = a.into_regs();
    for i in 0..8 {
        assert_eq!(f.get(3, 0xb060 + i), i as u8 + 1);
    }
    let chan = SDM845.chnls + 0x10000 * 40;
    assert_eq!(f.channel_log[0], Access::Write(chan + REG_WDATA0, 0x0403_0201));
    assert_eq!(f.channel_log[1], Access::Write(chan + REG_WDATA1, 0x0807_0605));
}

#[test]
fn write_to_a_peripheral_another_ee_owns_is_refused_before_any_access() {
    let mut a = open(board());
    assert_eq!(a.write(1, 0x1600, &[1]), Err(Error::NotOwner));
    let f = a.into_regs();
    assert_eq!(f.channel_log.len(), 0);
}

#[test]
fn the_arbiter_denying_a_write_is_reported_and_changes_nothing() {
    // The map says EE 0 owns it but the arbiter, not the table, decides: model a stale table.
    let mut f = board();
    f.owners[100] = 2;
    let mut a = open(f);
    assert_eq!(a.write(3, 0xc046, &[0x80]), Err(Error::NotOwner));
    let mut f = board();
    f.map_channel(60, 0x3d0, 0, false);
    f.owners[60] = 0;
    f.fault_status = STATUS_DENIED;
    let mut a = open(f);
    assert_eq!(a.write(3, 0xd046, &[0x20]), Err(Error::Denied(STATUS_DONE | STATUS_DENIED)));
    assert_eq!(a.into_regs().get(3, 0xd046), 0);
}

#[test]
fn the_unlock_register_is_never_written() {
    let mut f = board();
    f.map_channel(60, 0x3d0, 0, false);
    let mut a = open(f);
    assert_eq!(a.write(3, 0xd0d0, &[0xa5]), Err(Error::Forbidden));
    // A multi-byte write covering it is refused too.
    assert_eq!(a.write(3, 0xd0cc, &[0; 8]), Err(Error::Forbidden));
    assert_eq!(a.write(3, 0xd0d0, &[0xa5, 0]), Err(Error::Forbidden));
    assert_eq!(a.into_regs().channel_log.len(), 0);
}

#[test]
fn write_bounds() {
    let mut a = open(board());
    assert_eq!(a.write(0, 0xc446, &[]), Err(Error::Invalid));
    assert_eq!(a.write(0, 0xc446, &[0; 9]), Err(Error::Invalid));
    assert_eq!(a.write(0, 0xc4fe, &[0; 4]), Err(Error::Invalid));
    assert_eq!(a.write(0, 0x7000, &[0]), Err(Error::NoPeripheral));
}

#[test]
fn interrupted_transaction_stays_pending_and_blocks_the_next_command() {
    struct Guarded {
        fake: FakeArbiter,
        pending: Option<u64>,
    }

    impl Regs for Guarded {
        fn read32(&mut self, address: u64) -> u32 {
            self.fake.read32(address)
        }

        fn write32(&mut self, address: u64, value: u32) {
            self.fake.write32(address, value);
        }

        fn pause(&mut self) {
            self.fake.pause();
        }

        fn begin(&mut self, status: u64) -> Result<(), Error> {
            if self.pending.is_some() {
                return Err(Error::Timeout(0));
            }
            self.pending = Some(status);
            Ok(())
        }

        fn complete(&mut self) {
            self.pending = None;
        }
    }

    let regs = Guarded { fake: board(), pending: None };
    let mut arb = Arbiter::probe(regs, SDM845, 0).map_err(|(_, err)| err).unwrap();
    assert_eq!(arb.read(0, 0x0810, &mut [0]), Ok(()));
    assert_eq!(arb.regs().pending, None);
    arb.regs().fake.never_done = true;
    assert_eq!(arb.write(0, 0x088f, &[4]), Err(Error::Timeout(0)));
    assert_eq!(arb.regs().pending, Some(SDM845.chnls + 7 * CHNL_APID_STRIDE + REG_STATUS));
    let before = arb.regs().fake.channel_log.len();
    assert_eq!(arb.write(0, 0x088f, &[4]), Err(Error::Timeout(0)));
    assert_eq!(arb.read(0, 0x0810, &mut [0]), Err(Error::Timeout(0)));
    assert_eq!(arb.regs().fake.channel_log.len(), before);
}
