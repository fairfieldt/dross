// SPDX-License-Identifier: GPL-2.0-or-later
use super::super::tests::{FakeBo, Ram, ledger_uat};
use super::*;
use alloc::vec;

const BASE: u64 = 0x1500000000;
struct Fixture {
    uat: Uat,
    tables: Tables<Ram>,
    bo: FakeBo,
    vm: VmId,
}
impl Fixture {
    fn new() -> Self {
        let mut uat = ledger_uat();
        let mut tables = Tables::new(Ram::new()).unwrap();
        for state in &mut uat.clients.vms {
            state.lower = tables.new_table(1).unwrap();
        }
        let vm = uat.clients.vms[0].id;
        let mut result = Self {
            uat,
            tables,
            bo: FakeBo::new(),
            vm,
        };
        result.sync();
        result
    }
    fn sync(&mut self) {
        self.uat.tables.pages = self.tables.pages.clone();
        self.uat.tables.lower = self.tables.lower;
        self.uat.tables.upper_l2 = self.tables.upper_l2;
        self.uat.tables.memory.blocks = self
            .tables
            .memory
            .pages
            .iter()
            .map(|page| page.block)
            .collect();
        self.uat.tables.memory.block_index = PhysicalIndex::default();
        for (index, block) in self.uat.tables.memory.blocks.iter().enumerate() {
            self.uat.tables.memory.block_index.reserve_one().unwrap();
            self.uat
                .tables
                .memory
                .block_index
                .insert_reserved(block.physical, index)
                .unwrap();
        }
    }
    fn backing(&mut self, bytes: u64) -> BackingId {
        let value = bo::Buffer::prepare(&mut self.bo, Handle(99), bytes).unwrap();
        self.uat.import_bo(value).unwrap()
    }
    fn desired(
        &self,
        backing: BackingId,
        offset: u64,
        address: u64,
        bytes: u64,
        access: GpuAccess,
        single_page: bool,
    ) -> DesiredBind {
        DesiredBind {
            backing,
            request: MapRequest {
                address,
                offset,
                bytes,
                access,
                single_page,
            },
        }
    }
    fn resolved(&self, desired: DesiredBind) -> Vec<PteRun> {
        let backing = self.uat.clients.backing(desired.backing).unwrap();
        runs_for(
            &backing.spans,
            backing.bytes,
            desired.request.address,
            desired.request.offset,
            desired.request.bytes,
            desired.request.single_page,
            desired.request.access.protection(),
            MemoryAttr::Shared,
        )
        .unwrap()
    }
    fn install(&mut self, desired: DesiredBind, mapping: MappingId) {
        let runs = self.resolved(desired);
        let lower = self.uat.clients.vm(self.vm).unwrap().lower;
        self.tables.map_runs(&runs, lower).unwrap();
        self.uat.clients.bindings.push(Binding {
            id: mapping,
            realm: Realm::Vm(self.vm),
            backing: desired.backing,
            runs,
            uncertain: false,
            reservation: None,
        });
        self.uat.clients.vm_mut(self.vm).unwrap().revision += 1;
        self.sync();
    }
    fn leaf(&self, address: u64) -> u64 {
        self.tables
            .lookup_with(
                GpuVa::new(address).unwrap(),
                self.uat.clients.vm(self.vm).unwrap().lower,
            )
            .unwrap()
    }
}

#[test]
fn whole_set_noop_is_pure_and_partial_unbind_preserves_the_original_mapping_id() {
    let mut f = Fixture::new();
    let a = f.backing(8 * PAGE);
    let original = f.desired(a, 0, BASE, 8 * PAGE, GpuAccess::ReadWrite, false);
    f.install(original, MappingId(77));
    let before: Vec<u64> = (0..8).map(|index| f.leaf(BASE + index * PAGE)).collect();
    let plan = f.uat.prepare_bind_set(f.vm, &[original]).unwrap();
    assert!(plan.is_unchanged());
    assert_eq!(plan.preserved().len(), 1);
    assert_eq!(
        plan.preserved()[0],
        PreservedBind {
            mapping: MappingId(77),
            address: BASE,
            bytes: 8 * PAGE
        }
    );
    f.uat.validate_bind_set(&plan).unwrap();
    f.uat.verify_bind_set(&plan).unwrap();
    let desired = [
        f.desired(a, 0, BASE, 2 * PAGE, GpuAccess::ReadWrite, false),
        f.desired(
            a,
            5 * PAGE,
            BASE + 5 * PAGE,
            3 * PAGE,
            GpuAccess::ReadWrite,
            false,
        ),
    ];
    let partial = f.uat.prepare_bind_set(f.vm, &desired).unwrap();
    assert_eq!(
        partial.removals(),
        &[BindRange {
            address: BASE + 2 * PAGE,
            bytes: 3 * PAGE
        }]
    );
    assert!(partial.additions().is_empty());
    assert_eq!(
        partial
            .preserved()
            .iter()
            .map(|kept| kept.mapping)
            .collect::<Vec<_>>(),
        [MappingId(77), MappingId(77)]
    );
    assert_eq!(
        before,
        (0..8)
            .map(|index| f.leaf(BASE + index * PAGE))
            .collect::<Vec<_>>()
    );
}

