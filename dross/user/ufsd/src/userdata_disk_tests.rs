use super::*;
use crate::block::{REQUEST_BYTES, Server};
use crate::fake::{self, Event, Rig};
use crate::gpt::image;
use crate::phone_block::Window;
use std::{cell::RefCell, rc::Rc};

const BLOCKS: u64 = 3_000_000;
const LAST_USABLE: u64 = BLOCKS - 6;
const FIRST: u64 = 9200;

#[derive(Clone)]
struct Cpu(Rc<RefCell<Vec<u8>>>);
impl Window for Cpu {
    fn len(&self) -> usize {
        self.0.borrow().len()
    }
    fn write(&self, o: usize, b: &[u8]) {
        self.0.borrow_mut()[o..o + b.len()].copy_from_slice(b)
    }
}
impl ScratchWindow for Cpu {
    fn read(&self, o: usize, b: &mut [u8]) {
        b.copy_from_slice(&self.0.borrow()[o..o + b.len()])
    }
}
fn window() -> Cpu {
    Cpu(Rc::new(RefCell::new(vec![0xa5; WINDOW_BYTES])))
}

/// LUN 0 shaped as the phones' (32 entry slots in one block): `parts` in order, the one named userdata with
/// Android's userdata type unless `kind` says otherwise; on a sparse medium whose other blocks read as filler.
fn rig_with(parts: &[(&str, u64, u64)], kind: [u8; 16]) -> Rig {
    let r = Rig::phone();
    r.bring_up().unwrap().into_parts();
    let mut h = r.hci();
    h.write(reg::UTRLRSR, 0);
    h.write(reg::UTMRLRSR, 0);
    let mut entries = image::entries(parts);
    entries.truncate(4096);
    for (slot, (name, ..)) in parts.iter().enumerate() {
        if *name == NAME {
            entries[slot * 128..][..16].copy_from_slice(&kind);
        }
    }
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
const PHONE: &[(&str, u64, u64)] = &[("ssd", 6, 7), ("persist", 8, 8199), ("system_a", 8200, 9199), ("userdata", FIRST, LAST_USABLE)];
fn rig() -> Rig {
    rig_with(PHONE, USERDATA_TYPE)
}
fn probe(r: &Rig) -> Probe<fake::Bus, fake::Shared> {
    let mut p = Probe::attach(r.hci(), r.control.clone()).unwrap();
    p.identify_lun0().unwrap();
    p
}
/// The disk, with the rig's second DMA region (WINDOW_ADDRESS) as its data buffer.
fn open(r: &Rig) -> UserdataDisk<fake::Bus, fake::Shared, Cpu, fake::Shared> {
    UserdataDisk::open(probe(r), window(), r.window.clone()).ok().unwrap()
}
fn refused(r: &Rig) -> Error {
    let Err((mut p, e)) = UserdataDisk::open(probe(r), window(), r.window.clone()) else { panic!("opened") };
    p.finish().unwrap();
    e
}
/// Commands that change or flush the medium, in order: (LUN, opcode, LBA, blocks).
fn writes(r: &Rig) -> Vec<(u8, u8, u64, u32)> {
    r.fake
        .borrow()
        .log
        .iter()
        .filter_map(|e| match *e {
            Event::Scsi { lun, opcode, lba, count } if opcode == scsi::WRITE_10 || opcode == scsi::SYNCHRONIZE_CACHE_10 => {
                Some((lun, opcode, lba, count))
            }
            _ => None,
        })
        .collect()
}
fn put(r: &Rig, lba: u64, block: Vec<u8>) {
    let mut f = r.fake.borrow_mut();
    let s = f.luns.get_mut(&0).unwrap().sparse.as_mut().unwrap();
    s.data.insert(lba, block.clone());
    s.stable.insert(lba, block);
}

#[test]
fn the_disk_is_exactly_userdata_from_its_first_block() {
    let r = rig();
    let d = open(&r);
    assert_eq!(*d.view(), View { lun: 0, first: FIRST, blocks: LAST_USABLE + 1 - FIRST, block_size: 4096, writable: true });
}

#[test]
fn missing_ambiguous_not_last_or_other_type_userdata_is_refused() {
    let base = &PHONE[..3];
    let r = rig_with(base, USERDATA_TYPE);
    assert_eq!(refused(&r), Error::Refused(Refusal::NotInGpt("userdata".into())));
    let r = rig_with(&[base[0], base[1], base[2], ("userdata", FIRST, LAST_USABLE - 10), ("frp", LAST_USABLE - 9, LAST_USABLE)], USERDATA_TYPE);
    assert_eq!(refused(&r), Error::Refused(Refusal::Gate));
    let r = rig_with(&[base[0], ("userdata", 8, 8199), base[2], ("userdata", FIRST, LAST_USABLE)], USERDATA_TYPE);
    assert_eq!(refused(&r), Error::Refused(Refusal::AmbiguousName("userdata".into())));
    let r = rig_with(PHONE, [0xaf; 16]);
    assert_eq!(refused(&r), Error::Refused(Refusal::Gate));
    let r = rig();
    r.fake.borrow_mut().luns.get_mut(&0).unwrap().write_protect = 1;
    assert_eq!(refused(&r), Error::Refused(Refusal::LunWriteProtected));
    assert_eq!(writes(&r), []);
}

#[test]
fn blocks_written_land_inside_userdata_read_back_and_flush_syncs_before_answering() {
    let r = rig();
    let mut d = open(&r);
    let blocks = d.view().blocks;
    for (i, lba) in [0, 1, blocks - 1].into_iter().enumerate() {
        d.window().write(0, &[i as u8 + 1; 4096]);
        d.write(lba, 1).unwrap();
    }
    d.window().write(0, &[0x77; 8192]);
    d.write(10, 2).unwrap();
    assert!(d.dirty());
    d.flush().unwrap();
    assert!(!d.dirty());
    // When FLUSH has answered, the blocks are stable (the fake moves data to `stable` only on SYNCHRONIZE CACHE).
    {
        let f = r.fake.borrow();
        let s = f.luns[&0].sparse.as_ref().unwrap();
        assert_eq!(s.stable[&LAST_USABLE], vec![3; 4096]);
        assert_eq!(s.stable[&(FIRST + 11)], vec![0x77; 4096]);
    }
    d.window().write(0, &[0; 8192]);
    d.read(blocks - 1, 1).unwrap();
    let mut got = [0u8; 4096];
    d.window().read(0, &mut got);
    assert_eq!(got, [3; 4096]);
    d.stop().unwrap();
    // One command per request, whatever its length.
    let w = scsi::WRITE_10;
    assert_eq!(
        writes(&r),
        [(0, w, FIRST, 1), (0, w, FIRST + 1, 1), (0, w, LAST_USABLE, 1), (0, w, FIRST + 10, 2), (0, scsi::SYNCHRONIZE_CACHE_10, 0, 0)]
    );
    assert!(r.fake.borrow().violations.is_empty());
}

#[test]
fn nothing_outside_userdata_is_reachable() {
    let r = rig();
    let mut d = open(&r);
    let blocks = d.view().blocks;
    for (lba, count) in [(blocks, 1), (blocks - 1, 2), (u64::MAX, 1), (0, 17), (0, 0)] {
        assert_eq!(d.write(lba, count), Err(Error::OutOfRange), "{lba} {count}");
        assert_eq!(d.read(lba, count), Err(Error::OutOfRange), "{lba} {count}");
    }
    for opcode in [scsi::WRITE_10, scsi::READ_10] {
        // The blocks either side, the GPT, persist, and runs that start inside but end outside.
        for (lba, count) in [(FIRST - 1, 1), (LAST_USABLE + 1, 1), (0, 1), (1, 1), (2, 1), (8, 1), (8199, 1), (BLOCKS - 1, 1),
            (BLOCKS - 2, 1), (FIRST - 1, 2), (LAST_USABLE, 2), (LAST_USABLE - 14, 16)]
        {
            let cdb = scsi::read_write_10(opcode, lba, count).unwrap();
            assert_eq!(d.transfer(&cdb), Err(Error::Refused(Refusal::Gate)), "{opcode:#x} {lba} {count}");
        }
        // More than the window, none at all, and the last whole window inside.
        for count in [MAX_BLOCKS + 1, 0] {
            let cdb = scsi::read_write_10(opcode, FIRST, count).unwrap();
            assert_eq!(d.transfer(&cdb), Err(Error::Refused(Refusal::Gate)), "{opcode:#x} {count}");
        }
        assert!(d.transfer(&scsi::read_write_10(opcode, LAST_USABLE + 1 - MAX_BLOCKS as u64, MAX_BLOCKS).unwrap()).is_ok());
    }
    for lba in [FIRST - 1, LAST_USABLE + 1, 0, 1, 8, BLOCKS - 1] {
        assert_eq!(d.probe.read_one(lba), Err(Error::OutOfRange), "{lba}");
    }
    // Any other command: WRITE(16), WRITE SAME, a WRITE(10) with other bytes set.
    for change in [|c: &mut Cdb| c[0] = 0x8a, |c: &mut Cdb| c[0] = 0x41, |c: &mut Cdb| c[1] = 0x08, |c: &mut Cdb| c[9] = 1] {
        let mut cdb = scsi::read_write_10(scsi::WRITE_10, FIRST, 1).unwrap();
        change(&mut cdb);
        assert_eq!(d.transfer(&cdb), Err(Error::Refused(Refusal::Gate)), "{cdb:x?}");
    }
    assert_eq!(writes(&r), [(0, scsi::WRITE_10, LAST_USABLE + 1 - MAX_BLOCKS as u64, MAX_BLOCKS)]);
    d.stop().unwrap();
}

#[test]
fn the_block_protocol_serves_it() {
    let r = rig();
    let mut d = open(&r);
    let blocks = d.view().blocks;
    let mut server = Server::new();
    let request = |op: u8, lba: u64, count: u32| {
        let mut q = [0u8; REQUEST_BYTES];
        q[0] = op;
        q[1..9].copy_from_slice(&lba.to_le_bytes());
        q[9..13].copy_from_slice(&count.to_le_bytes());
        q
    };
    let info = server.serve(&mut d, &request(0, 0, 0), 1);
    assert_eq!(&info.as_bytes()[8..12], &4096u32.to_le_bytes());
    assert_eq!(&info.as_bytes()[12..20], &blocks.to_le_bytes());
    let status = |reply: crate::block::Reply| i64::from_le_bytes(reply.as_bytes()[..8].try_into().unwrap());
    assert_eq!(status(server.serve(&mut d, &request(2, blocks, 1), 13)), -22);
    assert_eq!(status(server.serve(&mut d, &request(2, 5, 1), 13)), 0);
    assert_eq!(status(server.serve(&mut d, &request(3, 0, 0), 1)), 0);
    assert_eq!(status(server.serve(&mut d, &request(4, 5, 1), 13)), -22);
    d.stop().unwrap();
    assert_eq!(writes(&r), [(0, scsi::WRITE_10, FIRST + 5, 1), (0, scsi::SYNCHRONIZE_CACHE_10, 0, 0)]);
}

fn ext4(incompat: u32, last_mounted: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; 4096];
    b[1024 + 56..1024 + 58].copy_from_slice(&[0x53, 0xef]);
    b[1024 + 96..1024 + 100].copy_from_slice(&incompat.to_le_bytes());
    b[1024 + 136..1024 + 136 + last_mounted.len()].copy_from_slice(last_mounted);
    b
}

