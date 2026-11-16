// SPDX-License-Identifier: GPL-2.0-or-later
use super::*;
use alloc::vec;
use core::cell::{Cell, RefCell};

#[path = "ledger_tests.rs"]
mod ledger_tests;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Trace {
    Allocate(u64),
    Store(u64, u64, u64),
    Clean(u64, u64, u64),
    Barrier,
    Verify,
    Edit(Option<MemoryAttr>),
    Invalidate,
    Current,
    Arm(u8, u64, u64),
    Finish(u8),
}
pub(super) struct Page {
    pub(super) block: Block,
    data: Vec<u64>,
}
pub(super) struct Ram {
    pub(super) pages: Vec<Page>,
    next: u64,
    trace: Vec<Trace>,
    fail_store: Option<usize>,
    stores: usize,
}
impl Ram {
    pub(super) fn new() -> Self {
        Self {
            pages: Vec::new(),
            next: 0x900000000,
            trace: Vec::new(),
            fail_store: None,
            stores: 0,
        }
    }
    fn page(&self, physical: u64) -> Result<&Page, Error> {
        self.pages
            .iter()
            .find(|page| page.block.physical == physical)
            .ok_or(Error::AccessDenied)
    }
    fn page_mut(&mut self, physical: u64) -> Result<&mut Page, Error> {
        self.pages
            .iter_mut()
            .find(|page| page.block.physical == physical)
            .ok_or(Error::AccessDenied)
    }
    fn snapshot(&self) -> Vec<Vec<u64>> {
        self.pages.iter().map(|page| page.data.clone()).collect()
    }
}
impl Memory for Ram {
    fn allocate(&mut self, bytes: u64) -> Result<Block, Error> {
        assert_eq!(bytes, PAGE);
        let physical = self.next;
        self.next += 2 * PAGE;
        let mut data = vec![0; PAGE as usize / 8];
        let block = Block {
            memory: Handle(100 + self.pages.len() as u32),
            cpu: data.as_mut_ptr() as u64,
            physical,
            bytes,
        };
        self.pages.push(Page { block, data });
        self.trace.push(Trace::Allocate(physical));
        Ok(block)
    }
    fn read64(&self, physical: u64, offset: u64) -> Result<u64, Error> {
        if offset % 8 != 0 || offset + 8 > PAGE {
            return Err(Error::OutOfRange);
        }
        Ok(self.page(physical)?.data[offset as usize / 8])
    }
    fn write64(&mut self, physical: u64, offset: u64, value: u64) -> Result<(), Error> {
        self.stores += 1;
        if self.fail_store == Some(self.stores) {
            return Err(Error::TimedOut);
        }
        if offset % 8 != 0 || offset + 8 > PAGE {
            return Err(Error::OutOfRange);
        }
        self.page_mut(physical)?.data[offset as usize / 8] = value;
        self.trace.push(Trace::Store(physical, offset, value));
        Ok(())
    }
    fn publish(&mut self, physical: u64, offset: u64, bytes: u64) -> Result<(), Error> {
        self.page(physical)?;
        if offset + bytes > PAGE {
            return Err(Error::OutOfRange);
        }
        self.trace.push(Trace::Clean(physical, offset, bytes));
        Ok(())
    }
    fn barrier(&mut self) {
        self.trace.push(Trace::Barrier);
    }
}
fn run(address: u64, physical: u64, bytes: u64, attr: MemoryAttr) -> PteRun {
    PteRun {
        address: GpuVa::new(address).unwrap(),
        physical,
        bytes,
        repeat: false,
        protection: Protection::FirmwareGpuReadWrite,
        attr,
    }
}
fn vm_id(slot: u8) -> VmId {
    VmId {
        slot,
        generation: 10 + slot as u64,
    }
}

#[test]
fn vm_window_normalization_and_application_exclusions_match_file_rs() {
    let config = VmConfig::new(0x3000004000, 0x3020004000).unwrap();
    assert_eq!(config.kernel_range(), (0x3000008000, 0x3020000000));
    assert_eq!(config.split % TVB_ALIGN, 0);
    assert!(config.application_range(PAGE, PAGE).is_ok());
    assert_eq!(config.application_range(0, PAGE), Err(Error::AccessDenied));
    assert_eq!(
        config.application_range(config.start - PAGE, 2 * PAGE),
        Err(Error::AccessDenied)
    );
    assert_eq!(
        config.application_range(UNKNOWN_PAGE, PAGE),
        Err(Error::AccessDenied)
    );
    assert_eq!(
        config.application_range(0xffffff8000004000, PAGE),
        Err(Error::AccessDenied)
    );
    assert_eq!(
        VmConfig::new(0x3000000000, 0x301fffffff),
        Err(Error::InvalidArgs)
    );
    assert_eq!(
        VmConfig::new(PAGE, PAGE + KERNEL_MIN - PAGE),
        Err(Error::InvalidArgs)
    );
    assert_eq!(
        VmConfig::new(u64::MAX - PAGE + 1, UNKNOWN_PAGE),
        Err(Error::InvalidArgs)
    );
}

#[test]
fn scatter_offsets_cross_chunks_and_repeated_page_is_explicit() {
    let spans = [
        bo::Span {
            offset: 0,
            physical: 0xb00000000,
            bytes: 2 * PAGE,
        },
        bo::Span {
            offset: 2 * PAGE,
            physical: 0xc00000000,
            bytes: 3 * PAGE,
        },
    ];
    let runs = runs_for(
        &spans,
        5 * PAGE,
        0x1000000000,
        PAGE,
        3 * PAGE,
        false,
        Protection::GpuWrite,
        MemoryAttr::Shared,
    )
    .unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].physical, 0xb00004000);
    assert_eq!(runs[0].bytes, PAGE);
    assert_eq!(runs[1].physical, 0xc00000000);
    assert_eq!(runs[1].address.raw(), 0x1000004000);
    assert_eq!(runs[1].bytes, 2 * PAGE);
    let repeated = runs_for(
        &spans,
        5 * PAGE,
        0x1000000000,
        4 * PAGE,
        9 * PAGE,
        true,
        Protection::GpuRead,
        MemoryAttr::Shared,
    )
    .unwrap();
    assert_eq!(repeated.len(), 1);
    assert_eq!(repeated[0].physical_at(8 * PAGE), 0xc00008000);
    assert!(repeated[0].repeat);
    assert!(
        runs_for(
            &spans,
            5 * PAGE,
            0x1000000000,
            4 * PAGE,
            2 * PAGE,
            false,
            Protection::GpuRead,
            MemoryAttr::Shared
        )
        .is_err()
    );
    let mut overlapping = spans;
    overlapping[1].physical = overlapping[0].physical;
    assert_eq!(
        checked_spans(5 * PAGE, &overlapping),
        Err(Error::InvalidArgs)
    );
    let mut gap = spans;
    gap[1].offset += PAGE;
    assert_eq!(checked_spans(5 * PAGE, &gap), Err(Error::InvalidArgs));
}

