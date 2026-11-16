extern crate std;
use crate::{smem::Partition, smem_owner::*, *};
use std::{cell::RefCell, rc::Rc, vec, vec::Vec};
#[derive(Default)]
struct Bus {
    bytes: Vec<u8>,
    reads: Vec<usize>,
    writes: Vec<(usize, u32)>,
    events: Vec<Option<usize>>,
    drops: u32,
    guard_drops: u32,
    fail: Option<usize>,
    bad_publish: bool,
}
struct Memory(Rc<RefCell<Bus>>);
struct Guard(Rc<RefCell<Bus>>);
impl Drop for Memory {
    fn drop(&mut self) {
        self.0.borrow_mut().drops += 1;
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.borrow_mut().guard_drops += 1;
    }
}
unsafe impl LockedMemory for Memory {
    fn read32(&mut self, at: usize) -> Result<u32> {
        let mut b = self.0.borrow_mut();
        b.reads.push(at);
        Ok(u32::from_le_bytes(b.bytes[at..at + 4].try_into().unwrap()))
    }
    fn write32(&mut self, at: usize, value: u32) -> Result<()> {
        let mut b = self.0.borrow_mut();
        if b.fail == Some(b.writes.len()) {
            return Err(Error::Uncertain);
        }
        b.writes.push((at, value));
        b.events.push(Some(at));
        if !(b.bad_publish && at == 0xb900c) {
            b.bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        Ok(())
    }
    fn release_barrier(&mut self) {
        self.0.borrow_mut().events.push(None);
    }
}
fn fixture(preparation: bool) -> (LockedPartition<Memory, Guard>, Rc<RefCell<Bus>>) {
    let part = Partition { offset: 0xb9000, size: 0x7c000, host0: 0, host1: 1, cacheline: 32 };
    let mut b = Bus { bytes: vec![0xcc; 0x200000], ..Bus::default() };
    let p = part.offset;
    b.bytes[p..p + 32].fill(0);
    b.bytes[p..p + 4].copy_from_slice(b"$PRT");
    b.bytes[p + 6..p + 8].copy_from_slice(&1u16.to_le_bytes());
    b.bytes[p + 8..p + 12].copy_from_slice(&(part.size as u32).to_le_bytes());
    b.bytes[p + 12..p + 16].copy_from_slice(&32u32.to_le_bytes());
    b.bytes[p + 16..p + 20].copy_from_slice(&(part.size as u32).to_le_bytes());
    let shared = Rc::new(RefCell::new(b));
    let epoch = unsafe { if preparation { Epoch::mss_preparation(7) } else { Epoch::authenticated_glink(7) } }.unwrap();
    let owner = unsafe { LockedPartition::new(Memory(shared.clone()), Guard(shared.clone()), part, epoch) }.unwrap();
    (owner, shared)
}
#[test]
fn publishes_only_after_zeroed_new_payload_and_release() {
    let (mut owner, b) = fixture(true);
    owner.ensure(HostItem::Smp2p428).unwrap();
    let payload = owner.finish().unwrap()[0];
    assert!(payload.newly_allocated());
    assert_eq!((payload.offset(), payload.bytes(), payload.epoch()), (0xb9030, 340, 7));
    let b = b.borrow();
    let publish = b.events.iter().position(|v| *v == Some(0xb900c)).unwrap();
    assert_eq!(b.events[publish - 1], None);
    assert_eq!(b.events[publish + 1], None);
    assert!(b.bytes[payload.offset()..payload.offset() + 344].iter().all(|v| *v == 0));
    assert_eq!(b.bytes[0xb901f], 0);
    assert_eq!(b.bytes[0xb9030 + 344], 0xcc);
    assert_eq!((b.drops, b.guard_drops), (1, 1));
    for at in &b.reads {
        assert!(
            (*at >= 0xb9000 && *at < 0xb9020) || (*at >= 0xb9020 && *at < 0xb9030),
            "unexpected physical read{at:x}"
        );
    }
}
#[test]
fn existing_item_is_not_cleared_and_wrong_epoch_purpose_refused() {
    let (mut owner, b) = fixture(false);
    assert_eq!(owner.ensure(HostItem::Smp2p428), Err(Error::Correlation));
    owner.ensure(HostItem::GlinkDescriptor478).unwrap();
    owner.ensure(HostItem::GlinkTx479).unwrap();
    let payloads = owner.finish().unwrap();
    let part = Partition { offset: 0xb9000, size: 0x7c000, host0: 0, host1: 1, cacheline: 32 };
    b.borrow_mut().bytes[payloads[0].offset()..payloads[0].offset() + 32].fill(0x5a);
    let previous = b.borrow().writes.len();
    let mut owner = unsafe {
        LockedPartition::new(Memory(b.clone()), Guard(b.clone()), part, Epoch::authenticated_glink(8).unwrap())
    }
    .unwrap();
    owner.ensure(HostItem::GlinkDescriptor478).unwrap();
    let payload = owner.finish().unwrap()[0];
    assert!(!payload.newly_allocated());
    assert_eq!(b.borrow().writes.len(), previous);
    assert!(b.borrow().bytes[payload.offset()..payload.offset() + 32].iter().all(|v| *v == 0x5a));
}
#[test]
fn uncertain_publication_keeps_mapping_and_actual_lock_owner() {
    for failure in [Some(0), Some(4), Some(20), None] {
        let (mut owner, b) = fixture(true);
        b.borrow_mut().fail = failure;
        b.borrow_mut().bad_publish = failure.is_none();
        assert_eq!(owner.ensure(HostItem::Smp2p428), Err(Error::Uncertain));
        assert_eq!(owner.state(), State::Uncertain);
        let writes = b.borrow().writes.len();
        assert_eq!(owner.ensure(HostItem::Smp2p428), Err(Error::Uncertain));
        assert_eq!(b.borrow().writes.len(), writes);
        drop(owner);
        assert_eq!((b.borrow().drops, b.borrow().guard_drops), (0, 0));
    }
}
#[test]
fn malformed_allocated_header_never_gets_treated_as_zero_hole() {
    let (mut owner, b) = fixture(false);
    b.borrow_mut().bytes[0xb900c..0xb9010].copy_from_slice(&64u32.to_le_bytes());
    assert_eq!(owner.ensure(HostItem::GlinkDescriptor478), Err(Error::Malformed));
    assert!(b.borrow().writes.is_empty());
}
#[test]
fn glink_descriptor_preserves_remote_indices_and_detects_foreign_host_writer() {
    use crate::glink_edge::{Descriptor, State as EdgeState};
    let mut words = [8u32, 24, 32, 40, 0x11111111, 0x22222222, 0x33333333, 0x44444444];
    let pointer = words.as_mut_ptr();
    let epoch = unsafe { Epoch::authenticated_glink(7) }.unwrap();
    let mut edge = unsafe { Descriptor::new(pointer.cast(), 32, &words, &epoch) }.unwrap();
    edge.activate().unwrap();
    edge.publish_tx_head(56).unwrap();
    edge.publish_rx_tail(48).unwrap();
    assert_eq!(unsafe { pointer.read_volatile() }, 8);
    assert_eq!(unsafe { pointer.add(3).read_volatile() }, 40);
    assert_eq!(unsafe { pointer.add(4).read_volatile() }, 0x11111111);
    assert_eq!(edge.publish_tx_head(16384), Err(Error::Range));
    assert_eq!(edge.state(), EdgeState::Active);
    unsafe { pointer.add(1).write_volatile(64) };
    assert_eq!(edge.indices(), Err(Error::Uncertain));
    assert_eq!(edge.publish_rx_tail(56), Err(Error::Uncertain));
}

#[test]
fn readonly_lock_owner_cannot_allocate_or_turn_snapshot_into_epoch() {
    let (owner, b) = fixture(true);
    drop(owner);
    let part = Partition { offset: 0xb9000, size: 0x7c000, host0: 0, host1: 1, cacheline: 32 };
    let mut reader = unsafe { LockedPartition::new_readonly(Memory(b.clone()), Guard(b.clone()), part) }.unwrap();
    assert_eq!(reader.find_remote(435).unwrap(), None);
    for kind in [HostItem::Smp2p428, HostItem::GlinkDescriptor478, HostItem::GlinkTx479] {
        assert_eq!(reader.ensure(kind), Err(Error::Correlation));
    }
    assert!(reader.finish().unwrap().is_empty());
    assert!(b.borrow().writes.is_empty());
}