#[test]
fn replacement_slices_offsets_and_final_proof_checks_the_entire_target() {
    let mut f = Fixture::new();
    let a = f.backing(8 * PAGE);
    let b = f.backing(4 * PAGE);
    let original = f.desired(a, 0, BASE, 8 * PAGE, GpuAccess::ReadWrite, false);
    f.install(original, MappingId(77));
    let desired = [
        f.desired(a, 0, BASE, 2 * PAGE, GpuAccess::ReadWrite, false),
        f.desired(b, PAGE, BASE + 2 * PAGE, 3 * PAGE, GpuAccess::Read, false),
        f.desired(
            a,
            5 * PAGE,
            BASE + 5 * PAGE,
            3 * PAGE,
            GpuAccess::ReadWrite,
            false,
        ),
    ];
    let plan = f.uat.prepare_bind_set(f.vm, &desired).unwrap();
    f.uat.validate_bind_set(&plan).unwrap();
    assert_eq!(plan.additions(), &desired[1..2]);
    assert!(f.uat.verify_bind_set(&plan).is_err());
    let old = f.uat.clients.bindings[0].runs[0];
    let removed = clip(old, BASE + 2 * PAGE, BASE + 5 * PAGE).unwrap();
    let lower = f.uat.clients.vm(f.vm).unwrap().lower;
    f.tables.edit_runs(&[removed], lower, None).unwrap();
    f.uat.clients.bindings[0].runs = vec![
        clip(old, BASE, BASE + 2 * PAGE).unwrap(),
        clip(old, BASE + 5 * PAGE, BASE + 8 * PAGE).unwrap(),
    ];
    f.sync();
    assert!(f.uat.verify_bind_set(&plan).is_err());
    f.install(plan.additions()[0], MappingId(78));
    f.uat.verify_bind_set(&plan).unwrap();
    assert_eq!(f.uat.validate_bind_set(&plan), Err(Error::Busy));
    assert_eq!(f.uat.clients.bindings[0].id, MappingId(77));
    // An untracked nonzero leaf outside the desired set is never overlooked.
    let extra = PteRun {
        address: GpuVa::new(BASE + 10 * PAGE).unwrap(),
        ..old
    };
    f.tables
        .map_runs(
            &[PteRun {
                bytes: PAGE,
                ..extra
            }],
            lower,
        )
        .unwrap();
    f.sync();
    assert_eq!(f.uat.verify_bind_set(&plan), Err(Error::AccessDenied));
}

#[test]
fn a_bad_later_bind_or_overlap_fails_before_any_write_or_ticket_admission() {
    let mut f = Fixture::new();
    let a = f.backing(8 * PAGE);
    let original = f.desired(a, 0, BASE, 8 * PAGE, GpuAccess::ReadWrite, false);
    f.install(original, MappingId(77));
    let revision = f.uat.clients.vm(f.vm).unwrap().revision;
    let before: Vec<u64> = (0..8).map(|index| f.leaf(BASE + index * PAGE)).collect();
    let good = f.desired(a, 0, BASE, PAGE, GpuAccess::Read, false);
    let bad = f.desired(a, 8 * PAGE, BASE + 10 * PAGE, PAGE, GpuAccess::Read, false);
    assert!(f.uat.prepare_bind_set(f.vm, &[good, bad]).is_err());
    assert!(f.uat.prepare_bind_set(f.vm, &[good, original]).is_err());
    let reserved = f.desired(a, 0, 0x3000000000, PAGE, GpuAccess::ReadWrite, false);
    assert!(f.uat.prepare_bind_set(f.vm, &[reserved]).is_err());
    assert_eq!(revision, f.uat.clients.vm(f.vm).unwrap().revision);
    assert_eq!(f.uat.clients.vm(f.vm).unwrap().unmap, None);
    assert_eq!(
        before,
        (0..8)
            .map(|index| f.leaf(BASE + index * PAGE))
            .collect::<Vec<_>>()
    );
}