#[test]
fn android_file_systems_are_told_from_others() {
    let two = |first: Vec<u8>| [first, vec![0; 4096]].concat();
    let mut f2fs = vec![0u8; 4096];
    f2fs[1024..1028].copy_from_slice(&0xf2f5_2010u32.to_le_bytes());
    assert_eq!(android_filesystem(&two(f2fs)), Some(Android::F2fs));
    assert_eq!(android_filesystem(&two(ext4(0x2c2, b"/data"))), Some(Android::Ext4));
    assert_eq!(android_filesystem(&two(ext4(0x2c2, b"/data/"))), Some(Android::Ext4));
    assert_eq!(android_filesystem(&two(ext4(0x1_02c2, b""))), Some(Android::Ext4));
    // Dross's own (fsd's lwext4: never mounted by Linux, no encryption), and anything else, are left alone.
    assert_eq!(android_filesystem(&two(ext4(0x2c2, b""))), None);
    assert_eq!(android_filesystem(&two(ext4(0x2c2, b"/database"))), None);
    assert_eq!(android_filesystem(&two(vec![0; 4096])), None);
    assert_eq!(android_filesystem(&[0; 100]), None);
}

#[test]
fn android_ext4_or_f2fs_is_cleared_once_and_nothing_else_is() {
    let mut f2fs = vec![0x33u8; 4096];
    f2fs[1024..1028].copy_from_slice(&0xf2f5_2010u32.to_le_bytes());
    for (head, kind) in [(ext4(0x1_02c2, b"/data"), Android::Ext4), (f2fs, Android::F2fs)] {
        let r = rig();
        put(&r, FIRST, head);
        put(&r, FIRST + CLEARED_BLOCKS, vec![0x44; 4096]);
        let mut d = open(&r);
        assert_eq!(d.replace_android(), Ok(Some(kind)));
        // Now it reads as a new disk, and a second look clears nothing.
        r.fake.borrow_mut().log.clear();
        assert_eq!(d.replace_android(), Ok(None));
        assert_eq!(writes(&r), []);
        d.stop().unwrap();
        let f = r.fake.borrow();
        let s = f.luns[&0].sparse.as_ref().unwrap();
        for lba in FIRST..FIRST + CLEARED_BLOCKS {
            assert_eq!(s.stable[&lba], vec![0; 4096], "{lba}");
        }
        assert_eq!(s.stable[&(FIRST + CLEARED_BLOCKS)], vec![0x44; 4096]);
        assert!(!s.stable.contains_key(&(FIRST - 1)));
    }
    // Dross's own file system is never touched.
    let r = rig();
    put(&r, FIRST, ext4(0x2c2, b""));
    let mut d = open(&r);
    assert_eq!(d.replace_android(), Ok(None));
    d.stop().unwrap();
    assert_eq!(writes(&r), []);
}

