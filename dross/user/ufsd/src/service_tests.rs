//! ufsd's service on a fake controller shaped as the 6T's: LUN 0 with `userdata` last (3,000,000 blocks), LUN 4 with
//! the survey's A/B firmware partitions (786,432 blocks, 96 entries), both sparse. Users take turns, stay in their
//! fences, a new client and a new run of the service find the disk as the last left it, and a stop leaves the
//! controller idle.
use super::*;
use crate::fake::{self, Event as Bus, Fault, Match, Rig};
use crate::gpt::image;
use crate::hci::reg;
use crate::probe::slot_update::SLOTS_LUN;
use crate::probe::userdata_disk::USERDATA_TYPE;
use crate::scsi;
use crate::slot_mark::tests::{BACKUP_ENTRIES, BLOCKS as LUN4_BLOCKS, FRESH_A, OTHER_B, table};
use crate::slot_mark::SUCCESSFUL;
use std::{cell::RefCell, rc::Rc, vec, vec::Vec};

const LUN0_BLOCKS: u64 = 3_000_000;
const LUN0_LAST_USABLE: u64 = LUN0_BLOCKS - 6;
const USERDATA: u64 = 9200;
/// modem_a in slot_mark::tests::parts.
const MODEM_A: (u64, u64) = (774, 31493);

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
fn cpu() -> Cpu {
    Cpu(Rc::new(RefCell::new(vec![0xa5; crate::phone_block::WINDOW_BYTES])))
}

struct Phone(Rc<RefCell<crate::fake::Fake>>, fake::Shared, fake::Shared);
impl Platform for Phone {
    type H = fake::Bus;
    type C = fake::Shared;
    type D = fake::Shared;
    type W = Cpu;
    fn hci(&mut self) -> crate::Result<Hci<fake::Bus>> {
        Ok(Hci::new(fake::Bus(self.0.clone())))
    }
    fn control(&mut self) -> fake::Shared {
        self.1.clone()
    }
    fn data(&mut self) -> fake::Shared {
        self.2.clone()
    }
}

fn put(lu: &mut fake::Lu, lba: u64, block: Vec<u8>) {
    let s = lu.sparse.as_mut().unwrap();
    s.data.insert(lba, block.clone());
    s.stable.insert(lba, block);
}

/// The controller as the bootloader leaves it (running, lists stopped), LUN 0 and LUN 4 as the phones'.
fn rig() -> Rig {
    let r = Rig::phone();
    r.bring_up().unwrap().into_parts();
    let mut h = r.hci();
    h.write(reg::UTRLRSR, 0);
    h.write(reg::UTMRLRSR, 0);
    let parts: &[(&str, u64, u64)] = &[("ssd", 6, 7), ("persist", 8, 8199), ("system_a", 8200, 9199), ("userdata", USERDATA, LUN0_LAST_USABLE)];
    let mut entries = image::entries(parts);
    entries.truncate(4096);
    entries[3 * 128..][..16].copy_from_slice(&USERDATA_TYPE);
    let header = |at, alternate, entries_at| {
        let mut b = vec![0; 4096];
        b[..92].copy_from_slice(&image::header(at, alternate, entries_at, LUN0_LAST_USABLE, &entries));
        b[80..84].copy_from_slice(&32u32.to_le_bytes());
        image::reseal(&mut b);
        b
    };
    let mut f = r.fake.borrow_mut();
    f.capabilities = 0x1587031f;
    f.hcs = 0x10f;
    f.is = 0x400;
    f.vendor.insert(reg::VERSION, 0x210);
    f.power_on_wp = false;
    let mut lun0 = fake::Lu::sparse(4096, LUN0_BLOCKS);
    for (lba, block) in [(1, header(1, LUN0_BLOCKS - 1, 2)), (2, entries.clone()), (LUN0_BLOCKS - 2, entries.clone()), (LUN0_BLOCKS - 1, header(LUN0_BLOCKS - 1, 1, LUN0_BLOCKS - 2))] {
        put(&mut lun0, lba, block);
    }
    // Dross's own ext4 already there, so nothing is cleared on the first open.
    f.luns.insert(0, lun0);
    let (p, b) = table(FRESH_A, OTHER_B);
    let mut lun4 = fake::Lu::sparse(4096, LUN4_BLOCKS);
    lun4.write_protect = 1;
    put(&mut lun4, 1, p.header.clone());
    put(&mut lun4, LUN4_BLOCKS - 1, b.header.clone());
    for (i, chunk) in p.entries.chunks_exact(4096).enumerate() {
        put(&mut lun4, 2 + i as u64, chunk.to_vec());
        put(&mut lun4, BACKUP_ENTRIES + i as u64, chunk.to_vec());
    }
    // The modem partition's first blocks, as a FAT volume would start, and what lies on either side of it.
    for (i, lba) in [MODEM_A.0 - 1, MODEM_A.0, MODEM_A.0 + 1, MODEM_A.0 + 2, MODEM_A.1, MODEM_A.1 + 1].into_iter().enumerate() {
        put(&mut lun4, lba, vec![0x40 + i as u8; 4096]);
    }
    f.luns.insert(SLOTS_LUN, lun4);
    f.log.clear();
    drop(f);
    r
}