#[test]
fn scatter_mapping_preserves_existing_tables_and_equal_va_is_vm_local() {
    let mut tables = Tables::new(Ram::new()).unwrap();
    let lower1 = tables.new_table(1).unwrap();
    let lower2 = tables.new_table(1).unwrap();
    let mut one = run(0x11ffffc000, 0xb00000000, PAGE, MemoryAttr::Shared);
    one.protection = Protection::GpuRead;
    let mut two = run(0x1200000000, 0xc00000000, 2 * PAGE, MemoryAttr::Shared);
    two.protection = Protection::GpuWrite;
    tables.map_runs(&[one, two], lower1).unwrap();
    let before = tables.memory.snapshot();
    assert_eq!(
        tables.map_runs(
            &[run(
                one.address.raw(),
                0xd00000000,
                PAGE,
                MemoryAttr::Cached
            )],
            lower1
        ),
        Err(Error::Busy)
    );
    assert_eq!(before, tables.memory.snapshot());
    let other = PteRun {
        physical: 0xe00000000,
        ..one
    };
    tables.map_runs(&[other], lower2).unwrap();
    assert_ne!(
        tables.lookup_with(one.address, lower1).unwrap(),
        tables.lookup_with(one.address, lower2).unwrap()
    );
    assert_eq!(tables.lookup_with(one.address, tables.lower).unwrap(), 0);
    let (table, _) = tables.leaf_location(one.address, lower1).unwrap();
    let link = tables
        .memory
        .trace
        .iter()
        .position(|trace| matches!(trace, Trace::Store(_, _, word) if *word == table | 3))
        .unwrap();
    let clean = tables.memory.trace[..link]
        .iter()
        .rposition(|trace| *trace == Trace::Clean(table, 0, PAGE))
        .unwrap();
    assert!(tables.memory.trace[clean + 1..link].contains(&Trace::Barrier));
    let first_data = tables.memory.trace.iter().position(|trace| matches!(trace, Trace::Store(_, _, word) if *word & PHYSICAL_MASK == one.physical)).unwrap();
    assert!(link < first_data);
}

#[test]
fn unmap_reprotects_only_owned_expected_words_and_keeps_neighbor_bytes() {
    let mut tables = Tables::new(Ram::new()).unwrap();
    let lower = tables.new_table(1).unwrap();
    let mapped = run(0x1500000000, 0xb00000000, 5 * PAGE, MemoryAttr::Cached);
    tables.map_runs(&[mapped], lower).unwrap();
    let middle = clip(
        mapped,
        mapped.address.raw() + PAGE,
        mapped.address.raw() + 4 * PAGE,
    )
    .unwrap();
    let first = tables.lookup_with(mapped.address, lower).unwrap();
    let lastva = GpuVa::new(mapped.address.raw() + 4 * PAGE).unwrap();
    let last = tables.lookup_with(lastva, lower).unwrap();
    tables
        .edit_runs(&[middle], lower, Some(MemoryAttr::Shared))
        .unwrap();
    let uncached = PteRun {
        attr: MemoryAttr::Shared,
        ..middle
    };
    tables.verify_runs(&[uncached], lower).unwrap();
    assert_eq!(
        tables.edit_runs(&[middle], lower, None),
        Err(Error::AccessDenied)
    );
    tables.edit_runs(&[uncached], lower, None).unwrap();
    assert_eq!(tables.lookup_with(mapped.address, lower).unwrap(), first);
    assert_eq!(tables.lookup_with(lastva, lower).unwrap(), last);
    for index in 1..4 {
        assert_eq!(
            tables
                .lookup_with(
                    GpuVa::new(mapped.address.raw() + index * PAGE).unwrap(),
                    lower
                )
                .unwrap(),
            0
        );
    }
    let before = tables.memory.snapshot();
    assert!(
        tables
            .check_range_ledger(
                PageRange::new(mapped.address, 5 * PAGE).unwrap(),
                &[],
                lower
            )
            .is_err()
    );
    assert_eq!(before, tables.memory.snapshot());
    // Unknown table links are refused rather than followed or cleared.
    let original = tables.memory.read64(lower, 8).unwrap();
    tables.memory.write64(lower, 8, 0xf00000003).unwrap();
    assert_eq!(
        tables.check_range_ledger(
            PageRange::new(GpuVa::new(1 << 36).unwrap(), PAGE).unwrap(),
            &[],
            lower
        ),
        Err(Error::AccessDenied)
    );
    tables.memory.write64(lower, 8, original).unwrap();
}

#[test]
fn composed_parent_failure_cannot_overwrite_an_existing_binding() {
    let mut tables = Tables::new(Ram::new()).unwrap();
    let lower = tables.new_table(1).unwrap();
    let kept = run(0x1500000000, 0xb00000000, PAGE, MemoryAttr::Shared);
    tables.map_runs(&[kept], lower).unwrap();
    let original = tables.lookup_with(kept.address, lower).unwrap();
    tables.memory.fail_store = Some(tables.memory.stores + 2);
    let added = run(0x2600000000, 0xc00000000, 2 * PAGE, MemoryAttr::Shared);
    assert_eq!(tables.map_runs(&[added], lower), Err(Error::TimedOut));
    assert_eq!(tables.lookup_with(kept.address, lower).unwrap(), original);
    assert!(tables.pages.len() >= 5); // allocated child pages remain owned and pinned
}

