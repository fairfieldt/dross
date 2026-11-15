use super::*;
use crate::fake::{self, Event, Fault, Match, Rig};
use crate::slot_mark::tests::{BACKUP_ENTRIES, BLOCKS, FRESH_A, OTHER_B, table};
use crate::slot_mark::{ACTIVE, SUCCESSFUL};

/// The phone rig with LUN 4 shaped as the 6T's (786432 blocks, 96 entries, power-on write protection configured but
/// not enabled), on a sparse medium whose every other block reads as filler. `boot_a`/`boot_b` attributes as given.
fn rig(boot_a: u64, boot_b: u64) -> Rig {
    let r = Rig::phone();
    r.bring_up().unwrap().into_parts();
    let mut h = r.hci();
    h.write(reg::UTRLRSR, 0);
    h.write(reg::UTMRLRSR, 0);
    let (p, b) = table(boot_a, boot_b);
    {
        let mut f = r.fake.borrow_mut();
        f.capabilities = 0x1587031f;
        f.hcs = 0x10f;
        f.is = 0x400;
        f.vendor.insert(reg::VERSION, 0x210);
        f.power_on_wp = false;
        let mut lu = fake::Lu::sparse(4096, BLOCKS);
        lu.write_protect = 1;
        let s = lu.sparse.as_mut().unwrap();
        let mut blocks = alloc::vec![(1, p.header.clone()), (BLOCKS - 1, b.header.clone())];
        for (i, chunk) in p.entries.chunks_exact(4096).enumerate() {
            blocks.push((2 + i as u64, chunk.to_vec()));
            blocks.push((BACKUP_ENTRIES + i as u64, chunk.to_vec()));
        }
        for (lba, block) in blocks {
            s.data.insert(lba, block.clone());
            s.stable.insert(lba, block);
        }
        f.luns.insert(SLOTS_LUN, lu);
        f.log.clear();
    }
    r
}
/// Every command that isn't a read or an identification: (LUN, opcode, LBA).
fn writes(r: &Rig) -> Vec<(u8, u8, u64)> {
    r.fake
        .borrow()
        .log
        .iter()
        .filter_map(|e| match *e {
            Event::Scsi { lun, opcode, lba, .. } if !matches!(opcode, scsi::READ_10 | scsi::TEST_UNIT_READY | scsi::INQUIRY
                | scsi::READ_CAPACITY_10 | scsi::REQUEST_SENSE) => Some((lun, opcode, lba)),
            _ => None,
        })
        .collect()
}
fn stable(r: &Rig) -> alloc::collections::BTreeMap<u64, Vec<u8>> {
    r.fake.borrow().luns[&SLOTS_LUN].sparse.as_ref().unwrap().stable.clone()
}
/// Both copies as the medium's stable state holds them.
fn copies(r: &Rig) -> (Copy, Copy) {
    let s = stable(r);
    let entries = |at: u64| (0..3).flat_map(|i| s[&(at + i)].clone()).collect::<Vec<u8>>();
    (
        Copy { header_at: 1, header: s[&1].clone(), entries: entries(2) },
        Copy { header_at: BLOCKS - 1, header: s[&(BLOCKS - 1)].clone(), entries: entries(BACKUP_ENTRIES) },
    )
}

#[test]
fn the_slot_is_marked_with_four_writes_backup_first_and_read_back() {
    let r = rig(FRESH_A, OTHER_B);
    let before = stable(&r);
    let mut u = SlotUpdate::attach(r.hci(), r.control.clone()).unwrap();
    let done = u.run('a').unwrap();
    u.finish().unwrap();
    assert_eq!(done, Marked { before: FRESH_A, after: FRESH_A | SUCCESSFUL, written: 4 });
    let (sync, w) = (scsi::SYNCHRONIZE_CACHE_10, scsi::WRITE_10);
    assert_eq!(writes(&r), [(4, w, BACKUP_ENTRIES), (4, w, BLOCKS - 1), (4, sync, 0), (4, w, 2), (4, w, 1), (4, sync, 0)]);
    // On the medium: exactly those four blocks changed, and the table is the marked one in both copies.
    let after = stable(&r);
    let changed: Vec<u64> = after.keys().copied().filter(|lba| before.get(lba) != after.get(lba)).collect();
    assert_eq!(changed, [1, 2, BACKUP_ENTRIES, BLOCKS - 1]);
    let (p, b) = copies(&r);
    assert_eq!(slot_mark::plan(&p, &b, BLOCKS, 4096, 'a'), Ok(State::Done(FRESH_A | SUCCESSFUL)));
    // fPowerOnWPEn was read, on this unit only, and no other unit was touched.
    assert!(r.fake.borrow().log.iter().any(|e| matches!(e, Event::Query { opcode: upiu::OP_READ_FLAG, idn: upiu::FLAG_POWER_ON_WP, .. })));
    assert!(r.fake.borrow().log.iter().all(|e| !matches!(e, Event::Scsi { lun, .. } if *lun != SLOTS_LUN)));
    r.assert_clean();

    // The next boot finds it marked and writes nothing.
    r.fake.borrow_mut().log.clear();
    let mut u = SlotUpdate::attach(r.hci(), r.control.clone()).unwrap();
    assert_eq!(u.run('a').unwrap(), Marked { before: FRESH_A | SUCCESSFUL, after: FRESH_A | SUCCESSFUL, written: 0 });
    u.finish().unwrap();
    assert_eq!(writes(&r), []);
}