fn events(_: &Event) {}
fn owner(r: &Rig, generation: u64) -> Owner<Phone> {
    Owner::new(Phone(r.fake.clone(), r.control.clone(), r.window.clone()), cpu(), generation, DiskMode::Install, events)
}

fn request(op: u8, lba: u64, count: u32) -> ([u8; REQUEST_BYTES], usize) {
    let mut q = [0; REQUEST_BYTES];
    q[0] = op;
    if op == 1 || op == 2 {
        q[1..9].copy_from_slice(&lba.to_le_bytes());
        q[9..13].copy_from_slice(&count.to_le_bytes());
        (q, 13)
    } else {
        (q, 1)
    }
}
fn call(c: &mut Connection<Phone>, o: &mut Owner<Phone>, op: u8, lba: u64, count: u32) -> Reply {
    let (q, n) = request(op, lba, count);
    c.serve(o, &q, n)
}

/// Every SCSI command: (LUN, opcode, LBA, blocks).
fn scsi_log(r: &Rig) -> Vec<(u8, u8, u64, u32)> {
    r.fake
        .borrow()
        .log
        .iter()
        .filter_map(|e| match *e {
            Bus::Scsi { lun, opcode, lba, count } => Some((lun, opcode, lba, count)),
            _ => None,
        })
        .collect()
}
fn changing(log: &[(u8, u8, u64, u32)]) -> Vec<(u8, u8, u64, u32)> {
    log.iter().copied().filter(|&(_, op, ..)| op == scsi::WRITE_10 || op == scsi::SYNCHRONIZE_CACHE_10).collect()
}
/// The transfer and task lists stopped and both doorbells clear: what the kernel checks before a new run takes the
/// Apps/UFS domain.
fn idle(r: &Rig) -> bool {
    let h = r.hci();
    [reg::UTRLRSR, reg::UTMRLRSR, reg::UTRLDBR, reg::UTMRLDBR].iter().all(|&o| h.read(o) == 0)
}
fn lun0(r: &Rig, lba: u64) -> Option<Vec<u8>> {
    r.fake.borrow().luns[&0].sparse.as_ref().unwrap().stable.get(&lba).cloned()
}

#[test]
fn info_gives_each_view_and_its_window_once() {
    let r = rig();
    let mut o = owner(&r, 7);
    let mut disk = Connection::userdata();
    let info = call(&mut disk, &mut o, 0, 0, 0);
    assert_eq!(info.code(), 0);
    assert!(info.window());
    assert_eq!(u32::from_le_bytes(info.as_bytes()[8..12].try_into().unwrap()), 4096);
    assert_eq!(u64::from_le_bytes(info.as_bytes()[12..20].try_into().unwrap()), LUN0_LAST_USABLE + 1 - USERDATA);
    assert!(!call(&mut disk, &mut o, 0, 0, 0).window());
    let mut modem = Connection::modem(cpu());
    let info = call(&mut modem, &mut o, 0, 0, 0);
    assert!(info.window());
    assert_eq!(u64::from_le_bytes(info.as_bytes()[12..20].try_into().unwrap()), MODEM_A.1 + 1 - MODEM_A.0);
    let generation = call(&mut disk, &mut o, GENERATION, 0, 0);
    assert_eq!(generation.as_bytes().len(), 16);
    assert_eq!(u64::from_le_bytes(generation.as_bytes()[8..].try_into().unwrap()), 7);
    r.assert_clean();
}