struct FakeIo {
    tables: Tables<Ram>,
    lower: u64,
    trace: RefCell<Vec<Trace>>,
    current: u32,
    flush: RefCell<[FlushSnapshot; 65]>,
    invalidations: Cell<u32>,
    fail_invalidation: Option<u32>,
}
impl FakeIo {
    fn new(runs: &[PteRun], current: u32) -> Self {
        let mut tables = Tables::new(Ram::new()).unwrap();
        let lower = tables.new_table(1).unwrap();
        tables.map_runs(runs, lower).unwrap();
        Self {
            tables,
            lower,
            trace: RefCell::new(Vec::new()),
            current,
            flush: RefCell::new(
                [FlushSnapshot {
                    state: 0,
                    address: 0,
                    bytes: 0,
                }; 65],
            ),
            invalidations: Cell::new(0),
            fail_invalidation: None,
        }
    }
    fn firmware_done(&self, slot: u8) {
        self.flush.borrow_mut()[slot as usize].state = 2;
    }
}
impl RetireIo for FakeIo {
    fn verify(&self, runs: &[PteRun], lower: u64) -> Result<(), Error> {
        self.trace.borrow_mut().push(Trace::Verify);
        self.tables.verify_runs(runs, lower)
    }
    fn edit(&mut self, runs: &[PteRun], lower: u64, attr: Option<MemoryAttr>) -> Result<(), Error> {
        self.trace.borrow_mut().push(Trace::Edit(attr));
        self.tables.edit_runs(runs, lower, attr)
    }
    fn invalidate(&mut self) -> Result<(), Error> {
        self.trace.borrow_mut().push(Trace::Invalidate);
        let count = self.invalidations.get() + 1;
        self.invalidations.set(count);
        if self.fail_invalidation == Some(count) {
            Err(Error::TimedOut)
        } else {
            Ok(())
        }
    }
    fn current(&self) -> Result<u32, Error> {
        self.trace.borrow_mut().push(Trace::Current);
        Ok(self.current)
    }
    fn arm(&self, slot: u8, range: PageRange) -> Result<(), Error> {
        let mut records = self.flush.borrow_mut();
        let record = &mut records[slot as usize];
        if record.state != 0 {
            return Err(Error::Busy);
        }
        *record = FlushSnapshot {
            state: 1,
            address: range.start().canonical(),
            bytes: range.size(),
        };
        self.trace
            .borrow_mut()
            .push(Trace::Arm(slot, record.address, record.bytes));
        Ok(())
    }
    fn record(&self, slot: u8) -> Result<FlushSnapshot, Error> {
        Ok(self.flush.borrow()[slot as usize])
    }
    fn finish(&self, slot: u8, range: PageRange) -> Result<(), Error> {
        let mut records = self.flush.borrow_mut();
        let record = &mut records[slot as usize];
        if *record
            != (FlushSnapshot {
                state: 2,
                address: range.start().canonical(),
                bytes: range.size(),
            })
        {
            return Err(Error::AccessDenied);
        }
        record.state = 0;
        self.trace.borrow_mut().push(Trace::Finish(slot));
        Ok(())
    }
}
fn ticket(io: &FakeIo, runs: &[PteRun], realm: Realm) -> Retirement {
    Retirement {
        id: UnmapId(1),
        realm,
        lower: io.lower,
        cuts: Vec::new(),
        runs: runs.to_vec(),
        chunks: flush_chunks(runs).unwrap(),
        next_chunk: 0,
        request: None,
        ring_target: None,
        ring_consumed: false,
        phase: RetirePhase::Prepared,
        error: None,
    }
}

#[test]
fn cached_teardown_needs_tlbi_actual_ring_and_exact_handoff_before_removal() {
    let mapped = run(0x3000000000, 0xb00000000, 2 * PAGE, MemoryAttr::Cached);
    let mut io = FakeIo::new(&[mapped], 7);
    let mut ticket = ticket(&io, &[mapped], Realm::Vm(vm_id(7)));
    let UnmapProgress::NeedsFirmwareFlush(request) = ticket.step(&mut io, true).unwrap() else {
        panic!()
    };
    assert_eq!(request.slot, 7);
    assert_eq!(request.packet[0x10..0x14], [2, 0, 2, 0]);
    assert_eq!(
        &io.trace.borrow()[..],
        &[
            Trace::Verify,
            Trace::Edit(Some(MemoryAttr::Shared)),
            Trace::Invalidate,
            Trace::Current,
            Trace::Arm(7, mapped.address.canonical(), 2 * PAGE)
        ]
    );
    assert!(ticket.queued(request, 0x100).is_err());
    assert!(ticket.consumed(request, 0).is_err());
    ticket.queued(request, 4).unwrap();
    assert!(ticket.queued(request, 4).is_err());
    io.firmware_done(7);
    assert_eq!(
        ticket.step(&mut io, true),
        Ok(UnmapProgress::WaitingFirmware)
    );
    assert!(!ticket.consumed(request, 3).unwrap());
    assert_eq!(
        ticket.step(&mut io, true),
        Ok(UnmapProgress::WaitingFirmware)
    );
    assert!(ticket.consumed(request, 4).unwrap());
    assert_eq!(ticket.step(&mut io, true), Ok(UnmapProgress::Complete));
    assert_eq!(io.tables.lookup_with(mapped.address, io.lower).unwrap(), 0);
    assert_eq!(
        &io.trace.borrow()[5..],
        &[Trace::Finish(7), Trace::Edit(None), Trace::Invalidate]
    );
    assert_eq!(io.flush.borrow()[7].state, 0);
}

#[test]
fn ring_only_and_bad_handoff_cannot_retire_and_failure_keeps_state_and_backing() {
    let mapped = run(0x3000000000, 0xb00000000, PAGE, MemoryAttr::Cached);
    let mut io = FakeIo::new(&[mapped], 3);
    let mut ticket = ticket(&io, &[mapped], Realm::Vm(vm_id(3)));
    let UnmapProgress::NeedsFirmwareFlush(request) = ticket.step(&mut io, true).unwrap() else {
        panic!()
    };
    ticket.queued(request, 0).unwrap();
    ticket.consumed(request, 0).unwrap();
    assert_eq!(
        ticket.step(&mut io, true),
        Ok(UnmapProgress::WaitingFirmware)
    );
    io.flush.borrow_mut()[3].state = 2;
    io.flush.borrow_mut()[3].address += PAGE;
    assert_eq!(ticket.step(&mut io, true), Err(Error::AccessDenied));
    assert_eq!(ticket.phase, RetirePhase::Quarantined);
    assert_eq!(io.flush.borrow()[3].state, 2);
    assert_ne!(io.tables.lookup_with(mapped.address, io.lower).unwrap(), 0);
    assert!(!io.trace.borrow().contains(&Trace::Edit(None)));
    io.flush.borrow_mut()[3].address = mapped.address.canonical();
    assert_eq!(ticket.step(&mut io, true), Err(Error::AccessDenied));
}

#[test]
fn failed_first_invalidation_never_arms_firmware_and_failed_last_never_completes() {
    let mapped = run(0x3000000000, 0xb00000000, PAGE, MemoryAttr::Cached);
    let mut io = FakeIo::new(&[mapped], 3);
    io.fail_invalidation = Some(1);
    let mut first = ticket(&io, &[mapped], Realm::Vm(vm_id(3)));
    assert_eq!(first.step(&mut io, true), Err(Error::TimedOut));
    assert_eq!(first.phase, RetirePhase::Quarantined);
    assert_eq!(io.flush.borrow()[3].state, 0);
    assert_ne!(io.tables.lookup_with(mapped.address, io.lower).unwrap(), 0);
    let mut io = FakeIo::new(&[mapped], 9);
    io.fail_invalidation = Some(2);
    let mut last = ticket(&io, &[mapped], Realm::Vm(vm_id(3)));
    assert_eq!(last.step(&mut io, true), Err(Error::TimedOut));
    assert_eq!(last.phase, RetirePhase::Quarantined);
    assert_eq!(io.tables.lookup_with(mapped.address, io.lower).unwrap(), 0);
    assert_ne!(last.phase, RetirePhase::Complete);
}