#[test]
fn a_table_already_marked_is_left_alone() {
    let r = rig(FRESH_A | SUCCESSFUL, OTHER_B);
    let mut u = SlotUpdate::attach(r.hci(), r.control.clone()).unwrap();
    assert_eq!(u.run('a').unwrap().written, 0);
    u.finish().unwrap();
    assert_eq!(writes(&r), []);
}

#[test]
fn refusals_write_nothing() {
    let refused = |r: &Rig, slot| {
        let before = stable(r);
        let result = SlotUpdate::attach(r.hci(), r.control.clone()).and_then(|mut u| {
            let result = u.run(slot);
            u.finish().unwrap();
            result
        });
        assert_eq!(writes(r), [], "{result:?}");
        assert_eq!(stable(r), before);
        result.unwrap_err()
    };
    // The bootloader said another slot than the GPT's active one, or both or neither are active.
    assert_eq!(refused(&rig(FRESH_A, OTHER_B), 'b'), UpdateError::Mark(MarkError::NotActive));
    assert_eq!(refused(&rig(FRESH_A, OTHER_B | ACTIVE), 'a'), UpdateError::Mark(MarkError::NotActive));
    assert_eq!(refused(&rig(FRESH_A, OTHER_B), 'x'), UpdateError::Mark(MarkError::NoSuchSlot));
    // Write-protected now: power-on protection enabled, or permanent.
    let r = rig(FRESH_A, OTHER_B);
    r.fake.borrow_mut().power_on_wp = true;
    assert_eq!(refused(&r, 'a'), UpdateError::WriteProtected(1, true));
    let r = rig(FRESH_A, OTHER_B);
    r.fake.borrow_mut().luns.get_mut(&SLOTS_LUN).unwrap().write_protect = 2;
    assert_eq!(refused(&r, 'a'), UpdateError::WriteProtected(2, false));
    // A boot LUN is refused from its descriptor, before anything is read.
    let r = rig(FRESH_A, OTHER_B);
    r.fake.borrow_mut().luns.get_mut(&SLOTS_LUN).unwrap().boot_lun = 1;
    assert_eq!(refused(&r, 'a'), UpdateError::Probe(Error::Refused(Refusal::BootLun(4))));
    // A copy that doesn't check out.
    let r = rig(FRESH_A, OTHER_B);
    {
        let mut f = r.fake.borrow_mut();
        let s = f.luns.get_mut(&SLOTS_LUN).unwrap().sparse.as_mut().unwrap();
        s.data.get_mut(&(BACKUP_ENTRIES + 1)).unwrap()[5] ^= 1;
    }
    assert_eq!(refused(&r, 'a'), UpdateError::Mark(MarkError::Table(gpt::GptError::EntriesCrc)));
}

#[test]
fn a_refused_backup_write_leaves_the_primary_untouched() {
    let r = rig(FRESH_A, OTHER_B);
    let before = stable(&r);
    r.fake.borrow_mut().inject(Match::Scsi(scsi::WRITE_10), Fault::Check(Some((7, 0x27, 0))));
    let mut u = SlotUpdate::attach(r.hci(), r.control.clone()).unwrap();
    assert!(matches!(u.run('a'), Err(UpdateError::Probe(Error::Sense(_)))));
    assert!(!u.uncertain());
    u.finish().unwrap();
    assert_eq!(writes(&r), [(4, scsi::WRITE_10, BACKUP_ENTRIES)]);
    assert_eq!(stable(&r), before);
}

#[test]
fn only_the_next_sealed_block_can_be_written() {
    let r = rig(FRESH_A, OTHER_B);
    let mut u = SlotUpdate::attach(r.hci(), r.control.clone()).unwrap();
    // Nothing is sealed before run: any write is refused at the gate.
    assert_eq!(u.write(2, &[0; 4096]), Err(Error::Refused(Refusal::Gate)));
    let (p, b) = table(FRESH_A, OTHER_B);
    let State::Ready(mark) = slot_mark::plan(&p, &b, BLOCKS, 4096, 'a').unwrap() else { panic!() };
    let planned = slot_mark::writes(&mark, 4096, (2, BACKUP_ENTRIES));
    u.sealed = planned.iter().map(|(l, b)| (*l, b.to_vec())).collect();
    // Out of order, other bytes, or two blocks at once.
    assert_eq!(u.write(planned[1].0, planned[1].1), Err(Error::Refused(Refusal::Gate)));
    let mut other = planned[0].1.to_vec();
    other[0] ^= 1;
    assert_eq!(u.write(planned[0].0, &other), Err(Error::Refused(Refusal::Gate)));
    let two = scsi::read_write_10(scsi::WRITE_10, planned[0].0, 2).unwrap();
    assert_eq!(u.write_request(&two, planned[0].1), Err(Error::Refused(Refusal::Gate)));
    // A sync before any write.
    assert_eq!(u.sync(), Err(Error::Refused(Refusal::Gate)));
    u.finish().unwrap();
    assert_eq!(writes(&r), []);
}
