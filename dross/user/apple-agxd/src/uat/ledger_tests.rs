// SPDX-License-Identifier: GPL-2.0-or-later
use super::*;

#[test]
fn released_backings_reuse_one_row_and_only_bounded_positive_receipts_retry() {
    let mut uat = ledger_uat();
    let mut backend = FakeBo::new();
    let mut first = None;
    let mut previous = None;
    for _ in 0..4096 {
        let value = bo::Buffer::prepare(&mut backend, Handle(99), PAGE).unwrap();
        let id = uat.import_bo(value).unwrap();
        first.get_or_insert(id);
        if let Some(old) = previous {
            assert_ne!(old, id);
            assert_eq!(uat.ordinary_memory(old), Err(Error::NotFound));
            let reclaimed = backend.reclaims;
            uat.release_backing(old).unwrap();
            assert_eq!(backend.reclaims, reclaimed);
            assert!(!uat.clients.backing(id).unwrap().released);
        }
        uat.release_backing_with(&mut backend, id).unwrap();
        let released = backend.reclaims;
        uat.release_backing(id).unwrap();
        assert_eq!(backend.reclaims, released);
        let counts = uat.ledger_counts();
        assert_eq!(counts.backing_rows, 1);
        assert_eq!(counts.active_backings, 0);
        assert!(counts.recent_backing_receipts <= counts.receipt_capacity);
        previous = Some(id);
    }
    let before = backend.reclaims;
    assert_eq!(
        uat.release_backing_with(&mut backend, first.unwrap()),
        Err(Error::NotFound)
    );
    assert_eq!(
        uat.release_backing_with(&mut backend, BackingId(u64::MAX)),
        Err(Error::NotFound)
    );
    assert_eq!(backend.reclaims, before);
    assert_eq!(
        uat.ledger_counts().recent_backing_receipts,
        rows::RECEIPT_CAPACITY
    );
}

#[test]
fn repeated_real_table_edits_keep_binding_ticket_and_va_rows_at_one() {
    let mut uat = ledger_uat();
    let mut backend = FakeBo::new();
    let invalid_report = crate::owner::preflight(&Bootstrap::parse(b"", &[]));
    assert!(!invalid_report.asc_may_be_running);
    let mut first = None;
    let mut previous = None;
    let mut previous_mapping = None;
    let mut first_address = None;
    for _ in 0..1024 {
        let value = bo::Buffer::prepare(&mut backend, Handle(99), PAGE).unwrap();
        let backing = uat.import_bo(value).unwrap();
        let physical = uat.clients.backing(backing).unwrap().spans[0].physical;
        uat.clients.mark_visible(backing).unwrap();
        uat.clients.backing_mut(backing).unwrap().owner_only = true;
        let nonce = uat.clients.nonce().unwrap();
        let reservation = uat
            .clients
            .va
            .reserve(&mut uat.arenas[1], Realm::Kernel, 1, PAGE, PAGE, nonce)
            .unwrap();
        let address = reservation.address();
        assert_eq!(*first_address.get_or_insert(address), address);
        let mapped = PteRun {
            protection: Protection::FirmwareReadWrite,
            ..run(address, physical, PAGE, MemoryAttr::Shared)
        };
        let mut io = FakeIo::new(&[mapped], 0);
        let binding_row = uat.clients.reserve_binding_row().unwrap();
        let mapping = MappingId(uat.clients.nonce().unwrap());
        uat.clients.put_binding(
            binding_row,
            Binding {
                id: mapping,
                realm: Realm::Kernel,
                backing,
                runs: vec![mapped],
                uncertain: false,
                reservation: Some(reservation),
            },
        );
        uat.clients.backing_mut(backing).unwrap().uncertain = false;
        if let Some(old) = previous {
            assert_eq!(
                uat.advance_unmap(&invalid_report, old),
                Ok(UnmapProgress::Complete)
            );
            assert_eq!(uat.clients.bindings[binding_row].id, mapping);
            assert_ne!(io.tables.lookup_with(mapped.address, io.lower).unwrap(), 0);
        }
        if let Some(old_mapping) = previous_mapping {
            assert_eq!(uat.begin_owner_unmap(old_mapping), Err(Error::NotFound));
        }
        let metadata_use = uat.begin_owner_use(&[mapping]).unwrap();
        let row = uat.clients.reserve_retirement_row().unwrap();
        let id = UnmapId(uat.clients.nonce().unwrap());
        first.get_or_insert(id);
        let mut retirement = ticket(&io, &[mapped], Realm::Kernel);
        retirement.id = id;
        retirement.cuts.push(Cut {
            binding: binding_row,
            remaining: Vec::new(),
        });
        uat.clients.kernel_unmap = Some(id);
        assert_eq!(
            uat.clients.retirement_idle(&retirement),
            Err(Error::ShouldWait)
        );
        uat.owner_complete_metadata_use(metadata_use).unwrap();
        uat.clients.retirement_idle(&retirement).unwrap();
        assert_eq!(retirement.step(&mut io, true), Ok(UnmapProgress::Complete));
        assert_eq!(io.tables.lookup_with(mapped.address, io.lower).unwrap(), 0);
        uat.clients.commit_retirement(&mut retirement).unwrap();
        uat.clients.put_retirement(row, retirement);
        uat.release_backing_with(&mut backend, backing).unwrap();
        assert_eq!(
            uat.advance_unmap(&invalid_report, id),
            Ok(UnmapProgress::Complete)
        );
        let counts = uat.ledger_counts();
        assert_eq!(
            (
                counts.binding_rows,
                counts.retirement_rows,
                counts.backing_rows,
                counts.va_rows
            ),
            (1, 1, 1, 1)
        );
        assert_eq!(
            (
                counts.active_bindings,
                counts.pending_retirements,
                counts.active_backings
            ),
            (0, 0, 0)
        );
        previous = Some(id);
        previous_mapping = Some(mapping);
    }
    assert_eq!(
        uat.advance_unmap(&invalid_report, first.unwrap()),
        Err(Error::NotFound)
    );
    assert_eq!(
        uat.advance_unmap(&invalid_report, UnmapId(u64::MAX)),
        Err(Error::NotFound)
    );
    assert_eq!(
        uat.ledger_counts().recent_unmap_receipts,
        rows::RECEIPT_CAPACITY
    );
}

