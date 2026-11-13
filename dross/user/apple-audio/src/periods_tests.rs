// SPDX-License-Identifier: GPL-2.0-only
use super::*;
use std::{collections::VecDeque, vec, vec::Vec};

struct Fake {
    desc_ring: VecDeque<Result<u32, ()>>,
    report_ring: VecDeque<Result<u32, ()>>,
    input: VecDeque<Result<u32, ()>>,
    stores: Vec<u32>,
    store_fault: Option<usize>,
    calls: usize,
}
impl Fake {
    fn new() -> Self {
        Self {
            desc_ring: VecDeque::new(),
            report_ring: VecDeque::new(),
            input: VecDeque::new(),
            stores: Vec::new(),
            store_fault: None,
            calls: 0,
        }
    }
    fn report(&mut self, words: [u32; 4]) {
        self.report_ring.extend([Ok(1), Ok(0x111)]);
        self.input.extend(words.into_iter().map(Ok));
    }
}
impl Fifo for Fake {
    fn descriptor_ring(&mut self) -> Result<u32, ()> {
        self.calls += 1;
        self.desc_ring.pop_front().unwrap_or(Ok(0x100))
    }
    fn write_descriptor_word(&mut self, value: u32) -> Result<(), ()> {
        self.calls += 1;
        if self.store_fault == Some(self.stores.len()) {
            return Err(());
        }
        self.stores.push(value);
        Ok(())
    }
    fn report_ring(&mut self) -> Result<u32, ()> {
        self.calls += 1;
        self.report_ring.pop_front().unwrap_or(Ok(0x100))
    }
    fn read_report_word(&mut self) -> Result<u32, ()> {
        self.calls += 1;
        self.input.pop_front().unwrap_or(Err(()))
    }
}
fn layout() -> Layout {
    Layout::new(0x4000, BACKING_BYTES).unwrap()
}
fn batch() -> Batch {
    Batch::new(7, layout()).unwrap()
}

