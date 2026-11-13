use super::*;
use crate::fake::{self, Event, Rig};
use crate::gpt::image;
use crate::gpt_edit::{DROSS_TYPE, KEEP_MIN_BLOCKS};

pub(crate) const BLOCKS: u64 = 3_000_000;
const LAST_USABLE: u64 = BLOCKS - 6;
const UNIQUE: [u8; 16] = [0x5a; 16];

/// LUN 0 shaped as the phones' (32 entry slots in one block, userdata to the end of the usable range), on a sparse
/// medium whose every other block reads as filler.
pub(crate) fn rig() -> Rig {
    let r = Rig::phone();
    r.bring_up().unwrap().into_parts();
    let mut h = r.hci();
    h.write(reg::UTRLRSR, 0);
    h.write(reg::UTMRLRSR, 0);
    let mut entries = image::entries_attributed(&[
        ("ssd", 6, 7, 0),
        ("persist", 8, 8199, 0),
        ("system_a", 8200, 9199, 0x007f_0000_0000_0000),
        ("userdata", 9200, LAST_USABLE, 0),
    ]);
    entries.truncate(4096);
    let header = |at, alternate, entries_at| {
        let mut b = vec![0; 4096];
        b[..92].copy_from_slice(&image::header(at, alternate, entries_at, LAST_USABLE, &entries));
        b[80..84].copy_from_slice(&32u32.to_le_bytes());
        image::reseal(&mut b);
        b
    };
    {
        let mut f = r.fake.borrow_mut();
        f.capabilities = 0x1587031f;
        f.hcs = 0x10f;
        f.is = 0x400;
        f.vendor.insert(reg::VERSION, 0x210);
        let mut lu = fake::Lu::sparse(4096, BLOCKS);
        let s = lu.sparse.as_mut().unwrap();
        for (lba, block) in [(1, header(1, BLOCKS - 1, 2)), (2, entries.clone()), (BLOCKS - 2, entries.clone()), (BLOCKS - 1, header(BLOCKS - 1, 1, BLOCKS - 2))] {
            s.data.insert(lba, block.clone());
            s.stable.insert(lba, block);
        }
        f.luns.insert(0, lu);
        f.log.clear();
    }
    r
}
pub(crate) fn plan() -> Plan {
    Plan { lun_blocks: BLOCKS, block_bytes: 4096, userdata: (9200, LAST_USABLE), take: 524_288, unique: UNIQUE }
}
pub(crate) fn writes(r: &Rig) -> Vec<(u8, u8, u64)> {
    r.fake
        .borrow()
        .log
        .iter()
        .filter_map(|e| match *e {
            Event::Scsi { lun, opcode, lba, .. } if opcode != scsi::READ_10 && opcode != scsi::TEST_UNIT_READY
                && opcode != scsi::INQUIRY && opcode != scsi::READ_CAPACITY_10 && opcode != scsi::REQUEST_SENSE => Some((lun, opcode, lba)),
            _ => None,
        })
        .collect()
}

#[test]
fn the_update_writes_the_four_table_blocks_backup_first_and_reads_them_back() {
    let r = rig();
    let mut u = GptUpdate::attach(r.hci(), r.control.clone(), &plan()).unwrap();
    let before_stable = r.fake.borrow().luns[&0].sparse.as_ref().unwrap().stable.clone();
    let done = u.run(&plan()).unwrap();
    u.finish().unwrap();
    assert_eq!(done.written, 4);
    let (d0, d1) = plan().dross();
    assert_eq!(done.before[3], gpt::Partition { name: "userdata".into(), first: 9200, last: LAST_USABLE });
    assert_eq!(done.after[3], gpt::Partition { name: "userdata".into(), first: 9200, last: d0 - 1 });
    assert_eq!(done.after[4], gpt::Partition { name: "dross".into(), first: d0, last: d1 });
    assert_eq!(done.after[..3], done.before[..3]);
    let sync = scsi::SYNCHRONIZE_CACHE_10;
    let w = scsi::WRITE_10;
    assert_eq!(writes(&r), [(0, w, BLOCKS - 2), (0, w, BLOCKS - 1), (0, sync, 0), (0, w, 2), (0, w, 1), (0, sync, 0)]);
    // On the medium: those four blocks changed and are stable, and nothing else was written.
    let f = r.fake.borrow();
    let s = f.luns[&0].sparse.as_ref().unwrap();
    assert_eq!(s.data.keys().copied().collect::<Vec<_>>(), [1, 2, BLOCKS - 2, BLOCKS - 1]);
    assert_eq!(s.data, s.stable);
    for lba in [1, 2, BLOCKS - 2, BLOCKS - 1] {
        assert_ne!(s.stable[&lba], before_stable[&lba]);
    }
    // The other entries, byte for byte, in both arrays.
    for at in [2, BLOCKS - 2] {
        for slot in (0..3).chain(5..32) {
            assert_eq!(s.stable[&at][slot * 128..][..128], before_stable[&at][slot * 128..][..128], "slot {slot}");
        }
        assert_eq!(s.stable[&at][4 * 128..][..16], DROSS_TYPE);
    }
    assert!(f.violations.is_empty(), "{:?}", f.violations);
}