#[test]
fn live_uncertain_leased_reserved_and_flushing_rows_never_recycle() {
    let mut clients = Clients::new();
    let id = MappingId(11);
    clients.bindings.push(Binding {
        id,
        realm: Realm::Kernel,
        backing: BackingId(1),
        runs: Vec::new(),
        uncertain: false,
        reservation: None,
    });
    assert_eq!(clients.reserve_binding_row(), Ok(0));
    clients.bindings[0].uncertain = true;
    assert_eq!(clients.reserve_binding_row(), Ok(1));
    clients.bindings[0].uncertain = false;
    clients.bindings[0].runs.push(run(
        0xffffffa000000000,
        0xb00000000,
        PAGE,
        MemoryAttr::Cached,
    ));
    assert_eq!(clients.reserve_binding_row(), Ok(1));
    clients.bindings[0].runs.clear();
    clients.owner_uses.push(OwnerUse {
        nonce: 1,
        mappings: vec![id],
    });
    assert_eq!(clients.reserve_binding_row(), Ok(1));
    clients.owner_uses.clear();
    let mut arena = Arena {
        next: 0xffffffa000000000,
        end: 0xffffffa100000000,
    };
    let reservation = clients
        .va
        .reserve(&mut arena, Realm::Kernel, 0, PAGE, PAGE, 1)
        .unwrap();
    clients.bindings[0].reservation = Some(reservation);
    assert_eq!(clients.reserve_binding_row(), Ok(1));
    clients.bindings[0].reservation = None;
    let mapped = run(0x3000000000, 0xb00000000, PAGE, MemoryAttr::Cached);
    let io = FakeIo::new(&[mapped], 3);
    let mut retirement = ticket(&io, &[mapped], Realm::Vm(vm_id(3)));
    retirement.cuts.push(Cut {
        binding: 0,
        remaining: Vec::new(),
    });
    retirement.phase = RetirePhase::Flushing;
    clients.retirements.push(Some(retirement));
    assert_eq!(clients.reserve_binding_row(), Ok(1));
    assert_eq!(clients.reserve_retirement_row(), Ok(1));
    clients.retirements[0].as_mut().unwrap().phase = RetirePhase::Quarantined;
    assert_eq!(clients.reserve_binding_row(), Ok(1));
    assert_eq!(clients.reserve_retirement_row(), Ok(1));
    clients.retirements[0].as_mut().unwrap().phase = RetirePhase::Complete;
    assert_eq!(clients.reserve_binding_row(), Ok(0));
    assert_eq!(clients.reserve_retirement_row(), Ok(0));
}