#[test]
fn shared_unmap_and_never_bound_or_switched_user_cache_skip_fw_control_only() {
    for (attr, bound, current) in [
        (MemoryAttr::Shared, true, 3),
        (MemoryAttr::Cached, false, 3),
        (MemoryAttr::Cached, true, 8),
    ] {
        let mapped = run(0x3000000000, 0xb00000000, PAGE, attr);
        let mut io = FakeIo::new(&[mapped], current);
        let mut ticket = ticket(&io, &[mapped], Realm::Vm(vm_id(3)));
        assert_eq!(ticket.step(&mut io, bound), Ok(UnmapProgress::Complete));
        assert!(
            !io.trace
                .borrow()
                .iter()
                .any(|trace| matches!(trace, Trace::Arm(..)))
        );
        assert_eq!(io.tables.lookup_with(mapped.address, io.lower).unwrap(), 0);
        assert_eq!(
            io.invalidations.get(),
            if attr == MemoryAttr::Shared { 1 } else { 2 }
        );
    }
}

#[test]
fn upper_cached_metadata_always_uses_slot64_and_large_flush_is_not_truncated() {
    let mapped = run(0x3000000000, 0xb00000000, PAGE, MemoryAttr::Cached);
    let mut io = FakeIo::new(&[mapped], u32::MAX);
    let mut ticket = ticket(&io, &[mapped], Realm::Kernel);
    let UnmapProgress::NeedsFirmwareFlush(request) = ticket.step(&mut io, true).unwrap() else {
        panic!()
    };
    assert_eq!(request.slot, 64);
    assert_eq!(
        u32::from_le_bytes(request.packet[12..16].try_into().unwrap()),
        64
    );
    let large = PteRun {
        bytes: 1 << 30,
        ..mapped
    };
    let chunks = flush_chunks(&[large]).unwrap();
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks[0].pages(), 65535);
    assert_eq!(chunks[1].pages(), 1);
    assert_eq!(
        chunks[1].start().raw(),
        large.address.raw() + MAX_FLUSH_BYTES
    );
    for chunk in chunks {
        assert!(wire::firmware_cache_flush(FlushSlot::global(), chunk).is_ok());
    }
}

#[test]
fn source_permissions_and_32k_guard_alignment_are_closed_roles() {
    assert_eq!(GpuAccess::Read.protection(), Protection::GpuRead);
    assert_eq!(GpuAccess::Write.protection(), Protection::GpuWrite);
    assert_eq!(GpuAccess::ReadWrite.protection(), Protection::GpuReadWrite);
    assert_eq!(
        OwnerRole::GpuFirmwareCached.mapping(),
        (Protection::FirmwareGpuReadWrite, MemoryAttr::Cached)
    );
    assert_eq!(
        OwnerRole::FirmwareGpuReadOnly.mapping(),
        (Protection::FirmwareReadWriteGpuRead, MemoryAttr::Cached)
    );
    assert_eq!(
        OwnerRole::FirmwarePrivate.mapping(),
        (Protection::FirmwareReadWrite, MemoryAttr::Cached)
    );
    assert_eq!(
        OwnerRole::FirmwareShared.mapping(),
        (Protection::FirmwareReadWrite, MemoryAttr::Shared)
    );
    let mut arena = Arena {
        next: 0x3000004000,
        end: 0x3000100000,
    };
    let a = arena.reserve_aligned(3 * PAGE, TVB_ALIGN).unwrap().raw();
    let b = arena.reserve_aligned(PAGE, TVB_ALIGN).unwrap().raw();
    assert_eq!(a % TVB_ALIGN, 0);
    assert_eq!(b % TVB_ALIGN, 0);
    assert!(b >= a + 4 * PAGE);
    assert_eq!(arena.reserve_aligned(PAGE, 0x6000), Err(Error::InvalidArgs));
}

struct Ttb {
    root: [u64; 8],
    words: [u64; 128],
    touched: Vec<u8>,
    invalidated: bool,
    fail: bool,
}
impl Publication for Ttb {
    fn root(&self, index: usize) -> Result<u64, Error> {
        Ok(self.root[index])
    }
    fn context(&self, index: usize) -> Result<u64, Error> {
        Ok(self.words[index])
    }
    fn set_window(&mut self, _: u64) -> Result<(), Error> {
        panic!("owned-VM changes cannot replace an upper root")
    }
    fn set_context0(&mut self, _: u64, _: u64) -> Result<(), Error> {
        panic!("context0 immutable")
    }
    fn set_context1(&mut self, _: u64) -> Result<(), Error> {
        panic!("generic slot setter required")
    }
    fn set_context(&mut self, slot: u8, value: u64, upper: u64) -> Result<(), Error> {
        assert!(!self.invalidated);
        assert_eq!(upper, 0);
        self.touched.push(slot);
        self.words[slot as usize * 2] = value;
        self.words[slot as usize * 2 + 1] = upper;
        Ok(())
    }
    fn barrier(&mut self) {}
    fn invalidate(&mut self) -> Result<(), Error> {
        self.invalidated = true;
        if self.fail {
            Err(Error::TimedOut)
        } else {
            Ok(())
        }
    }
}
#[test]
fn all_owned_slots_keep_every_other_ttbat_and_inherited_root_byte() {
    let root = [0xdfff7c403, 0xdfff84403, 0xe00000003, 0, 0, 0, 0, 0];
    for slot in [1u8, 2, 17, 63] {
        let mut words = [0; 128];
        words[0] = 0xe00100001;
        words[1] = 0xdfff7c001;
        let other = if slot == 17 { 18 } else { 17 };
        words[other * 2] = 0xe02000001 | (other as u64) << 48;
        let mut writer = Ttb {
            root,
            words,
            touched: Vec::new(),
            invalidated: false,
            fail: false,
        };
        let value = Root::new(0xf00000000, ContextId::new(slot).unwrap())
            .unwrap()
            .bits();
        change_context(&mut writer, root, words, slot, value).unwrap();
        assert_eq!(writer.root, root);
        assert_eq!(&writer.words[..2], &words[..2]);
        assert_eq!(writer.touched, [slot]);
        assert!(writer.invalidated);
        for index in 0..128 {
            assert_eq!(
                writer.words[index],
                if index == slot as usize * 2 {
                    value
                } else {
                    words[index]
                }
            );
        }
        let owned = writer.words;
        writer.invalidated = false;
        change_context(&mut writer, root, owned, slot, 0).unwrap();
        assert_eq!(writer.words, words);
        assert!(change_context(&mut writer, root, words, 0, value).is_err());
    }
}
#[test]
fn root_identity_mismatch_has_no_write_and_failed_tlbi_keeps_new_slot_published() {
    let root = [0xdfff7c403, 0xdfff84403, 0xe00000003, 0, 0, 0, 0, 0];
    let mut words = [0; 128];
    words[0] = 0xe00100001;
    words[1] = 0xdfff7c001;
    let mut writer = Ttb {
        root,
        words,
        touched: Vec::new(),
        invalidated: false,
        fail: false,
    };
    writer.words[24] = 0xbad000001;
    assert_eq!(
        change_context(&mut writer, root, words, 63, 0xf00000001),
        Err(Error::AccessDenied)
    );
    assert!(writer.touched.is_empty());
    assert!(!writer.invalidated);
    writer.words = words;
    writer.root[2] |= 1 << 10;
    assert_eq!(
        change_context(&mut writer, root, words, 63, 0xf00000001),
        Err(Error::AccessDenied)
    );
    assert!(writer.touched.is_empty());
    writer.root = root;
    writer.fail = true;
    assert_eq!(
        change_context(&mut writer, root, words, 63, 0x3f000f00000001),
        Err(Error::TimedOut)
    );
    assert_eq!(writer.words[126], 0x3f000f00000001);
    assert_eq!(writer.touched, [63]);
    assert_eq!(writer.root, root);
}