#[test]
fn commit_preflight_refuses_active_uses_stale_revisions_and_changed_actual_leaves() {
    let mut f = Fixture::new();
    let a = f.backing(2 * PAGE);
    let original = f.desired(a, 0, BASE, 2 * PAGE, GpuAccess::ReadWrite, false);
    f.install(original, MappingId(77));
    let plan = f.uat.prepare_bind_set(f.vm, &[original]).unwrap();
    let lease = f.uat.begin_use(f.vm).unwrap();
    assert_eq!(f.uat.validate_bind_set(&plan), Err(Error::ShouldWait));
    f.uat.owner_complete_use(lease).unwrap();
    f.uat.validate_bind_set(&plan).unwrap();
    f.uat.clients.vm_mut(f.vm).unwrap().revision += 1;
    assert_eq!(f.uat.validate_bind_set(&plan), Err(Error::Busy));
    f.uat.clients.vm_mut(f.vm).unwrap().revision -= 1;
    let lower = f.uat.clients.vm(f.vm).unwrap().lower;
    let (table, index) = f
        .tables
        .leaf_location(GpuVa::new(BASE).unwrap(), lower)
        .unwrap();
    let before = f.tables.memory.read64(table, index as u64 * 8).unwrap();
    f.tables
        .memory
        .write64(table, index as u64 * 8, before ^ (1 << 7))
        .unwrap();
    assert_eq!(f.uat.validate_bind_set(&plan), Err(Error::AccessDenied));
    assert_eq!(f.leaf(BASE), before ^ (1 << 7));
}

#[test]
fn repeated_page_changes_retain_only_the_actual_equal_page_and_constant_offsets() {
    let mut f = Fixture::new();
    let a = f.backing(8 * PAGE);
    let original = f.desired(a, 0, BASE, 8 * PAGE, GpuAccess::ReadWrite, false);
    f.install(original, MappingId(77));
    let desired = f.desired(a, 3 * PAGE, BASE, 8 * PAGE, GpuAccess::ReadWrite, true);
    let plan = f.uat.prepare_bind_set(f.vm, &[desired]).unwrap();
    assert_eq!(
        plan.preserved(),
        &[PreservedBind {
            mapping: MappingId(77),
            address: BASE + 3 * PAGE,
            bytes: PAGE
        }]
    );
    assert_eq!(
        plan.removals(),
        &[
            BindRange {
                address: BASE,
                bytes: 3 * PAGE
            },
            BindRange {
                address: BASE + 4 * PAGE,
                bytes: 4 * PAGE
            }
        ]
    );
    assert_eq!(plan.additions().len(), 2);
    for added in plan.additions() {
        assert_eq!(added.request.offset, 3 * PAGE);
        assert!(added.request.single_page);
    }
    let empty = f.uat.prepare_bind_set(f.vm, &[]).unwrap();
    assert_eq!(
        empty.removals(),
        &[BindRange {
            address: BASE,
            bytes: 8 * PAGE
        }]
    );
    assert!(empty.additions().is_empty());
}

