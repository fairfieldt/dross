// SPDX-License-Identifier: GPL-2.0-or-later
// Included in client::tests so the real lifetime fixtures remain available.
mod index_tests {
    use super::*;
    use core::cell::Cell;

    #[test]
    fn nonmonotonic_keys_preserve_stable_custody_indices_and_exact_membership() {
        let mut index = PhysicalIndex::default();
        for (row, physical) in [0x90000, 0x10000, 0x70000, 0x30000].into_iter().enumerate() {
            index.reserve_one().unwrap();
            index.insert_reserved(physical, row).unwrap();
        }
        assert_eq!(
            index.entries,
            [(0x10000, 1), (0x30000, 3), (0x70000, 2), (0x90000, 0)]
        );
        for (row, physical) in [0x90000, 0x10000, 0x70000, 0x30000].into_iter().enumerate() {
            assert_eq!(index.lookup(physical), Some(row));
            assert_eq!(index.lookup(physical + 1), None);
        }
        for physical in [0, 0x20000, u64::MAX] {
            assert_eq!(index.lookup(physical), None);
        }
        let before = index.entries.clone();
        assert_eq!(index.insert_reserved(0x10000, 99), Err(Error::InvalidArgs));
        assert_eq!(index.entries, before);
    }

    #[test]
    fn inserting_without_reserved_capacity_cannot_allocate_or_publish() {
        let mut index = PhysicalIndex::default();
        assert_eq!(index.insert_reserved(1, 0), Err(Error::NoMemory));
        assert!(index.entries.is_empty());
        index.reserve_one().unwrap();
        let capacity = index.entries.capacity();
        for row in 0..capacity {
            index.insert_reserved(row as u64 + 1, row).unwrap();
        }
        assert_eq!(index.insert_reserved(u64::MAX, 100), Err(Error::NoMemory));
        assert_eq!(index.entries.capacity(), capacity);
        assert_eq!(index.lookup(u64::MAX), None);
    }

    #[test]
    fn actual_block_lookup_preserves_boundaries_overflow_and_unmapped_refusal() {
        let mut memory = NativeMemory {
            resource: Handle(1),
            blocks: Vec::new(),
            block_index: PhysicalIndex::default(),
            source_views: Vec::new(),
            line: 64,
            window: CPU_WINDOW,
        };
        for (row, physical) in [0x90000, 0x10000].into_iter().enumerate() {
            memory.blocks.push(Block {
                memory: Handle(row as u32 + 1),
                cpu: 0x1000,
                physical,
                bytes: PAGE,
            });
            memory.block_index.reserve_one().unwrap();
            memory.block_index.insert_reserved(physical, row).unwrap();
        }
        assert_eq!(
            memory.block(0x90000, PAGE - 8, 8).unwrap().physical,
            0x90000
        );
        assert!(memory.block(0x90000, PAGE, 0).is_ok());
        assert_eq!(memory.block(0x90000, PAGE, 1), Err(Error::OutOfRange));
        assert_eq!(memory.block(0x90000, u64::MAX, 8), Err(Error::OutOfRange));
        assert_eq!(memory.block(0x90001, 0, 1), Err(Error::AccessDenied));
        memory.blocks[0].cpu = 0;
        assert_eq!(memory.block(0x90000, 0, 8), Err(Error::OutOfRange));
        memory.block_index.entries[0].1 = 0; // Wrong physical→row can never alias.
        assert_eq!(memory.block(0x10000, 0, 8), Err(Error::AccessDenied));
    }

    #[test]
    fn binary_membership_keeps_exact_table_levels_and_unknown_descriptor_refusal() {
        let mut tables = Tables::new(Ram::new()).unwrap();
        let lower = tables.lower;
        let child = tables.ensure_child(lower, 0, 2).unwrap();
        assert!(tables.owns_table(lower, 1));
        assert!(!tables.owns_table(lower, 2));
        assert!(tables.owns_table(child, 2));
        assert_eq!(tables.child(lower, 0, 3), Err(Error::AccessDenied));
        tables.memory.write64(lower, 0, 0xf00000003).unwrap();
        assert_eq!(tables.child(lower, 0, 2), Err(Error::AccessDenied));
        assert!(
            tables
                .pages
                .windows(2)
                .all(|pair| pair[0].physical < pair[1].physical)
        );
    }