#[test]
fn every_command_is_a_read_a_write_inside_or_a_sync() {
    let r = rig();
    put(&r, FIRST, ext4(0, b"/data"));
    let mut d = open(&r);
    d.replace_android().unwrap();
    d.window().write(0, &[1; 65536]);
    d.write(0, 16).unwrap();
    d.read(100, 16).unwrap();
    d.flush().unwrap();
    d.stop().unwrap();
    for event in &r.fake.borrow().log {
        if let Event::Scsi { lun, opcode, lba, .. } = *event {
            assert_eq!(lun, 0);
            match opcode {
                scsi::WRITE_10 => assert!((FIRST..=LAST_USABLE).contains(&lba), "{event:?}"),
                scsi::READ_10 | scsi::SYNCHRONIZE_CACHE_10 | scsi::TEST_UNIT_READY | scsi::INQUIRY | scsi::READ_CAPACITY_10
                | scsi::REQUEST_SENSE => {}
                _ => panic!("{event:?}"),
            }
        }
    }
}

#[test]
fn a_forced_clear_zeroes_the_head_of_any_file_system_and_nothing_past_it() {
    let r = rig();
    // Dross's own ext4, which replace_android leaves alone.
    put(&r, FIRST, ext4(0x2c2, b""));
    put(&r, FIRST + CLEARED_BLOCKS, vec![0x44; 4096]);
    let mut d = open(&r);
    assert_eq!(d.replace_android(), Ok(None));
    d.clear_head().unwrap();
    d.stop().unwrap();
    assert_eq!(writes(&r), [(0, scsi::WRITE_10, FIRST, CLEARED_BLOCKS as u32), (0, scsi::SYNCHRONIZE_CACHE_10, 0, 0)]);
    let f = r.fake.borrow();
    let s = f.luns[&0].sparse.as_ref().unwrap();
    for lba in FIRST..FIRST + CLEARED_BLOCKS {
        assert_eq!(s.stable[&lba], vec![0; 4096], "{lba}");
    }
    assert_eq!(s.stable[&(FIRST + CLEARED_BLOCKS)], vec![0x44; 4096]);
}