#[test]
fn the_disk_and_the_modem_take_turns_each_inside_its_fence() {
    let r = rig();
    let mut o = owner(&r, 1);
    let mut disk = Connection::userdata();
    let mut modem = Connection::modem(cpu());
    call(&mut disk, &mut o, 0, 0, 0);
    o.window().write(0, &[0x11; 4096]);
    assert_eq!(call(&mut disk, &mut o, 2, 5, 1).code(), 0);
    let before_modem = scsi_log(&r).len();
    // The modem's partition: its blocks from its first, in the client's window.
    call(&mut modem, &mut o, 0, 0, 0);
    assert_eq!(call(&mut modem, &mut o, 1, 0, 3).code(), 0);
    let window = modem.window().unwrap().clone();
    for i in 0..3 {
        let mut b = [0; 4096];
        window.read(i * 4096, &mut b);
        assert_eq!(b, [0x41 + i as u8; 4096], "modem block {i}");
    }
    // Read-only, and nothing outside it.
    assert_eq!(call(&mut modem, &mut o, 2, 0, 1).code(), -30);
    let blocks = MODEM_A.1 + 1 - MODEM_A.0;
    assert_eq!(call(&mut modem, &mut o, 1, blocks - 1, 2).code(), -22);
    assert_eq!(call(&mut modem, &mut o, 1, blocks - 1, 1).code(), 0);
    assert_eq!(call(&mut modem, &mut o, 3, 0, 0).code(), 0);
    // The disk was flushed before the controller went to LUN 4.
    let log = scsi_log(&r);
    let switched = &log[before_modem..];
    assert_eq!(switched[0], (0, scsi::SYNCHRONIZE_CACHE_10, 0, 0), "{switched:?}");
    assert!(switched[1..].iter().all(|&(lun, op, ..)| lun == SLOTS_LUN && op != scsi::WRITE_10), "{switched:?}");
    let reads: Vec<u64> = switched.iter().filter(|e| e.0 == SLOTS_LUN && e.1 == scsi::READ_10).map(|e| e.2).collect();
    let data: Vec<u64> = reads.iter().copied().filter(|lba| (MODEM_A.0..=MODEM_A.1).contains(lba)).collect();
    assert_eq!(data, [MODEM_A.0, MODEM_A.0 + 1, MODEM_A.0 + 2, MODEM_A.1]);
    // And back: the disk opens again and finds what it wrote.
    assert_eq!(call(&mut disk, &mut o, 1, 5, 1).code(), 0);
    let mut b = [0; 4096];
    o.window().read(0, &mut b);
    assert_eq!(b, [0x11; 4096]);
    assert_eq!(lun0(&r, USERDATA + 5), Some(vec![0x11; 4096]));
    // Nothing on LUN 4 changed, and every write on LUN 0 was inside userdata.
    assert!(changing(&scsi_log(&r)).iter().all(|&(lun, op, lba, count)| lun == 0
        && (op == scsi::SYNCHRONIZE_CACHE_10 || (lba >= USERDATA && lba + count as u64 <= LUN0_LAST_USABLE + 1))));
    r.assert_clean();
}

/// A user idle for longer than one request's bound still stops cleanly when the other comes: the stop is a request
/// of its own, not the tail of the last read. On the 6T, fsd came back 4 s after modemd's last firmware read and
/// found ufsd broken ("the modem's partition did not stop").
#[test]
fn a_user_left_idle_stops_cleanly_for_the_other() {
    let r = rig();
    let mut o = owner(&r, 1);
    let mut disk = Connection::userdata();
    let mut modem = Connection::modem(cpu());
    let idle_for = |r: &Rig| r.fake.borrow_mut().time_us += 60_000_000;
    call(&mut disk, &mut o, 0, 0, 0);
    assert_eq!(call(&mut disk, &mut o, 1, 5, 1).code(), 0);
    idle_for(&r);
    call(&mut modem, &mut o, 0, 0, 0);
    assert_eq!(call(&mut modem, &mut o, 1, 0, 1).code(), 0);
    idle_for(&r);
    assert_eq!(call(&mut disk, &mut o, 1, 5, 1).code(), 0);
    assert!(!o.broken());
    r.assert_clean();
}

