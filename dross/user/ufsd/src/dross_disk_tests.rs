use super::*;
use crate::block::{REQUEST_BYTES, Server};
use crate::fake::{Event, Rig};
use crate::probe::gpt_update::{
    GptUpdate,
    tests::{BLOCKS, plan, rig, writes},
};
use crate::phone_block::Window;
use std::{cell::RefCell, rc::Rc};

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

/// The phone-shaped LUN 0 after gpt_update made the dross partition.
fn edited() -> Rig {
    let r = rig();
    let mut u = GptUpdate::attach(r.hci(), r.control.clone(), &plan()).unwrap();
    u.run(&plan()).unwrap();
    u.finish().unwrap();
    r.fake.borrow_mut().log.clear();
    r
}
fn open(r: &Rig) -> DrossDisk<crate::fake::Bus, crate::fake::Shared, Cpu> {
    let mut p = Probe::attach(r.hci(), r.control.clone()).unwrap();
    p.identify_lun0().unwrap();
    DrossDisk::open(p, window()).ok().unwrap()
}

#[test]
fn the_disk_is_exactly_the_dross_extent() {
    let r = edited();
    let d = open(&r);
    let (first, last) = plan().dross();
    assert_eq!(*d.view(), View { lun: 0, first, blocks: last + 1 - first, block_size: 4096, writable: true });
}

#[test]
fn blocks_written_land_inside_the_extent_read_back_and_flush_syncs() {
    let r = edited();
    let mut d = open(&r);
    let (first, last) = plan().dross();
    let blocks = last + 1 - first;
    for (i, lba) in [0, 1, blocks - 1].into_iter().enumerate() {
        d.window().write(0, &[i as u8 + 1; 4096]);
        d.write(lba, 1).unwrap();
    }
    d.window().write(0, &[0x77; 8192]);
    d.write(10, 2).unwrap();
    assert!(d.dirty());
    d.flush().unwrap();
    assert!(!d.dirty());
    d.window().write(0, &[0; 8192]);
    d.read(blocks - 1, 1).unwrap();
    let mut got = [0u8; 4096];
    d.window().read(0, &mut got);
    assert_eq!(got, [3; 4096]);
    d.stop().unwrap();
    let w = scsi::WRITE_10;
    let written: Vec<_> = writes(&r);
    assert_eq!(
        written,
        [(0, w, first), (0, w, first + 1), (0, w, last), (0, w, first + 10), (0, w, first + 11), (0, scsi::SYNCHRONIZE_CACHE_10, 0)]
    );
    let f = r.fake.borrow();
    let s = f.luns[&0].sparse.as_ref().unwrap();
    assert_eq!(s.stable[&last], vec![3; 4096]);
    assert!(f.violations.is_empty(), "{:?}", f.violations);
}

#[test]
fn nothing_outside_the_extent_is_reachable() {
    let r = edited();
    let mut d = open(&r);
    let (first, last) = plan().dross();
    let blocks = last + 1 - first;
    // Through the block device: past the end, wrapping, more than the window, nothing at all.
    for (lba, count) in [(blocks, 1), (blocks - 1, 2), (u64::MAX, 1), (0, 17), (0, 0)] {
        assert_eq!(d.write(lba, count), Err(Error::OutOfRange), "{lba} {count}");
        assert_eq!(d.read(lba, count), Err(Error::OutOfRange), "{lba} {count}");
    }
    // Through the command gate itself: the blocks either side, the GPT, userdata, more than one block.
    let block = [9u8; 4096];
    for lba in [first - 1, last + 1, 0, 1, 2, BLOCKS - 1, BLOCKS - 2, 9200] {
        let cdb = scsi::read_write_10(scsi::WRITE_10, lba, 1).unwrap();
        assert_eq!(d.write_request(&cdb, &block), Err(Error::Refused(Refusal::Gate)), "{lba}");
        assert_eq!(d.probe.read_one(lba), Err(Error::OutOfRange), "{lba}");
    }
    let two = scsi::read_write_10(scsi::WRITE_10, first, 2).unwrap();
    assert_eq!(d.write_request(&two, &block), Err(Error::Refused(Refusal::Gate)));
    let mut other = scsi::read_write_10(scsi::WRITE_10, first, 1).unwrap();
    other[0] = 0x8a; // WRITE(16)
    assert_eq!(d.write_request(&other, &block), Err(Error::Refused(Refusal::Gate)));
    assert_eq!(d.probe.write_one(&other, &block), Err(Error::Refused(Refusal::Gate)));
    assert_eq!(writes(&r), []);
    d.stop().unwrap();
}