    #[test]
    fn vm_row_reuse_and_backing_release_never_erase_retained_table_membership() {
        let mut uat = ledger_uat();
        let mut tables = Tables::new(Ram::new()).unwrap();
        let config = VmConfig::new(0x3000000000, 0x3020000000).unwrap();
        let old = uat.clients.prepare_vm(&mut tables, config, false).unwrap();
        let old_root = uat.clients.vm(old).unwrap().lower;
        // Prepared/unpublished VM: no device could have referenced its root.
        uat.clients.va.retire_vm(old).unwrap();
        uat.clients.vm_mut(old).unwrap().phase = VmPhase::Retired;
        let next = uat.clients.prepare_vm(&mut tables, config, false).unwrap();
        assert_eq!(old.slot(), next.slot());
        assert_ne!(old.generation(), next.generation());
        assert!(uat.clients.vm(old).is_err());
        assert!(tables.owns_table(old_root, 1));
        assert!(tables.owns_table(uat.clients.vm(next).unwrap().lower, 1));
        uat.tables.pages = tables.pages.clone();
        uat.tables.memory.blocks = tables.memory.pages.iter().map(|page| page.block).collect();
        for (row, block) in uat.tables.memory.blocks.iter().enumerate() {
            uat.tables.memory.block_index.reserve_one().unwrap();
            uat.tables
                .memory
                .block_index
                .insert_reserved(block.physical, row)
                .unwrap();
        }
        let retained = uat.tables.memory.block_index.entries.clone();
        assert_eq!(
            uat.tables.memory.block(old_root, 0, PAGE).unwrap().physical,
            old_root
        );
        let mut bo = FakeBo::new();
        let value = bo::Buffer::prepare(&mut bo, Handle(99), PAGE).unwrap();
        let backing = uat.import_bo(value).unwrap();
        uat.release_backing_with(&mut bo, backing).unwrap();
        uat.release_backing_with(&mut bo, backing).unwrap();
        assert_eq!(uat.tables.memory.block_index.entries, retained);
        assert!(uat.tables.owns_table(old_root, 1));
    }

    #[test]
    fn nonmonotonic_table_allocations_and_duplicate_failure_preserve_sorted_ownership() {
        let mut tables = Tables::new(Ram::new()).unwrap();
        for (physical, level) in [(0x800000000, 3), (0xb00000000, 2), (0x700000000, 1)] {
            tables.memory.next = physical;
            assert_eq!(tables.new_table(level), Ok(physical));
            assert!(tables.owns_table(physical, level));
            assert!(!tables.owns_table(physical, if level == 1 { 2 } else { 1 }));
        }
        let custody_before = tables.memory.pages.len();
        let ownership_before = tables.pages.len();
        tables.memory.next = 0x800000000;
        assert_eq!(tables.new_table(3), Err(Error::InvalidArgs));
        assert_eq!(tables.memory.pages.len(), custody_before + 1);
        assert_eq!(tables.pages.len(), ownership_before);
        assert!(
            tables
                .pages
                .windows(2)
                .all(|pair| pair[0].physical < pair[1].physical)
        );
        assert!(tables.owns_table(0x800000000, 3));
    }

    #[test]
    fn thousands_of_retained_blocks_resolve_all_zero_check_words_logarithmically() {
        let mut index = PhysicalIndex::default();
        for row in 0..4096usize {
            // A permutation prevents dependence on monotonic physical returns.
            let physical = ((row * 2053) % 4096) as u64 * PAGE + (1 << 32);
            index.reserve_one().unwrap();
            index.insert_reserved(physical, row).unwrap();
        }
        let physical = ((4095 * 2053) % 4096) as u64 * PAGE + (1 << 32);
        let comparisons = Cell::new(0usize);
        for _ in 0..2048 {
            let position = physical_position(&index.entries, physical, |entry| {
                comparisons.set(comparisons.get() + 1);
                entry.0
            })
            .unwrap();
            assert_eq!(index.entries[position].1, 4095);
        }
        assert!(comparisons.get() <= 2048 * 14);
        std::println!(
            "INDEX_SCALING retained=4096 words=2048 old_comparisons={} new_comparisons={}",
            4096 * 2048,
            comparisons.get()
        );
    }
}