#[test]
fn complete_granules_exact_period_shape_and_no_overlap() {
    assert_eq!(PERIOD_BYTES, 65_536);
    assert_eq!(BACKING_BYTES, 262_144);
    let spans = layout().spans();
    for (i, span) in spans.into_iter().enumerate() {
        assert_eq!(span.bytes % GRANULE, 0);
        assert_eq!(span.iova % GRANULE, 0);
        assert_eq!(span.iova, 0x4000 + i as u64 * 65_536);
        if i != 0 {
            assert_eq!(spans[i - 1].iova + spans[i - 1].bytes, span.iova);
        }
    }
}
#[test]
fn rejects_zero_overflow_misalignment_and_truncation() {
    for base in [
        0,
        1u64 << 32,
        (1u64 << 32) - GRANULE,
        u64::MAX - GRANULE + 1,
    ] {
        assert!(Layout::new(base, BACKING_BYTES).is_err(), "base={base:#x}");
    }
    for base in [1, GRANULE + 1, (1u64 << 32) + 1] {
        assert_eq!(Layout::new(base, BACKING_BYTES), Err(Error::Alignment));
    }
    for bytes in [0, BACKING_BYTES - 1, BACKING_BYTES + GRANULE, u64::MAX] {
        assert_eq!(Layout::new(GRANULE, bytes), Err(Error::Shape));
    }
    let top = Layout::new((1u64 << 32) - BACKING_BYTES, BACKING_BYTES).unwrap();
    assert_eq!(
        top.descriptor(3).unwrap(),
        [0xffff_0000, 0, 65_536, 1 << 16]
    );
    assert!(top.descriptor(4).is_none());
    assert!(matches!(Batch::new(0, layout()), Err(Error::Epoch)));
}
#[test]
fn ring_state_rejects_unknown_progress_error_overflow_and_contradiction() {
    assert_eq!(Ring::decode(0x100).unwrap().occupied, 0);
    assert_eq!(Ring::decode(0x200).unwrap().occupied, 4);
    assert_eq!(Ring::decode(0x31).unwrap().occupied, 2);
    for value in [
        0,
        0x300,
        0x101,
        0x201,
        0x104,
        0x108,
        0x140,
        0x180,
        0x500,
        0x1100,
        0x2100,
        0x3100,
        0x1_0100,
        0x8000_0100,
        0xffff_0100,
        0x4100,
        0x8100,
    ] {
        assert_eq!(Ring::decode(value), Err(Error::Ring), "raw={value:#x}");
    }
}
#[test]
fn raw_report_retains_full_width_and_opaque_fields() {
    let report = Report::from_words([0x89ab_cdef, 0xfedc_ba98, 0x1234_5678, 0xffff_ffff]);
    assert_eq!(report.counter, 0xfedc_ba98_89ab_cdef);
    assert_eq!(report.unknown, 0x1234_5678);
    assert_eq!(report.flags, u32::MAX); // Raw observation is not success admission.
}
#[test]
fn finite_batch_exact_words_and_no_recycling() {
    let mut b = batch();
    let mut io = Fake::new();
    for slot in 0..4 {
        assert_eq!(b.publish_one(&mut io), Ok(slot));
    }
    assert_eq!(io.stores.len(), 16);
    assert_eq!(io.calls, 24);
    for slot in 0..4 {
        assert_eq!(
            &io.stores[4 * slot..4 * slot + 4],
            &layout().descriptor(slot).unwrap()
        );
    }
    assert_eq!(b.publish_one(&mut io), Err(Error::Exhausted));
    let calls = io.calls;
    for slot in 0..4 {
        io.report([
            slot as u32,
            0x8000_0000,
            0x1122_0000 | slot as u32,
            0xa500_0000,
        ]);
        let receipt = b.read_one(&mut io).unwrap().unwrap();
        assert_eq!(receipt.epoch, 7);
        assert_eq!(receipt.ordinal, slot);
        assert_eq!(receipt.span, layout().spans()[slot]);
        assert_eq!(receipt.report.flags, 0xa500_0000);
    }
    assert_eq!(io.calls - calls, 24);
    assert_eq!(b.counts(), (4, 4));
    assert_eq!(b.slots(), [Slot::Reported; 4]);
    assert_eq!(b.publish_one(&mut io), Err(Error::Exhausted));
    assert_eq!(b.read_one(&mut io), Ok(None));
}
#[test]
fn full_descriptor_fifo_retries_without_any_store_or_logical_publication() {
    let mut b = batch();
    let mut io = Fake::new();
    io.desc_ring.push_back(Ok(0x200));
    assert_eq!(b.publish_one(&mut io), Err(Error::Busy));
    assert_eq!(b.slots(), [Slot::Fresh; 4]);
    assert_eq!(b.counts(), (0, 0));
    assert!(b.retained().is_none());
    assert!(io.stores.is_empty());
    assert_eq!(io.calls, 1);
    assert_eq!(b.publish_one(&mut io), Ok(0));
}
#[test]
fn every_partial_descriptor_store_failure_sticks_and_preserves_custody() {
    for part in 0..4 {
        let mut b = batch();
        let mut io = Fake::new();
        io.store_fault = Some(part);
        assert_eq!(b.publish_one(&mut io), Err(Error::Io));
        assert_eq!(b.slots()[0], Slot::Publishing(part as u8));
        assert_eq!(b.retained().unwrap().transferred_words, part as u8);
        assert_eq!(b.counts(), (0, 0));
        let calls = io.calls;
        assert_eq!(b.publish_one(&mut io), Err(Error::Io));
        assert_eq!(b.read_one(&mut io), Err(Error::Io));
        assert_eq!(io.calls, calls);
        b.abandon(Error::Ring);
        assert_eq!(b.retained().unwrap().reason, Error::Io);
    }
}
#[test]
fn invalid_or_failed_first_boundary_never_touches_descriptor_fifo() {
    for raw in [Err(()), Ok(0x1100), Ok(0x1_0100), Ok(0x500), Ok(0x104)] {
        let mut b = batch();
        let mut io = Fake::new();
        io.desc_ring.push_back(raw);
        assert!(b.publish_one(&mut io).is_err());
        assert!(io.stores.is_empty());
        assert_eq!(b.counts(), (0, 0));
        assert!(b.retained().is_some());
    }
}
#[test]
fn uncertain_descriptor_after_four_stores_keeps_inflight_without_retry() {
    let mut b = batch();
    let mut io = Fake::new();
    io.desc_ring.extend([Ok(0x100), Err(())]);
    assert_eq!(b.publish_one(&mut io), Err(Error::Io));
    assert_eq!(b.slots()[0], Slot::InFlight);
    assert_eq!(b.counts(), (1, 0));
    assert_eq!(b.retained().unwrap().transferred_words, 4);
    let calls = io.calls;
    assert_eq!(b.publish_one(&mut io), Err(Error::Io));
    assert_eq!(io.calls, calls);
}
#[test]
fn empty_report_fifo_is_not_a_period_and_does_not_consume() {
    let mut b = batch();
    let mut io = Fake::new();
    assert_eq!(b.read_one(&mut io), Ok(None));
    assert_eq!(io.calls, 1);
    assert_eq!(b.counts(), (0, 0));
    assert!(b.retained().is_none());
}
#[test]
fn unexpected_or_excess_reports_refuse_before_consuming() {
    for published in 0..4 {
        let mut b = batch();
        let mut io = Fake::new();
        for _ in 0..published {
            b.publish_one(&mut io).unwrap();
        }
        let raw = if published == 3 {
            0x200
        } else {
            (published + 1) as u32
        };
        io.report_ring.push_back(Ok(raw));
        io.input.extend([Ok(1); 4]);
        assert_eq!(b.read_one(&mut io), Err(Error::NoSubmission));
        assert_eq!(io.input.len(), 4);
        assert_eq!(b.counts(), (published, 0));
    }
}
#[test]
fn every_partial_report_failure_publishes_no_receipt_and_sticks() {
    for part in 0..4 {
        let mut b = batch();
        let mut io = Fake::new();
        b.publish_one(&mut io).unwrap();
        io.report_ring.push_back(Ok(1));
        io.input.extend((0..part).map(|p| Ok(0x100 + p as u32)));
        io.input.push_back(Err(()));
        assert_eq!(b.read_one(&mut io), Err(Error::Io));
        assert_eq!(b.slots()[0], Slot::Reading(part as u8));
        assert_eq!(b.counts(), (1, 0));
        let fault = b.retained().unwrap();
        assert_eq!(fault.transferred_words, part as u8);
        for p in 0..part {
            assert_eq!(fault.raw_report_words[p], 0x100 + p as u32);
        }
        let calls = io.calls;
        assert_eq!(b.read_one(&mut io), Err(Error::Io));
        assert_eq!(io.calls, calls);
    }
}
#[test]
fn full_report_with_uncertain_final_ring_does_not_publish() {
    for raw in [Err(()), Ok(0x1110), Ok(0x1_0110), Ok(0x510), Ok(0x114)] {
        let mut b = batch();
        let mut io = Fake::new();
        b.publish_one(&mut io).unwrap();
        io.report_ring.extend([Ok(1), raw]);
        io.input.extend([Ok(0xa), Ok(0xb), Ok(0xc), Ok(0xd)]);
        assert!(b.read_one(&mut io).is_err());
        assert_eq!(b.counts(), (1, 0));
        assert_eq!(b.slots()[0], Slot::Reading(4));
        assert_eq!(b.retained().unwrap().raw_report_words, [0xa, 0xb, 0xc, 0xd]);
    }
}
#[test]
fn explicit_owner_deadline_or_power_loss_never_recovers_or_touches_fifo() {
    let mut b = batch();
    let mut io = Fake::new();
    b.publish_one(&mut io).unwrap();
    b.abandon(Error::Epoch);
    let calls = io.calls;
    assert_eq!(b.publish_one(&mut io), Err(Error::Epoch));
    assert_eq!(b.read_one(&mut io), Err(Error::Epoch));
    assert_eq!(io.calls, calls);
    assert_eq!(b.slots()[0], Slot::InFlight); // Actual backing remains owner-retained.
}
#[test]
fn actual_host_backing_has_exact_nonoverlapping_period_views_and_canaries() {
    let mut backing = vec![0x5a; BACKING_BYTES as usize + 2 * GRANULE as usize];
    for (ordinal, span) in layout().spans().into_iter().enumerate() {
        let start = GRANULE as usize + (span.iova - 0x4000) as usize;
        let period = &mut backing[start..start + span.bytes as usize];
        for frame in 0..FRAMES {
            for channel in 0..CHANNELS {
                let value = ((ordinal as i16) << 12) | ((frame as i16) & 0xff0) | channel as i16;
                let offset = (frame * CHANNELS + channel) * 2;
                period[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
            }
        }
    }
    assert!(backing[..GRANULE as usize].iter().all(|&b| b == 0x5a));
    assert!(
        backing[backing.len() - GRANULE as usize..]
            .iter()
            .all(|&b| b == 0x5a)
    );
    for ordinal in 0..4 {
        for frame in [0, 1, 1023, 4095] {
            for channel in 0..8 {
                let offset =
                    GRANULE as usize + ordinal * PERIOD_BYTES as usize + (frame * 8 + channel) * 2;
                let sample = i16::from_le_bytes(backing[offset..offset + 2].try_into().unwrap());
                assert_eq!(
                    sample,
                    ((ordinal as i16) << 12) | ((frame as i16) & 0xff0) | channel as i16
                );
            }
        }
    }
}
#[test]
fn released_spans_recycle_in_order_for_many_periods() {
    let mut b = batch();
    let mut io = Fake::new();
    for ordinal in 0..4 {
        assert_eq!(b.publish_one(&mut io), Ok(ordinal));
    }
    for ordinal in 0..1000usize {
        io.report([ordinal as u32, 0, 0, 0]);
        let receipt = b.read_one(&mut io).unwrap().unwrap();
        assert_eq!(receipt.ordinal, ordinal);
        assert_eq!(receipt.span, layout().spans()[ordinal % 4]);
        // Not yet released: the span cannot carry a new descriptor.
        assert_eq!(b.publish_one(&mut io), Err(Error::Exhausted));
        b.release(ordinal).unwrap();
        let stores = io.stores.len();
        assert_eq!(b.publish_one(&mut io), Ok(ordinal + 4));
        assert_eq!(&io.stores[stores..], &layout().descriptor(ordinal % 4).unwrap());
    }
    assert_eq!(b.counts(), (1004, 1000));
}
#[test]
fn release_is_in_order_once_and_only_after_the_report() {
    let mut b = batch();
    let mut io = Fake::new();
    for _ in 0..4 {
        b.publish_one(&mut io).unwrap();
    }
    assert_eq!(b.release(0), Err(Error::NoSubmission));
    for word in 0..2 {
        io.report([word, 0, 0, 0]);
        b.read_one(&mut io).unwrap().unwrap();
    }
    assert_eq!(b.release(1), Err(Error::NoSubmission));
    b.release(0).unwrap();
    assert_eq!(b.release(0), Err(Error::NoSubmission));
    b.release(1).unwrap();
    assert_eq!(b.release(2), Err(Error::NoSubmission));
}