#[test]
fn completed_uses_and_cache_flush_do_not_detach_the_current_peer_vm() {
    for detached in [0, u32::MAX, 2] {
        let mut uat = ledger_uat();
        let id = vm_id(1);
        let mut fake = FakeBo::new();
        let object = bo::Buffer::prepare(&mut fake, Handle(99), PAGE).unwrap();
        let backing = uat.import_bo(object).unwrap();
        let mapped = run(0x3000000000, 0xb00000000, PAGE, MemoryAttr::Cached);
        let mapping = MappingId(100);
        uat.clients.bindings.push(Binding {
            id: mapping,
            realm: Realm::Vm(id),
            backing,
            runs: vec![mapped],
            uncertain: false,
            reservation: None,
        });
        let job_use = uat.begin_use(id).unwrap();
        let metadata_use = uat.begin_owner_use(&[mapping]).unwrap();
        let mut io = FakeIo::new(&[mapped], id.slot as u32);
        let mut retirement = ticket(&io, &[mapped], Realm::Vm(id));
        retirement.cuts.push(Cut {
            binding: 0,
            remaining: Vec::new(),
        });
        uat.clients.vm_mut(id).unwrap().unmap = Some(retirement.id);

        // These owner-only paths represent verified job completion and retired
        // containing firmware references. Neither claims that ASC switched VM.
        uat.owner_complete_use(job_use).unwrap();
        uat.owner_complete_metadata_use(metadata_use).unwrap();
        assert_eq!(uat.clients.retirement_idle(&retirement), Ok(()));
        let UnmapProgress::NeedsFirmwareFlush(request) = retirement.step(&mut io, true).unwrap()
        else {
            panic!()
        };
        retirement.queued(request, 4).unwrap();
        io.firmware_done(id.slot);
        assert!(retirement.consumed(request, 4).unwrap());
        assert_eq!(retirement.step(&mut io, true), Ok(UnmapProgress::Complete));
        uat.clients.commit_retirement(&mut retirement).unwrap();
        uat.clients.retirements.push(Some(retirement));
        assert_eq!(uat.clients.ready_to_retire_vm(id), Ok(()));
        assert_eq!(io.current, id.slot as u32);

        let (root, words) = uat.client_identity().unwrap();
        let mut writer = Ttb {
            root,
            words,
            touched: Vec::new(),
            invalidated: false,
            fail: false,
        };
        // The callback samples the injected peer on each transaction, as the
        // native callback samples only after under_owned_handoff acquires it.
        let peer = Cell::new(id.slot as u32);
        let backing_bytes = uat.ledger_counts().backing_bytes;
        for retry in 0..8 {
            let mut attempt = VmRetireAttempt::default();
            assert_eq!(
                uat.clients
                    .retire_published_vm_with(id, &mut attempt, |attempt| {
                        attempt.remove(&mut writer, root, words, id.slot, peer.get())
                    }),
                Err(Error::ShouldWait)
            );
            assert_eq!(attempt.current, Some(id.slot as u32));
            assert!(!attempt.changed);
            assert_eq!(writer.words, words);
            assert_eq!(writer.root, root);
            assert!(writer.touched.is_empty());
            assert!(!writer.invalidated);
            assert_eq!(uat.clients.vm(id).unwrap().phase, VmPhase::Published);
            assert!(uat.clients.vm(id).unwrap().root_visible);
            assert!(uat.clients.slot_reserved(id.slot));
            assert!(!uat.clients.identity_uncertain);
            assert_eq!(uat.ledger_counts().backing_bytes, backing_bytes);
            assert_eq!((fake.reclaims, fake.closes), (0, 0));
            assert_eq!(
                uat.clients.record_retire_observation(id, peer.get()),
                Ok(retry == 0),
                "an unchanged locked refusal is reported once"
            );
        }
        let config = uat.clients.vm(id).unwrap().config;
        let mut tables = Tables::new(Ram::new()).unwrap();
        let another = uat.clients.prepare_vm(&mut tables, config, false).unwrap();
        assert_ne!(another.slot, id.slot, "refusal cannot release the VM slot");

        peer.set(detached);
        let mut attempt = VmRetireAttempt::default();
        assert_eq!(
            uat.clients
                .retire_published_vm_with(id, &mut attempt, |attempt| {
                    attempt.remove(&mut writer, root, words, id.slot, peer.get())
                }),
            Ok(())
        );
        assert_eq!(attempt.current, Some(detached));
        assert!(attempt.changed);
        let mut removed = words;
        removed[id.slot as usize * 2] = 0;
        assert_eq!(writer.words, removed);
        assert_eq!(writer.root, root);
        assert_eq!(writer.touched, [id.slot]);
        assert!(writer.invalidated);
        assert_eq!(uat.clients.vm(id).unwrap().phase, VmPhase::Retired);
        assert!(!uat.clients.vm(id).unwrap().root_visible);
        assert!(!uat.clients.slot_reserved(id.slot));
        assert_eq!(
            uat.clients.record_retire_observation(id, detached),
            Ok(false)
        );
        assert_eq!(
            uat.clients
                .retire_published_vm_with(id, &mut VmRetireAttempt::default(), |_| {
                    panic!("a retired incarnation cannot clear or invalidate twice")
                }),
            Err(Error::Busy)
        );
        assert_eq!(writer.touched, [id.slot]);
        let reused = uat.clients.prepare_vm(&mut tables, config, false).unwrap();
        assert_eq!(reused.slot, id.slot);
        assert_ne!(reused.generation, id.generation);
        assert_eq!(
            uat.clients
                .record_retire_observation(reused, reused.slot as u32),
            Ok(true)
        );
    }
}