#[test]
fn a_table_already_edited_is_left_alone() {
    let r = rig();
    let mut u = GptUpdate::attach(r.hci(), r.control.clone(), &plan()).unwrap();
    u.run(&plan()).unwrap();
    u.finish().unwrap();
    r.fake.borrow_mut().log.clear();
    let mut again = GptUpdate::attach(r.hci(), r.control.clone(), &plan()).unwrap();
    let done = again.run(&plan()).unwrap();
    again.finish().unwrap();
    assert_eq!(done.written, 0);
    assert_eq!(done.before, done.after);
    assert_eq!(writes(&r), []);
}

#[test]
fn an_unexpected_table_or_unit_writes_nothing() {
    for (case, bad) in [
        ("other userdata", Plan { userdata: (9200, LAST_USABLE - 1), ..plan() }),
        ("too much taken", Plan { take: LAST_USABLE - 9200 + 2 - KEEP_MIN_BLOCKS, ..plan() }),
        ("unique in use", Plan { unique: [0; 16], ..plan() }),
    ] {
        let r = rig();
        let mut u = GptUpdate::attach(r.hci(), r.control.clone(), &plan()).unwrap();
        assert!(matches!(u.run(&bad), Err(UpdateError::Edit(_))), "{case}");
        u.finish().unwrap();
        assert_eq!(writes(&r), [], "{case}");
    }
    let r = rig();
    assert_eq!(GptUpdate::attach(r.hci(), r.control.clone(), &Plan { lun_blocks: BLOCKS - 1, ..plan() }).err(), Some(UpdateError::Unit));
    let r = rig();
    r.fake.borrow_mut().luns.get_mut(&0).unwrap().write_protect = 1;
    assert_eq!(GptUpdate::attach(r.hci(), r.control.clone(), &plan()).err(), Some(UpdateError::Unit));
    assert_eq!(writes(&r), []);
}

#[test]
fn the_gate_admits_only_the_next_sealed_block_and_a_sync_only_after_a_write() {
    let r = rig();
    let mut u = GptUpdate::attach(r.hci(), r.control.clone(), &plan()).unwrap();
    // Nothing sealed: no block at all, and no sync.
    let block = vec![0u8; 4096];
    for lba in [0, 1, 2, 9200, LAST_USABLE, BLOCKS - 1] {
        assert_eq!(u.write(lba, &block), Err(Error::Refused(Refusal::Gate)));
    }
    assert_eq!(u.sync(), Err(Error::Refused(Refusal::Gate)));
    // Sealed: the right block with other bytes, a later block, or two blocks in one command are refused.
    u.sealed.push_back((BLOCKS - 2, vec![1u8; 4096]));
    u.sealed.push_back((BLOCKS - 1, vec![2u8; 4096]));
    assert_eq!(u.write(BLOCKS - 2, &vec![3u8; 4096]), Err(Error::Refused(Refusal::Gate)));
    assert_eq!(u.write(BLOCKS - 1, &vec![2u8; 4096]), Err(Error::Refused(Refusal::Gate)));
    let two = scsi::read_write_10(scsi::WRITE_10, BLOCKS - 2, 2).unwrap();
    assert_eq!(u.write_request(&two, &vec![1u8; 4096]), Err(Error::Refused(Refusal::Gate)));
    assert_eq!(writes(&r), []);
    u.write(BLOCKS - 2, &vec![1u8; 4096]).unwrap();
    u.sync().unwrap();
    assert_eq!(u.sync(), Err(Error::Refused(Refusal::Gate)));
    u.finish().unwrap();
    assert_eq!(writes(&r), [(0, scsi::WRITE_10, BLOCKS - 2), (0, scsi::SYNCHRONIZE_CACHE_10, 0)]);
}