#[test]
fn interval_diff_matches_exhaustive_page_identity_for_repeats_offsets_and_permissions() {
    for old_repeat in [false, true] {
        for new_repeat in [false, true] {
            for old_offset in 0..4 {
                for new_offset in 0..4 {
                    for new_access in [GpuAccess::Read, GpuAccess::ReadWrite] {
                        let old_run = PteRun {
                            address: GpuVa::new(BASE).unwrap(),
                            physical: 0xb00000000 + old_offset * PAGE,
                            bytes: 8 * PAGE,
                            repeat: old_repeat,
                            protection: Protection::GpuReadWrite,
                            attr: MemoryAttr::Shared,
                        };
                        let new_run = PteRun {
                            physical: 0xb00000000 + new_offset * PAGE,
                            repeat: new_repeat,
                            protection: new_access.protection(),
                            ..old_run
                        };
                        let old = Current {
                            row: 0,
                            mapping: MappingId(11),
                            backing: BackingId(1),
                            runs: vec![old_run],
                        };
                        let desired = DesiredBind {
                            backing: BackingId(1),
                            request: MapRequest {
                                address: BASE,
                                offset: new_offset * PAGE,
                                bytes: 8 * PAGE,
                                access: new_access,
                                single_page: new_repeat,
                            },
                        };
                        let new = Wanted {
                            bind: desired,
                            backing_row: 0,
                            runs: vec![new_run],
                        };
                        let (kept, removed, added) = plan_diff(&[old], &[new]).unwrap();
                        for index in 0..8 {
                            let at = BASE + index * PAGE;
                            let expected = old_run.physical_at(index * PAGE)
                                == new_run.physical_at(index * PAGE)
                                && new_access == GpuAccess::ReadWrite;
                            assert_eq!(
                                kept.iter()
                                    .any(|range| at >= range.address
                                        && at < range.address + range.bytes),
                                expected
                            );
                            assert_eq!(
                                removed
                                    .iter()
                                    .any(|range| at >= range.address
                                        && at < range.address + range.bytes),
                                !expected
                            );
                            assert_eq!(
                                added.iter().any(|bind| at >= bind.request.address
                                    && at < bind.request.address + bind.request.bytes),
                                !expected
                            );
                            for bind in added.iter().filter(|bind| {
                                at >= bind.request.address
                                    && at < bind.request.address + bind.request.bytes
                            }) {
                                let physical = 0xb00000000
                                    + bind.request.offset
                                    + if bind.request.single_page {
                                        0
                                    } else {
                                        at - bind.request.address
                                    };
                                assert_eq!(physical, new_run.physical_at(index * PAGE));
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn revision_exhaustion_refuses_new_mapping_and_unmap_admission_without_writes() {
    let mut f = Fixture::new();
    let a = f.backing(2 * PAGE);
    let original = f.desired(a, 0, BASE, PAGE, GpuAccess::ReadWrite, false);
    f.install(original, MappingId(77));
    f.uat.clients.vm_mut(f.vm).unwrap().revision = u64::MAX;
    let next = f.desired(a, PAGE, BASE + 2 * PAGE, PAGE, GpuAccess::ReadWrite, false);
    let before = f.leaf(BASE);
    assert_eq!(f.uat.map_bo(f.vm, a, next.request), Err(Error::NoResources));
    assert_eq!(f.uat.begin_unmap(f.vm, BASE, PAGE), Err(Error::NoResources));
    assert_eq!(f.uat.clients.vm(f.vm).unwrap().unmap, None);
    assert_eq!(f.leaf(BASE), before);
    assert_eq!(f.leaf(BASE + 2 * PAGE), 0);
}

/// What one bind change costs against a VM the size of Quake's on hallow (about 1,100 bindings), stage by stage.
/// A measurement, printed (`--nocapture`); it asserts only that the plan is right.
#[test]
fn a_bind_change_against_eleven_hundred_bindings() {
    extern crate std;
    use std::time::Instant;
    const BINDINGS: u64 = 1100;
    const PAGES: u64 = 16;
    let mut f = Fixture::new();
    let mut desired = Vec::new();
    for n in 0..BINDINGS {
        let backing = f.backing(PAGES * PAGE);
        let bind = f.desired(
            backing,
            0,
            BASE + n * PAGES * PAGE,
            PAGES * PAGE,
            GpuAccess::ReadWrite,
            false,
        );
        f.install(bind, MappingId(1000 + n));
        desired.push(bind);
    }
    // Free one buffer: the desired set without it.
    let mut fewer = desired.clone();
    fewer.remove(BINDINGS as usize / 2);
    let started = Instant::now();
    let plan = f.uat.prepare_bind_set(f.vm, &fewer).unwrap();
    let prepare = started.elapsed();
    let started = Instant::now();
    f.uat.validate_bind_set(&plan).unwrap();
    let validate = started.elapsed();
    assert_eq!(plan.removals().len(), 1);
    // The final proof as it runs after a change that left the set as wanted.
    let same = f.uat.prepare_bind_set(f.vm, &desired).unwrap();
    let started = Instant::now();
    f.uat.verify_bind_set(&same).unwrap();
    let verify = started.elapsed();
    std::println!(
        "bind change against {BINDINGS} bindings of {PAGES} pages: prepare {prepare:?}, validate {validate:?}, verify {verify:?}"
    );
    let lower = f.uat.clients.vm(f.vm).unwrap().lower;
    let started = Instant::now();
    f.uat.tables.verify_runs(&same.current_runs, lower).unwrap();
    let walk = started.elapsed();
    let started = Instant::now();
    f.uat
        .verify_application_leaves(f.vm, &same.current_runs)
        .unwrap();
    let leaves = started.elapsed();
    std::println!("  of which: PTE walk of every run {walk:?}; whole leaf proof {leaves:?}");
}