#[test]
fn vm_retire_tlbi_failure_quarantines_without_releasing_the_slot() {
    let mut uat = ledger_uat();
    let id = vm_id(1);
    let (root, words) = uat.client_identity().unwrap();
    let mut writer = Ttb {
        root,
        words,
        touched: Vec::new(),
        invalidated: false,
        fail: true,
    };
    let mut attempt = VmRetireAttempt::default();
    assert_eq!(
        uat.clients
            .retire_published_vm_with(id, &mut attempt, |attempt| {
                attempt.remove(&mut writer, root, words, id.slot, 0)
            }),
        Err(Error::TimedOut)
    );
    assert!(attempt.changed);
    assert_eq!(writer.words[id.slot as usize * 2], 0);
    assert_eq!(writer.touched, [id.slot]);
    assert!(writer.invalidated);
    assert!(uat.clients.identity_uncertain);
    assert!(uat.clients.vm(id).unwrap().root_visible);
    assert_eq!(uat.clients.vm(id).unwrap().phase, VmPhase::Quarantined);
    assert!(uat.clients.slot_reserved(id.slot));
    assert_eq!(
        uat.clients
            .retire_published_vm_with(id, &mut VmRetireAttempt::default(), |_| {
                panic!("uncertain removal cannot be retried as a clean transaction")
            }),
        Err(Error::Busy)
    );
    assert_eq!(writer.touched, [id.slot]);
}

pub(super) struct FakeBo {
    next: u32,
    physical: u64,
    objects: Vec<(Handle, u64)>,
    reclaims: usize,
    closes: usize,
}
impl FakeBo {
    pub(super) fn new() -> Self {
        Self {
            next: 1,
            physical: 0xb00000000,
            objects: Vec::new(),
            reclaims: 0,
            closes: 0,
        }
    }
    fn object(&mut self, bytes: u64) -> Handle {
        let handle = Handle(self.next);
        self.next += 1;
        self.objects.push((handle, bytes));
        handle
    }
}
impl bo::Backend for FakeBo {
    fn allocate(&mut self, _: Handle, bytes: u64) -> Result<(Handle, u64), Error> {
        let physical = self.physical;
        self.physical += bytes + PAGE;
        Ok((self.object(bytes), physical))
    }
    fn compose(&mut self, parts: &[Handle]) -> Result<Handle, Error> {
        let bytes: u64 = parts
            .iter()
            .map(|handle| {
                self.objects
                    .iter()
                    .find(|value| value.0 == *handle)
                    .unwrap()
                    .1
            })
            .sum();
        Ok(self.object(bytes))
    }
    fn size(&mut self, handle: Handle) -> Result<u64, Error> {
        self.objects
            .iter()
            .find(|value| value.0 == handle)
            .map(|value| value.1)
            .ok_or(Error::BadHandle)
    }
    fn reclaim(&mut self, _: Handle, _: Handle) -> Result<(), Error> {
        self.reclaims += 1;
        Ok(())
    }
    fn close(&mut self, _: Handle) -> Result<(), Error> {
        self.closes += 1;
        Ok(())
    }
}
pub(super) fn ledger_uat() -> Uat {
    let memory = NativeMemory {
        resource: Handle(100),
        blocks: Vec::new(),
        block_index: PhysicalIndex::default(),
        source_views: Vec::new(),
        line: 64,
        window: CPU_WINDOW,
    };
    let mut clients = Clients::new();
    for slot in [1, 2] {
        let config = VmConfig::new(0x3000000000, 0x3020000000).unwrap();
        clients.vms.push(ClientVm {
            id: vm_id(slot),
            config,
            lower: 0xe00000000 + slot as u64 * PAGE,
            phase: VmPhase::Published,
            root_visible: true,
            arenas: [
                Arena {
                    next: config.start,
                    end: config.split,
                },
                Arena {
                    next: config.split,
                    end: config.end,
                },
            ],
            uses: Vec::new(),
            unmap: None,
            revision: 1,
            retire_observed: None,
        });
    }
    Uat {
        tables: Tables {
            memory,
            pages: Vec::new(),
            lower: 0xe10000000,
            upper_l2: 0xe20000000,
            free: Vec::new(),
        },
        layout: PublicationLayout {
            ttbs_base: 0xdfff00000,
            ttbs_size: PAGE,
            root_base: 0xdfff7c000,
            root_size: PAGE,
            inherited: [0xdfff7c403, 0xdfff84403, 0, 0, 0, 0, 0, 0],
            dma: Handle(100),
            maintenance: Handle(101),
        },
        root: Borrowed {
            _memory: Handle(102),
            cpu: 0,
            _physical: 0xdfff7c000,
            bytes: PAGE,
        },
        ttbs: Borrowed {
            _memory: Handle(103),
            cpu: 0,
            _physical: 0xdfff00000,
            bytes: PAGE,
        },
        arenas: core::array::from_fn(|index| Arena {
            next: 0xffffffa000000000 + index as u64 * 0x100000,
            end: 0xffffffa000100000 + index as u64 * 0x100000,
        }),
        buffers: Vec::new(),
        io_addresses: None,
        published: true,
        publication_attempted: true,
        poisoned: false,
        graph_ready: true,
        execution: None,
        clients,
    }
}

#[test]
fn custody_ordinary_view_aliases_and_uncertainty_never_release_private_pins() {
    let mut fake = FakeBo::new();
    let mut uat = ledger_uat();
    let object = bo::Buffer::prepare(&mut fake, Handle(99), 2 * PAGE).unwrap();
    let handle = object.memory().unwrap();
    let id = uat.import_bo(object).unwrap();
    assert_eq!(uat.ordinary_memory(id), Ok(handle));
    assert_eq!(uat.backing_size(id), Ok(2 * PAGE));
    uat.clients.mark_visible(id).unwrap();
    uat.clients.mark_visible(id).unwrap();
    assert_eq!(
        uat.clients
            .backing_mut(id)
            .unwrap()
            .value
            .rollback_unpublished(&mut fake),
        Err(Error::AccessDenied)
    );
    // Simulate the exact success point of PTE/TLBI publication for alias tests.
    uat.clients.backing_mut(id).unwrap().uncertain = false;
    for (index, realm) in [Realm::Vm(vm_id(1)), Realm::Vm(vm_id(2)), Realm::Timestamp]
        .into_iter()
        .enumerate()
    {
        uat.clients.bindings.push(Binding {
            id: MappingId(index as u64),
            realm,
            backing: id,
            runs: vec![run(0x1500000000, 0xb00000000, PAGE, MemoryAttr::Shared)],
            uncertain: false,
            reservation: None,
        });
    }
    uat.clients.bindings[0].runs.clear();
    assert_eq!(uat.release_backing(id), Err(Error::Busy));
    uat.clients.quarantine(Realm::Vm(vm_id(2)));
    assert_eq!(uat.ordinary_memory(id), Err(Error::Busy));
    assert!(uat.clients.realm_available(Realm::Vm(vm_id(1))).is_ok());
    assert!(uat.clients.realm_available(Realm::Vm(vm_id(2))).is_err());
    drop(uat);
    assert_eq!((fake.reclaims, fake.closes), (0, 0));
}