#[test]
fn a_client_that_goes_without_flushing_has_its_writes_flushed() {
    let r = rig();
    let mut o = owner(&r, 1);
    let mut disk = Connection::userdata();
    call(&mut disk, &mut o, 0, 0, 0);
    o.window().write(0, &[0x22; 4096]);
    call(&mut disk, &mut o, 2, 9, 1);
    let before = scsi_log(&r).len();
    assert!(disk.closed(&mut o));
    assert_eq!(changing(&scsi_log(&r)[before..]), [(0, scsi::SYNCHRONIZE_CACHE_10, 0, 0)]);
    // A clean disk has nothing to flush.
    let before = scsi_log(&r).len();
    assert!(Connection::<Phone>::userdata().closed(&mut o));
    assert_eq!(scsi_log(&r).len(), before);
}

#[test]
fn a_client_that_connects_again_gets_the_window_again_and_the_same_disk() {
    let r = rig();
    let mut o = owner(&r, 1);
    let mut first = Connection::userdata();
    call(&mut first, &mut o, 0, 0, 0);
    o.window().write(0, &[0x33; 4096]);
    call(&mut first, &mut o, 2, 1, 1);
    first.closed(&mut o);
    o.window().write(0, &[0; 4096]);
    let mut second = Connection::userdata();
    assert!(call(&mut second, &mut o, 0, 0, 0).window());
    assert_eq!(call(&mut second, &mut o, 1, 1, 1).code(), 0);
    let mut b = [0; 4096];
    o.window().read(0, &mut b);
    assert_eq!(b, [0x33; 4096]);
}

#[test]
fn a_stop_flushes_leaves_the_controller_idle_and_answers_estale() {
    let r = rig();
    let mut o = owner(&r, 1);
    let mut disk = Connection::userdata();
    call(&mut disk, &mut o, 0, 0, 0);
    o.window().write(0, &[0x44; 4096]);
    call(&mut disk, &mut o, 2, 3, 1);
    let before = scsi_log(&r).len();
    assert!(o.quiesce());
    assert_eq!(changing(&scsi_log(&r)[before..]), [(0, scsi::SYNCHRONIZE_CACHE_10, 0, 0)]);
    assert!(idle(&r));
    assert_eq!(lun0(&r, USERDATA + 3), Some(vec![0x44; 4096]));
    let after = scsi_log(&r).len();
    for op in [0, 1, 2, 3, GENERATION] {
        assert_eq!(call(&mut disk, &mut o, op, 3, 1).code(), ESTALE, "op {op}");
    }
    assert_eq!(call(&mut Connection::modem(cpu()), &mut o, 1, 0, 1).code(), ESTALE);
    assert!(o.mark_slot('a').is_none());
    assert_eq!(scsi_log(&r).len(), after, "nothing sent after the stop");
    r.assert_clean();
}

#[test]
fn a_new_run_takes_over_the_stopped_controller_with_a_new_generation() {
    let r = rig();
    let mut old = owner(&r, 1 << 32 | 1);
    let mut disk = Connection::userdata();
    call(&mut disk, &mut old, 0, 0, 0);
    old.window().write(0, &[0x55; 4096]);
    call(&mut disk, &mut old, 2, 4, 1);
    call(&mut Connection::modem(cpu()), &mut old, 1, 0, 1);
    old.window().write(0, &[0x66; 4096]);
    call(&mut disk, &mut old, 2, 6, 1);
    assert!(old.quiesce());
    drop(old);
    // The next run: a new window, a new generation, the same controller and medium.
    let mut new = owner(&r, 2 << 32 | 1);
    let mut again = Connection::userdata();
    let generation = call(&mut again, &mut new, GENERATION, 0, 0);
    assert_ne!(generation.as_bytes()[8..], (1u64 << 32 | 1).to_le_bytes());
    assert!(call(&mut again, &mut new, 0, 0, 0).window());
    for (lba, byte) in [(4, 0x55), (6, 0x66)] {
        assert_eq!(call(&mut again, &mut new, 1, lba, 1).code(), 0);
        let mut b = [0; 4096];
        new.window().read(0, &mut b);
        assert_eq!(b, [byte; 4096], "block {lba}");
    }
    r.assert_clean();
}