struct FailBo {
    inner: FakeBo,
    fail: bool,
}
impl bo::Backend for FailBo {
    fn allocate(&mut self, scope: Handle, bytes: u64) -> Result<(Handle, u64), Error> {
        bo::Backend::allocate(&mut self.inner, scope, bytes)
    }
    fn compose(&mut self, parts: &[Handle]) -> Result<Handle, Error> {
        bo::Backend::compose(&mut self.inner, parts)
    }
    fn size(&mut self, memory: Handle) -> Result<u64, Error> {
        bo::Backend::size(&mut self.inner, memory)
    }
    fn reclaim(&mut self, scope: Handle, memory: Handle) -> Result<(), Error> {
        if self.fail {
            Err(Error::TimedOut)
        } else {
            bo::Backend::reclaim(&mut self.inner, scope, memory)
        }
    }
    fn close(&mut self, memory: Handle) -> Result<(), Error> {
        bo::Backend::close(&mut self.inner, memory)
    }
}
#[test]
fn partial_reclaim_is_not_a_receipt_or_reusable_backing_row() {
    let mut backend = FailBo {
        inner: FakeBo::new(),
        fail: true,
    };
    let mut uat = ledger_uat();
    let value = bo::Buffer::prepare(&mut backend, Handle(99), PAGE).unwrap();
    let id = uat.import_bo(value).unwrap();
    assert_eq!(
        uat.release_backing_with(&mut backend, id),
        Err(Error::TimedOut)
    );
    assert!(!uat.clients.backing_receipts.contains(id.0));
    assert!(uat.clients.backing(id).unwrap().releasing);
    assert!(!uat.clients.backing(id).unwrap().released);
    let next = bo::Buffer::prepare(&mut backend, Handle(99), PAGE).unwrap();
    let next_id = uat.import_bo(next).unwrap();
    assert_eq!(uat.ledger_counts().backing_rows, 2);
    assert_ne!(next_id, id);
    backend.fail = false;
    uat.release_backing_with(&mut backend, id).unwrap();
    assert!(uat.clients.backing_receipts.contains(id.0));
    assert!(uat.clients.backing(id).unwrap().released);
    let another = bo::Buffer::prepare(&mut backend, Handle(99), PAGE).unwrap();
    let another_id = uat.import_bo(another).unwrap();
    assert_eq!(uat.ledger_counts().backing_rows, 2);
    assert_ne!(another_id, id);
    assert_eq!(uat.release_backing(id), Ok(()));
    assert!(!uat.clients.backing(another_id).unwrap().released);
}

#[test]
fn retired_vm_row_reuse_keeps_fresh_generation_and_all_private_tables() {
    let mut clients = Clients::new();
    let mut tables = Tables::new(Ram::new()).unwrap();
    let config = VmConfig::new(0x3000000000, 0x3020000000).unwrap();
    let mut previous = None;
    for _ in 0..64 {
        let before = tables.memory.pages.len();
        let id = clients.prepare_vm(&mut tables, config, false).unwrap();
        assert_eq!(id.slot(), 1);
        assert_eq!(clients.vms.len(), 1);
        assert!(tables.memory.pages.len() > before);
        if let Some((old, lower)) = previous {
            assert_ne!(id, old);
            assert_eq!(clients.vm(old).err(), Some(Error::NotFound));
            assert_ne!(
                tables
                    .lookup_with(GpuVa::new(UNKNOWN_PAGE).unwrap(), lower)
                    .unwrap(),
                0
            );
        }
        let vm = clients.vm_mut(id).unwrap();
        let lower = vm.lower;
        assert!(!vm.root_visible);
        assert!(vm.uses.is_empty());
        assert_eq!(vm.unmap, None);
        vm.phase = VmPhase::Retired;
        previous = Some((id, lower));
    }
    assert!(tables.pages.len() > 64);
}

#[test]
fn byte_diagnostics_include_full_partial_and_orphan_requests_without_reclaim_proof() {
    let mut uat = ledger_uat();
    let mut backend = FailBo {
        inner: FakeBo::new(),
        fail: false,
    };
    let app = bo::Buffer::prepare(&mut backend, Handle(99), PAGE).unwrap();
    let app = uat.import_bo(app).unwrap();
    let owner = bo::Buffer::prepare(&mut backend, Handle(99), 2 * PAGE).unwrap();
    let owner = uat.import_bo(owner).unwrap();
    uat.clients.backing_mut(owner).unwrap().owner_only = true;
    let partial = bo::Buffer::prepare(&mut backend, Handle(99), 3 * PAGE).unwrap();
    let partial = uat.import_bo(partial).unwrap();
    backend.fail = true;
    assert_eq!(
        uat.release_backing_with(&mut backend, partial),
        Err(Error::TimedOut)
    );
    let orphan = bo::Buffer::prepare(&mut backend, Handle(99), 4 * PAGE).unwrap();
    uat.clients.orphans.push(orphan);
    let counts = uat.ledger_counts();
    assert_eq!(counts.backing_bytes, 10 * PAGE);
    assert_eq!(counts.owner_backing_bytes, 6 * PAGE);
    assert_eq!(
        (counts.orphan_backings, counts.orphan_backing_bytes),
        (1, 4 * PAGE)
    );
    assert_eq!(counts.active_backings, 3);
    assert_eq!(uat.owned_bytes(), 0);
    backend.fail = false;
    uat.release_backing_with(&mut backend, app).unwrap();
    assert_eq!(uat.ledger_counts().backing_bytes, 9 * PAGE);
    assert_eq!(uat.ledger_counts().owner_backing_bytes, 6 * PAGE);
    uat.release_backing_with(&mut backend, partial).unwrap();
    assert_eq!(uat.ledger_counts().backing_bytes, 6 * PAGE);
    assert_eq!(uat.ledger_counts().owner_backing_bytes, 6 * PAGE);
}