#[test]
fn refused_import_returns_the_complete_unpublished_object_for_explicit_rollback() {
    let mut fake = FakeBo::new();
    let mut uat = ledger_uat();
    let object = bo::Buffer::prepare(&mut fake, Handle(99), PAGE).unwrap();
    let handle = object.memory().unwrap();
    uat.poisoned = true;
    let mut failure = uat.import_bo(object).unwrap_err();
    assert_eq!(failure.error, Error::Busy);
    assert_eq!(failure.backing.memory(), Ok(handle));
    assert_eq!((fake.reclaims, fake.closes), (0, 0));
    failure.backing.rollback_unpublished(&mut fake).unwrap();
    assert_eq!(fake.reclaims, 1);
    assert_eq!(fake.closes, 2);
}

#[test]
fn vm_and_owner_metadata_leases_block_retirement_and_replayed_completion() {
    let mut uat = ledger_uat();
    let mut fake = FakeBo::new();
    let object = bo::Buffer::prepare(&mut fake, Handle(99), PAGE).unwrap();
    let backing = uat.import_bo(object).unwrap();
    let map = MappingId(100);
    uat.clients.bindings.push(Binding {
        id: map,
        realm: Realm::Kernel,
        backing,
        runs: vec![run(
            0xffffffa000000000,
            0xb00000000,
            PAGE,
            MemoryAttr::Cached,
        )],
        uncertain: false,
        reservation: None,
    });
    let lease1 = uat.begin_use(vm_id(1)).unwrap();
    let nonce = lease1.nonce;
    let lease2 = uat.begin_use(vm_id(2)).unwrap();
    let owner = uat.begin_owner_use(&[map]).unwrap();
    let owner_nonce = owner.nonce;
    let io = FakeIo::new(
        &[run(0x3000000000, 0xb00000000, PAGE, MemoryAttr::Cached)],
        0,
    );
    let mut retire = ticket(&io, &[], Realm::Kernel);
    retire.cuts.push(Cut {
        binding: 0,
        remaining: Vec::new(),
    });
    uat.clients.kernel_unmap = Some(retire.id);
    assert_eq!(uat.begin_use(vm_id(1)), Err(Error::Busy));
    assert_eq!(uat.clients.retirement_idle(&retire), Err(Error::ShouldWait));
    uat.owner_complete_use(lease1).unwrap();
    uat.owner_complete_use(lease2).unwrap();
    assert_eq!(uat.clients.retirement_idle(&retire), Err(Error::ShouldWait));
    uat.owner_complete_metadata_use(owner).unwrap();
    assert_eq!(uat.clients.retirement_idle(&retire), Ok(()));
    assert_eq!(
        uat.owner_complete_use(UseLease {
            nonce,
            vm: vm_id(1)
        }),
        Err(Error::NotFound)
    );
    assert_eq!(
        uat.owner_complete_metadata_use(OwnerUseLease { nonce: owner_nonce }),
        Err(Error::NotFound)
    );
    let old = vm_id(1);
    uat.clients.vm_mut(old).unwrap().phase = VmPhase::Retired;
    assert!(!uat.clients.slot_reserved(1));
    assert_eq!(uat.begin_use(old), Err(Error::Busy));
}

#[test]
fn system_cache_minimum_has_no_local_only_or_missing_metadata_fallback() {
    assert_eq!(cache_line_minimum(4, 4), Ok(4));
    assert_eq!(cache_line_minimum(64, 128), Ok(64));
    assert_eq!(cache_line_minimum(4096, 131072), Ok(4096));
    for (minimum, local) in [
        (0, 128),
        (2, 128),
        (3, 128),
        (96, 128),
        (128, 64),
        (8192, 8192),
        (131072, 131072),
        (262144, 262144),
    ] {
        assert_eq!(cache_line_minimum(minimum, local), Err(Error::InvalidArgs));
    }
}

#[test]
fn owner_va_is_reusable_only_after_complete_flush_remove_and_final_invalidation() {
    for final_tlbi_failure in [false, true] {
        let mut clients = Clients::new();
        let mut arena = Arena {
            next: 0xffffffa000000000,
            end: 0xffffffa100000000,
        };
        let reservation = clients
            .va
            .reserve(&mut arena, Realm::Kernel, 0, PAGE, PAGE, 1)
            .unwrap();
        let mapped = run(reservation.address(), 0xb00000000, PAGE, MemoryAttr::Cached);
        let mut io = FakeIo::new(&[mapped], u32::MAX);
        if final_tlbi_failure {
            io.fail_invalidation = Some(2);
        }
        let mut retirement = ticket(&io, &[mapped], Realm::Kernel);
        retirement.cuts.push(Cut {
            binding: 0,
            remaining: Vec::new(),
        });
        clients.kernel_unmap = Some(retirement.id);
        clients.bindings.push(Binding {
            id: MappingId(1),
            realm: Realm::Kernel,
            backing: BackingId(1),
            runs: vec![mapped],
            uncertain: false,
            reservation: Some(reservation),
        });
        let UnmapProgress::NeedsFirmwareFlush(request) = retirement.step(&mut io, true).unwrap()
        else {
            panic!()
        };
        assert_eq!(clients.commit_retirement(&mut retirement), Err(Error::Busy));
        let not_yet = clients
            .va
            .reserve(&mut arena, Realm::Kernel, 0, PAGE, PAGE, 2)
            .unwrap();
        assert_ne!(not_yet.address(), reservation.address());
        retirement.queued(request, 1).unwrap();
        retirement.consumed(request, 1).unwrap();
        io.firmware_done(64);
        if final_tlbi_failure {
            assert_eq!(retirement.step(&mut io, true), Err(Error::TimedOut));
            assert_eq!(clients.commit_retirement(&mut retirement), Err(Error::Busy));
            let still_busy = clients
                .va
                .reserve(&mut arena, Realm::Kernel, 0, PAGE, PAGE, 3)
                .unwrap();
            assert_ne!(still_busy.address(), reservation.address());
            assert!(!clients.bindings[0].runs.is_empty());
        } else {
            assert_eq!(retirement.step(&mut io, true), Ok(UnmapProgress::Complete));
            clients.commit_retirement(&mut retirement).unwrap();
            let reused = clients
                .va
                .reserve(&mut arena, Realm::Kernel, 0, PAGE, PAGE, 3)
                .unwrap();
            assert_eq!(reused.address(), reservation.address());
            assert!(clients.bindings[0].runs.is_empty());
            assert_eq!(clients.va.release(reservation), Err(Error::AccessDenied));
        }
    }
}