#[test]
fn the_block_protocol_serves_it_and_refuses_what_it_cannot_reach() {
    let r = edited();
    let mut d = open(&r);
    let (first, last) = plan().dross();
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
    assert_eq!(&info.as_bytes()[12..20], &(last + 1 - first).to_le_bytes());
    let status = |reply: crate::block::Reply| i64::from_le_bytes(reply.as_bytes()[..8].try_into().unwrap());
    assert_eq!(status(server.serve(&mut d, &request(2, last + 1 - first, 1), 13)), -22);
    assert_eq!(status(server.serve(&mut d, &request(2, 5, 1), 13)), 0);
    assert_eq!(status(server.serve(&mut d, &request(3, 0, 0), 1)), 0);
    // Any other operation, or a malformed request, reaches nothing.
    assert_eq!(status(server.serve(&mut d, &request(4, 5, 1), 13)), -22);
    assert_eq!(status(server.serve(&mut d, &request(2, 5, 1), 12)), -22);
    d.stop().unwrap();
    assert_eq!(writes(&r), [(0, scsi::WRITE_10, first + 5), (0, scsi::SYNCHRONIZE_CACHE_10, 0)]);
}

#[test]
fn no_dross_entry_another_type_or_a_protected_unit_is_refused() {
    // Before the GPT update there is no dross entry.
    let r = rig();
    let mut p = Probe::attach(r.hci(), r.control.clone()).unwrap();
    p.identify_lun0().unwrap();
    let Err((mut p, e)) = DrossDisk::open(p, window()) else { panic!() };
    assert_eq!(e, Error::Refused(Refusal::NotInGpt("dross".into())));
    p.finish().unwrap();
    // A dross entry with another type GUID.
    let r = edited();
    {
        let mut f = r.fake.borrow_mut();
        let s = f.luns.get_mut(&0).unwrap().sparse.as_mut().unwrap();
        for (lba, header) in [(2u64, 1u64), (BLOCKS - 2, BLOCKS - 1)] {
            let mut entries = s.data[&lba].clone();
            entries[4 * 128] ^= 1;
            let crc = gpt::crc32(&entries);
            let mut h = s.data[&header].clone();
            h[88..92].copy_from_slice(&crc.to_le_bytes());
            gpt::image::reseal(&mut h);
            s.data.insert(lba, entries);
            s.data.insert(header, h);
        }
        f.log.clear();
    }
    let mut p = Probe::attach(r.hci(), r.control.clone()).unwrap();
    p.identify_lun0().unwrap();
    let Err((mut p, e)) = DrossDisk::open(p, window()) else { panic!() };
    assert_eq!(e, Error::Refused(Refusal::Gate));
    p.finish().unwrap();
    // A write-protected unit.
    let r = edited();
    r.fake.borrow_mut().luns.get_mut(&0).unwrap().write_protect = 1;
    let mut p = Probe::attach(r.hci(), r.control.clone()).unwrap();
    p.identify_lun0().unwrap();
    let Err((mut p, e)) = DrossDisk::open(p, window()) else { panic!() };
    assert_eq!(e, Error::Refused(Refusal::LunWriteProtected));
    p.finish().unwrap();
    assert_eq!(writes(&r), []);
}

#[test]
fn every_command_is_a_read_a_write_inside_or_a_sync() {
    let r = edited();
    let mut d = open(&r);
    let (first, last) = plan().dross();
    d.window().write(0, &[1; 65536]);
    d.write(0, 16).unwrap();
    d.read(100, 16).unwrap();
    d.flush().unwrap();
    d.stop().unwrap();
    for event in &r.fake.borrow().log {
        if let Event::Scsi { lun, opcode, lba, .. } = *event {
            assert_eq!(lun, 0);
            match opcode {
                scsi::WRITE_10 => assert!((first..=last).contains(&lba), "{event:?}"),
                scsi::READ_10 | scsi::SYNCHRONIZE_CACHE_10 | scsi::TEST_UNIT_READY | scsi::INQUIRY | scsi::READ_CAPACITY_10
                | scsi::REQUEST_SENSE => {}
                _ => panic!("{event:?}"),
            }
        }
    }
}