#[test]
fn exhausted_nonce_never_replaces_retired_vm_history_or_allocates_new_private_pages() {
    let mut clients = Clients::new();
    let mut tables = Tables::new(Ram::new()).unwrap();
    let config = VmConfig::new(0x3000000000, 0x3020000000).unwrap();
    let id = clients.prepare_vm(&mut tables, config, false).unwrap();
    clients.vm_mut(id).unwrap().phase = VmPhase::Retired;
    let before = tables.memory.pages.len();
    clients.next = u64::MAX;
    assert_eq!(
        clients.prepare_vm(&mut tables, config, false),
        Err(VmCreateFailure {
            error: Error::NoResources,
            vm: None
        })
    );
    assert_eq!(clients.vms.len(), 1);
    assert_eq!(clients.vms[0].id, id);
    assert_eq!(tables.memory.pages.len(), before);
}

#[test]
fn a_retired_vms_tables_and_dummy_page_serve_the_next_vm() {
    let mut clients = Clients::new();
    let mut tables = Tables::new(Ram::new()).unwrap();
    let config = VmConfig::new(0x3000000000, 0x3020000000).unwrap();
    let mut allocated = Vec::new();
    for round in 0..64 {
        let id = clients.prepare_vm(&mut tables, config, false).unwrap();
        let lower = clients.vm(id).unwrap().lower;
        // A mapping away from the dummy's: its own level-2 and level-3 tables.
        tables
            .map_with(
                GpuVa::new(0x3000000000).unwrap(),
                0xc00000000,
                PAGE,
                Protection::GpuRead,
                MemoryAttr::Shared,
                lower,
            )
            .unwrap();
        assert_ne!(tables.lookup_with(GpuVa::new(UNKNOWN_PAGE).unwrap(), lower).unwrap(), 0);
        clients.vm_mut(id).unwrap().phase = VmPhase::Retired;
        // The root, two level-2 and two level-3 tables, and the dummy page.
        assert_eq!(tables.release_vm(lower), Ok(6), "round {round}");
        assert!(!tables.owns_table(lower, 1), "a released root is no table");
        assert_eq!(tables.lookup_with(GpuVa::new(0x3000000000).unwrap(), lower), Err(Error::AccessDenied));
        allocated.push(tables.memory.pages.len());
    }
    assert!(allocated.windows(2).all(|pair| pair[0] == pair[1]), "a new VM allocates nothing once one has retired: {allocated:?}");
    // A page taken again is zeroed before it is named.
    let id = clients.prepare_vm(&mut tables, config, false).unwrap();
    let lower = clients.vm(id).unwrap().lower;
    let words: Vec<u64> = (0..PAGE / 8).map(|i| tables.memory.read64(lower, i * 8).unwrap()).collect();
    assert_eq!(words.iter().filter(|&&w| w != 0).count(), 1, "the new root names only the dummy's table");
}

#[test]
fn an_adopted_owner_frees_the_tables_no_root_reaches() {
    let mut clients = Clients::new();
    let mut tables = Tables::new(Ram::new()).unwrap();
    let config = VmConfig::new(0x3000000000, 0x3020000000).unwrap();
    let id = clients.prepare_vm(&mut tables, config, false).unwrap();
    let lower = clients.vm(id).unwrap().lower;
    let owner = tables.pages.len();
    // The VM's root and the dummy's two tables were the last made; the owner's own two reach none of them.
    let freed = tables.reclaim_unreachable(&[(tables.lower, 1), (tables.upper_l2, 2)]).unwrap();
    assert_eq!(freed, 3);
    assert_eq!(tables.free.len(), 3);
    assert!(!tables.owns_table(lower, 1));
    assert_eq!(tables.pages.len(), owner, "kept in the record, at level 0");
    let reused = tables.new_table(2).unwrap();
    assert!(tables.free.len() == 2 && tables.owns_table(reused, 2));
}