#[test]
fn the_slot_is_marked_with_the_disk_flushed_first_and_the_disk_comes_back() {
    let r = rig();
    let mut o = owner(&r, 1);
    let mut disk = Connection::userdata();
    call(&mut disk, &mut o, 0, 0, 0);
    o.window().write(0, &[0x77; 4096]);
    call(&mut disk, &mut o, 2, 8, 1);
    let before = scsi_log(&r).len();
    let marked = o.mark_slot('a').unwrap().unwrap();
    assert_eq!((marked.before, marked.after, marked.written), (FRESH_A, FRESH_A | SUCCESSFUL, 4));
    let log = changing(&scsi_log(&r)[before..]);
    assert_eq!(log[0], (0, scsi::SYNCHRONIZE_CACHE_10, 0, 0), "{log:?}");
    assert!(log[1..].iter().all(|e| e.0 == SLOTS_LUN), "{log:?}");
    // Already marked: nothing written the second time.
    let before = scsi_log(&r).len();
    assert_eq!(o.mark_slot('a').unwrap().unwrap().written, 0);
    assert_eq!(changing(&scsi_log(&r)[before..]), []);
    assert_eq!(call(&mut disk, &mut o, 1, 8, 1).code(), 0);
    let mut b = [0; 4096];
    o.window().read(0, &mut b);
    assert_eq!(b, [0x77; 4096]);
    r.assert_clean();
}

#[test]
fn the_slot_marks_refusals_stay_and_write_nothing() {
    let r = rig();
    let mut o = owner(&r, 1);
    assert!(matches!(o.mark_slot('c'), Some(Err(_))));
    assert!(matches!(o.mark_slot('b'), Some(Err(_))), "slot b is not the active one");
    assert_eq!(changing(&scsi_log(&r)), []);
    assert!(!o.broken());
}

#[test]
fn the_survey_lends_the_controller_and_writes_nothing() {
    let r = rig();
    let mut o = owner(&r, 1);
    let mut disk = Connection::userdata();
    call(&mut disk, &mut o, 0, 0, 0);
    let (text, _) = o.survey().unwrap();
    assert!(text.contains("lun0 GPT both copies ok"), "{text}");
    assert!(text.contains(&std::format!("lun0 userdata {USERDATA}..={LUN0_LAST_USABLE}")), "{text}");
    assert!(text.contains("lun4 modem_a 774..=31493"), "{text}");
    assert!(text.contains("lists stopped: true"), "{text}");
    assert_eq!(changing(&scsi_log(&r)), []);
    assert!(idle(&r));
    assert_eq!(call(&mut disk, &mut o, 1, 0, 1).code(), 0, "the disk opens again after the survey");
}

#[test]
fn a_request_that_never_completes_breaks_the_owner_and_nothing_more_is_sent() {
    let r = rig();
    let mut o = owner(&r, 1);
    let mut disk = Connection::userdata();
    call(&mut disk, &mut o, 0, 0, 0);
    r.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10), Fault::Hang);
    assert_eq!(call(&mut disk, &mut o, 1, 0, 1).code(), -5);
    assert!(o.broken());
    let sent = r.fake.borrow().log.len();
    assert_eq!(call(&mut disk, &mut o, 1, 0, 1).code(), -5);
    assert_eq!(call(&mut Connection::modem(cpu()), &mut o, 1, 0, 1).code(), -5);
    assert!(o.mark_slot('a').is_none());
    assert!(o.survey().is_none());
    assert!(!o.quiesce(), "a broken controller is not reported idle");
    assert_eq!(r.fake.borrow().log.len(), sent, "nothing sent to a controller in an unknown state");
}

#[test]
fn existing_only_never_clears_android_or_marks_a_boot_slot() {
    let r = rig();
    let mut head = vec![0x35; 4096];
    head[1024..1028].copy_from_slice(&0xf2f5_2010u32.to_le_bytes()); // Android F2FS
    put(r.fake.borrow_mut().luns.get_mut(&0).unwrap(), USERDATA, head.clone());
    let mut o = Owner::new(Phone(r.fake.clone(), r.control.clone(), r.window.clone()), cpu(), 9, DiskMode::ExistingOnly, events);
    assert_eq!(call(&mut Connection::userdata(), &mut o, 0, 0, 0).code(), 0);
    let mut client = Connection::userdata();
    assert_eq!(call(&mut client, &mut o, 0, 0, 0).code(), 0);
    assert_eq!(call(&mut client, &mut o, 2, 0, 1).code(), -30);
    assert_eq!(o.disk().unwrap().clear_head(), Err(Error::ReadOnly));
    assert!(o.mark_slot('a').is_none());
    assert_eq!(lun0(&r, USERDATA), Some(head));
    assert!(changing(&scsi_log(&r)).is_empty());
}