#[test]
fn owner64_threshold_access_is_aligned_atomic_and_logically_bounded() {
    let mut uat = ledger_uat();
    let mut fake = FakeBo::new();
    let object = bo::Buffer::prepare(&mut fake, Handle(99), PAGE).unwrap();
    let memory = object.memory().unwrap();
    let backing = uat.import_bo(object).unwrap();
    let mut words = vec![0x6b6b6b6b6b6b6b6bu64; PAGE as usize / 8];
    let cpu = words.as_mut_ptr() as u64;
    let storage = uat.clients.backing_mut(backing).unwrap();
    storage.owner_only = true;
    storage.cpu = Some(cpu);
    uat.clients.bindings.push(Binding {
        id: MappingId(999),
        realm: Realm::Kernel,
        backing,
        runs: vec![run(
            0xffffffa800000000,
            0xb00000000,
            PAGE,
            MemoryAttr::Shared,
        )],
        uncertain: false,
        reservation: None,
    });
    let buffer = OwnerBuffer {
        backing,
        mapping: MappingId(999),
        memory,
        cpu,
        address: 0xffffffa800000000,
        bytes: 16,
    };
    uat.write_owner64(buffer, 8, 0xfedcba9876543210).unwrap();
    assert_eq!(uat.read_owner64(buffer, 8), Ok(0xfedcba9876543210));
    assert_eq!(words[0], 0x6b6b6b6b6b6b6b6b);
    assert_eq!(words[2], words[0]);
    assert_eq!(uat.write_owner64(buffer, 4, 0), Err(Error::InvalidArgs));
    assert_eq!(uat.read_owner64(buffer, 16), Err(Error::OutOfRange));
    uat.clients.bindings[0].runs.clear();
    assert_eq!(uat.read_owner64(buffer, 8), Err(Error::AccessDenied));
}

#[test]
fn failed_vm_prepare_returns_its_reserved_identity_and_never_reuses_the_slot() {
    let mut clients = Clients::new();
    let mut tables = Tables::new(Ram::new()).unwrap();
    let config = VmConfig::new(0x3000000000, 0x3020000000).unwrap();
    tables.memory.fail_store = Some(1);
    let failure = clients.prepare_vm(&mut tables, config, false).unwrap_err();
    assert_eq!(failure.error, Error::TimedOut);
    let failed = failure.vm.unwrap();
    assert_eq!(failed.slot(), 1);
    assert_eq!(clients.vm(failed).unwrap().phase, VmPhase::Quarantined);
    assert_ne!(clients.vm(failed).unwrap().lower, 0);
    assert!(clients.slot_reserved(1));
    assert!(tables.memory.pages.len() >= 4);
    tables.memory.fail_store = None;
    let next = clients.prepare_vm(&mut tables, config, false).unwrap();
    assert_eq!(next.slot(), 2);
    assert_ne!(next.generation(), failed.generation());
    let mut uat = ledger_uat();
    uat.poisoned = true;
    assert_eq!(
        uat.create_vm_owned(config),
        Err(VmCreateFailure {
            error: Error::Busy,
            vm: None
        })
    );
}

include!("index_tests.rs");

#[test]
fn same_live_tree_rebind_churn_keeps_physical_tables_and_other_root_intact() {
    let mut mapped = run(0x1500000000, 0xb00000000, 2 * PAGE, MemoryAttr::Cached);
    let mut io = FakeIo::new(&[mapped], 7);
    let other = io.tables.new_table(1).unwrap();
    let foreign = run(
        mapped.address.canonical(),
        0xc00000000,
        PAGE,
        MemoryAttr::Shared,
    );
    io.tables.map_runs(&[foreign], other).unwrap();
    let foreign_word = io.tables.lookup_with(foreign.address, other).unwrap();
    let pages = io.tables.memory.pages.len();
    let physical_tables: Vec<_> = io.tables.pages.iter().map(|p| p.physical).collect();
    for cycle in 0..1024 {
        let mut retirement = ticket(&io, &[mapped], Realm::Vm(vm_id(7)));
        let UnmapProgress::NeedsFirmwareFlush(request) = retirement.step(&mut io, true).unwrap()
        else {
            panic!("current cached slot still requires firmware flush")
        };
        retirement.queued(request, 4).unwrap();
        io.firmware_done(7);
        assert!(!retirement.consumed(request, 3).unwrap());
        assert_eq!(
            retirement.step(&mut io, true),
            Ok(UnmapProgress::WaitingFirmware)
        );
        assert_ne!(io.tables.lookup_with(mapped.address, io.lower).unwrap(), 0);
        assert!(retirement.consumed(request, 4).unwrap());
        assert_eq!(retirement.step(&mut io, true), Ok(UnmapProgress::Complete));
        assert_eq!(io.tables.lookup_with(mapped.address, io.lower).unwrap(), 0);
        mapped.physical = 0xb00000000 + (cycle + 1) * 2 * PAGE;
        io.tables.map_runs(&[mapped], io.lower).unwrap();
        io.tables.verify_runs(&[mapped], io.lower).unwrap();
        assert_eq!(io.tables.memory.pages.len(), pages);
        assert_eq!(
            io.tables
                .pages
                .iter()
                .map(|p| p.physical)
                .collect::<Vec<_>>(),
            physical_tables
        );
        assert_eq!(
            io.tables.lookup_with(foreign.address, other).unwrap(),
            foreign_word
        );
    }
}

#[test]
fn same_live_vm_still_grows_tables_when_visiting_new_leaf_table_ranges() {
    let first = run(0x1500000000, 0xb00000000, PAGE, MemoryAttr::Shared);
    let mut io = FakeIo::new(&[first], 7);
    let initial = io.tables.memory.pages.len();
    for range in 0..16 {
        // Each 32 MiB step requires a distinct L3 table. Clearing its last data
        // leaf does not retire that table or authorize physical reuse elsewhere.
        let mapped = run(
            0x1500000000 + range * (32 << 20),
            0xb00000000,
            PAGE,
            MemoryAttr::Shared,
        );
        if range != 0 {
            io.tables.map_runs(&[mapped], io.lower).unwrap();
        }
        let allocated = io.tables.memory.pages.len();
        let mut retirement = ticket(&io, &[mapped], Realm::Vm(vm_id(7)));
        assert_eq!(retirement.step(&mut io, true), Ok(UnmapProgress::Complete));
        assert_eq!(io.tables.lookup_with(mapped.address, io.lower).unwrap(), 0);
        assert_eq!(io.tables.memory.pages.len(), allocated);
        assert_eq!(allocated, initial + range as usize);
    }
}
