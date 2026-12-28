//! Host checks for the q800 reusable supervisor alias page tables.
//! `arch/m68k/alias.rs` is included by path with mock table memory and an injectable allocator.
#![allow(dead_code)]

#[path = "../../../src/arch/m68k/alias.rs"]
pub mod alias;

#[cfg(test)]
mod tests {
    use super::alias::{self, Memory, ENTRIES, PAGE, USER_ALIAS_BASE};
    use dross_abi::Error;
    use std::{cell::RefCell, collections::HashMap, rc::Rc};

    const ROOT: u32 = 2;
    const ADDRESS: u32 = 0xffff_f000;
    const USER_ROOT: u64 = 0x0010_0000;
    const KERNEL_ROOT: u64 = 0x0020_0000;
    const LEAF: u32 = 0x41; // resident, cache-inhibited

    struct Mock {
        tables: HashMap<u64, [u32; ENTRIES]>,
        next: u64,
        fail_after: Option<usize>,
        alloc_calls: usize,
        free_calls: usize,
        global_flushes: usize,
        page_flushes: Vec<u64>,
        /// A tiny model of supervisor/user ATC entries: (supervisor, page-aligned VA).
        atc: Vec<(bool, u64)>,
        events: Rc<RefCell<Vec<String>>>,
    }

    impl Mock {
        fn new() -> Self {
            let mut tables = HashMap::new();
            tables.insert(USER_ROOT, [0; ENTRIES]);
            tables.insert(KERNEL_ROOT, [0; ENTRIES]);
            Self {
                tables,
                next: 0x1000_0000,
                fail_after: None,
                alloc_calls: 0,
                free_calls: 0,
                global_flushes: 0,
                page_flushes: Vec::new(),
                atc: Vec::new(),
                events: Rc::new(RefCell::new(Vec::new())),
            }
        }

        fn fresh(&mut self) -> u64 {
            let table = self.next;
            self.next += PAGE;
            table
        }

        fn add_table(&mut self, phys: u64) {
            assert!(self.tables.insert(phys, [0; ENTRIES]).is_none(), "duplicate table {phys:#x}");
        }

        fn ensure_user_table(&mut self, parent: u64, slot: usize) -> u64 {
            let entry = self.tables[&parent][slot];
            if entry & 3 != 0 && entry & ROOT != 0 {
                return u64::from(entry & ADDRESS);
            }
            assert_eq!(entry, 0, "unexpected user table entry");
            let table = self.fresh();
            self.add_table(table);
            self.tables.get_mut(&parent).unwrap()[slot] = table as u32 | ROOT;
            table
        }

        fn install_user_leaf(&mut self, root: u64, va: u64, leaf: u32) {
            let l2 = self.ensure_user_table(root, ((va >> 25) & 0x7f) as usize);
            let l1 = self.ensure_user_table(l2, ((va >> 18) & 0x7f) as usize);
            self.tables.get_mut(&l1).unwrap()[((va >> 12) & 0x3f) as usize] = leaf;
        }

        fn unmap_user_leaf(&mut self, root: u64, va: u64) {
            let root_entry = self.tables[&root][((va >> 25) & 0x7f) as usize];
            let l2 = u64::from(root_entry & ADDRESS);
            let p = self.tables[&l2][((va >> 18) & 0x7f) as usize];
            let l1 = u64::from(p & ADDRESS);
            self.tables.get_mut(&l1).unwrap()[((va >> 12) & 0x3f) as usize] = 0;
        }

        fn user_leaf(&self, root: u64, va: u64) -> u32 {
            let root_entry = self.tables[&root][((va >> 25) & 0x7f) as usize];
            let l2 = u64::from(root_entry & ADDRESS);
            let p = self.tables[&l2][((va >> 18) & 0x7f) as usize];
            let l1 = u64::from(p & ADDRESS);
            self.tables[&l1][((va >> 12) & 0x3f) as usize]
        }

        fn alias_tables(&self) -> Option<(u64, u64)> {
            let root = self.tables[&KERNEL_ROOT][((USER_ALIAS_BASE >> 25) & 0x7f) as usize];
            if root == 0 {
                return None;
            }
            let l2 = u64::from(root & ADDRESS);
            let pointer = self.tables[&l2][((USER_ALIAS_BASE >> 18) & 0x7f) as usize];
            if pointer == 0 {
                return None;
            }
            let l1 = u64::from(pointer & ADDRESS);
            Some((l2, l1))
        }

        fn alias_leaf(&self, va: u64) -> u32 {
            let (_, l1) = self.alias_tables().expect("alias table");
            self.tables[&l1][((va >> 12) & 0x3f) as usize]
        }

        fn alias_leaf_at_offset(&self, offset: u64) -> u32 {
            self.alias_leaf(USER_ALIAS_BASE + offset)
        }

        fn user_table_ids(&self) -> Vec<u64> {
            let mut ids = vec![USER_ROOT];
            for (&phys, table) in &self.tables {
                if phys == USER_ROOT || phys == KERNEL_ROOT {
                    continue;
                }
                // A user table is any frame reachable from USER_ROOT.
                if self.reachable(USER_ROOT, phys, table) {
                    ids.push(phys);
                }
            }
            ids.sort_unstable();
            ids
        }

        fn reachable(&self, root: u64, phys: u64, _table: &[u32; ENTRIES]) -> bool {
            for (idx, entry) in self.tables[&root].iter().enumerate() {
                if idx >= 128 {
                    break;
                }
                if *entry & 3 != 0 && *entry & ROOT != 0 {
                    let child = u64::from(*entry & ADDRESS);
                    if child == phys {
                        return true;
                    }
                    for &leaf_entry in self.tables.get(&child).into_iter().flatten() {
                        if leaf_entry & 3 != 0 && leaf_entry & ROOT != 0 {
                            if u64::from(leaf_entry & ADDRESS) == phys {
                                return true;
                            }
                        }
                    }
                }
            }
            false
        }
    }

    impl Memory for Mock {
        fn table(&mut self, phys: u64) -> &mut [u32; ENTRIES] {
            self.tables.get_mut(&phys).unwrap_or_else(|| panic!("missing table {phys:#x}"))
        }

        fn alloc_zeroed(&mut self) -> Result<u64, Error> {
            if let Some(left) = self.fail_after {
                if left == 0 {
                    return Err(Error::NoMemory);
                }
                self.fail_after = Some(left - 1);
            }
            let phys = self.fresh();
            self.add_table(phys);
            self.alloc_calls += 1;
            self.events.borrow_mut().push(format!("alloc:{phys:#x}"));
            Ok(phys)
        }

        fn free(&mut self, phys: u64) {
            assert!(self.tables.remove(&phys).is_some(), "double or foreign free {phys:#x}");
            self.free_calls += 1;
            self.events.borrow_mut().push(format!("free:{phys:#x}"));
        }

        fn flush_supervisor_page(&mut self, va: u64) {
            assert_eq!(va & (PAGE - 1), 0, "page flush must be page aligned");
            assert!((USER_ALIAS_BASE..alias::USER_ALIAS_END).contains(&va), "flush outside alias window: {va:#x}");
            self.page_flushes.push(va);
            // 68040 PFLUSH (An) with DFC=5 removes only supervisor entries at this page.
            self.atc.retain(|&(supervisor, entry)| !(supervisor && entry == va));
            self.events.borrow_mut().push(format!("pflush:{va:#x}"));
        }

        fn flush_all(&mut self) {
            self.global_flushes += 1;
            self.atc.clear();
            self.events.borrow_mut().push("pflusha".into());
        }
    }

    fn leaf(phys: u64) -> u32 {
        (phys as u32) | LEAF
    }

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn maps_validated_pages_relative_to_alias_base_and_clears_leaves() {
        let _serial = serial();
        let mut mock = Mock::new();
        let va = 0x0040_0ffc;
        let first = va & !(PAGE - 1);
        mock.install_user_leaf(USER_ROOT, first, leaf(0x0011_0000));
        mock.install_user_leaf(USER_ROOT, first + PAGE, leaf(0x0012_0000));

        let result = alias::with_alias(&mut mock, KERNEL_ROOT, USER_ROOT, first, va, 8, |p| p as usize).unwrap();
        assert_eq!(result, (USER_ALIAS_BASE + (va - first)) as usize);
        assert!(mock.alias_tables().is_some());
        assert_eq!(mock.alias_leaf(USER_ALIAS_BASE), 0);
        assert_eq!(mock.alias_leaf(USER_ALIAS_BASE + PAGE), 0);
        assert_eq!(mock.user_leaf(USER_ROOT, first), leaf(0x0011_0000));
        assert_eq!(mock.user_leaf(USER_ROOT, first + PAGE), leaf(0x0012_0000));
        assert_eq!((mock.alloc_calls, mock.free_calls, mock.global_flushes), (2, 0, 0));
        assert_eq!(mock.page_flushes, [USER_ALIAS_BASE, USER_ALIAS_BASE + PAGE, USER_ALIAS_BASE, USER_ALIAS_BASE + PAGE]);

        // The mapping itself covers exactly the validated pages and keeps the byte offset.
        alias::map(&mut mock, KERNEL_ROOT, USER_ROOT, first, first + 2 * PAGE, USER_ALIAS_BASE).unwrap();
        assert_eq!(mock.alias_leaf_at_offset(0), leaf(0x0011_0000));
        assert_eq!(mock.alias_leaf_at_offset(PAGE), leaf(0x0012_0000));
        alias::clear(&mut mock, KERNEL_ROOT, USER_ALIAS_BASE, 2 * PAGE);
        assert_eq!(mock.alias_leaf_at_offset(0), 0);
        assert_eq!(mock.alias_leaf_at_offset(PAGE), 0);
        assert_eq!((mock.alloc_calls, mock.free_calls, mock.global_flushes), (2, 0, 0));
        assert_eq!(mock.page_flushes.len(), 8, "with_alias and the manual map/clear each flush both alias pages");
    }

    #[test]
    fn reuses_alias_tables_for_other_user_addresses() {
        let _serial = serial();
        let mut mock = Mock::new();
        mock.install_user_leaf(USER_ROOT, 0x0040_0000, leaf(0x0011_0000));
        mock.install_user_leaf(USER_ROOT, 0x0400_0000, leaf(0x0012_0000));

        let _ = alias::with_alias(&mut mock, KERNEL_ROOT, USER_ROOT, 0x0040_0000, 0x0040_0000, 64, |p| p as usize).unwrap();
        assert_eq!(mock.alloc_calls, 2);
        let _ = alias::with_alias(&mut mock, KERNEL_ROOT, USER_ROOT, 0x0400_0000, 0x0400_0000, 64, |p| p as usize).unwrap();
        assert_eq!(mock.alloc_calls, 2, "alias tables are reused across user addresses");
        assert_eq!(mock.page_flushes, [USER_ALIAS_BASE, USER_ALIAS_BASE, USER_ALIAS_BASE, USER_ALIAS_BASE]);
        assert_eq!(mock.global_flushes, 0);
        assert_eq!(mock.alias_leaf_at_offset(0), 0);
    }

    #[test]
    fn invalid_or_missing_page_is_rejected_before_alias_changes() {
        let _serial = serial();
        let mut mock = Mock::new();
        let va = 0x0040_0ffe;
        let first = va & !(PAGE - 1);
        mock.install_user_leaf(USER_ROOT, first, leaf(0x0011_0000));
        let error = alias::with_alias(&mut mock, KERNEL_ROOT, USER_ROOT, first, va, 4, |_| ()).unwrap_err();
        assert_eq!(error, Error::InvalidArgs);
        assert_eq!((mock.alloc_calls, mock.page_flushes.len(), mock.global_flushes), (0, 0, 0));
        assert!(mock.alias_tables().is_none());
        assert_eq!(mock.user_leaf(USER_ROOT, first), leaf(0x0011_0000));

        let error = alias::map(&mut mock, KERNEL_ROOT, USER_ROOT, first, first + 2 * PAGE, USER_ALIAS_BASE).unwrap_err();
        assert_eq!(error, Error::InvalidArgs);
        assert!(mock.alias_tables().is_none());
    }

    #[test]
    fn unmap_and_remap_never_reuse_a_stale_alias_leaf() {
        let _serial = serial();
        let mut mock = Mock::new();
        let va = 0x0040_0000;
        mock.install_user_leaf(USER_ROOT, va, leaf(0x0011_0000));
        alias::map(&mut mock, KERNEL_ROOT, USER_ROOT, va, va + PAGE, USER_ALIAS_BASE).unwrap();
        assert_eq!(mock.alias_leaf_at_offset(0), leaf(0x0011_0000));
        alias::clear(&mut mock, KERNEL_ROOT, USER_ALIAS_BASE, PAGE);
        assert_eq!(mock.alias_leaf_at_offset(0), 0);

        mock.unmap_user_leaf(USER_ROOT, va);
        mock.install_user_leaf(USER_ROOT, va, leaf(0x0013_0000));
        alias::map(&mut mock, KERNEL_ROOT, USER_ROOT, va, va + PAGE, USER_ALIAS_BASE).unwrap();
        assert_eq!(mock.alias_leaf_at_offset(0), leaf(0x0013_0000));
        alias::clear(&mut mock, KERNEL_ROOT, USER_ALIAS_BASE, PAGE);
        assert_eq!(mock.alias_leaf_at_offset(0), 0);
        assert_eq!(mock.user_leaf(USER_ROOT, va), leaf(0x0013_0000));
    }

    #[test]
    fn two_user_roots_are_isolated_and_reset_keeps_user_tables() {
        let _serial = serial();
        let mut mock = Mock::new();
        const OTHER_ROOT: u64 = 0x0030_0000;
        mock.add_table(OTHER_ROOT);
        let va = 0x0040_0000;
        mock.install_user_leaf(USER_ROOT, va, leaf(0x0011_0000));
        mock.install_user_leaf(OTHER_ROOT, va, leaf(0x0014_0000));

        alias::map(&mut mock, KERNEL_ROOT, USER_ROOT, va, va + PAGE, USER_ALIAS_BASE).unwrap();
        assert_eq!(mock.alias_leaf_at_offset(0), leaf(0x0011_0000));
        let (alias_l2, alias_l1) = mock.alias_tables().unwrap();
        let root_entry = mock.tables[&USER_ROOT][((va >> 25) & 0x7f) as usize];
        let user_l2 = u64::from(root_entry & ADDRESS);
        let pointer = mock.tables[&user_l2][((va >> 18) & 0x7f) as usize];
        let user_l1 = u64::from(pointer & ADDRESS);
        assert_ne!(alias_l2, user_l2);
        assert_ne!(alias_l1, user_l1);
        alias::clear(&mut mock, KERNEL_ROOT, USER_ALIAS_BASE, PAGE);

        alias::map(&mut mock, KERNEL_ROOT, OTHER_ROOT, va, va + PAGE, USER_ALIAS_BASE).unwrap();
        assert_eq!(mock.alias_leaf_at_offset(0), leaf(0x0014_0000));
        alias::clear(&mut mock, KERNEL_ROOT, USER_ALIAS_BASE, PAGE);
        assert_eq!(mock.user_leaf(USER_ROOT, va), leaf(0x0011_0000));
        assert_eq!(mock.user_leaf(OTHER_ROOT, va), leaf(0x0014_0000));

        assert_eq!(mock.page_flushes, [USER_ALIAS_BASE; 4]);
        assert_eq!(mock.global_flushes, 0);
        let user_tables = mock.user_table_ids();
        alias::reset(&mut mock, KERNEL_ROOT);
        assert!(mock.alias_tables().is_none());
        assert_eq!(mock.global_flushes, 1, "rollback uses the global flush before freeing tables");
        assert_eq!(mock.free_calls, 2, "both alias-owned tables are freed");
        for id in user_tables {
            assert!(mock.tables.contains_key(&id), "user table {id:#x} was preserved");
        }
        assert_eq!(mock.user_leaf(USER_ROOT, va), leaf(0x0011_0000));
        assert_eq!(mock.user_leaf(OTHER_ROOT, va), leaf(0x0014_0000));
    }

    #[test]
    fn allocation_failure_rolls_back_cold_and_warm_alias_tables() {
        let _serial = serial();
        for fail_after in [0usize, 1] {
            let mut mock = Mock::new();
            mock.install_user_leaf(USER_ROOT, 0x0040_0000, leaf(0x0011_0000));
            mock.fail_after = Some(fail_after);
            let error = alias::map(&mut mock, KERNEL_ROOT, USER_ROOT, 0x0040_0000, 0x0040_1000, USER_ALIAS_BASE)
                .unwrap_err();
            assert_eq!(error, Error::NoMemory);
            assert!(mock.alias_tables().is_none());
            assert_eq!(mock.free_calls, mock.alloc_calls);
            assert_eq!(mock.global_flushes, usize::from(fail_after == 1),
                       "rollback flushes globally only if a partial alias table existed");
            assert!(mock.page_flushes.is_empty(), "a failed mapping does not page-flush");
            assert_eq!(mock.tables.len(), 1 + 3, "only user root/l2/l1 remain");
            mock.fail_after = None;
            alias::map(&mut mock, KERNEL_ROOT, USER_ROOT, 0x0040_0000, 0x0040_1000, USER_ALIAS_BASE).unwrap();
            assert_eq!(mock.alias_leaf_at_offset(0), leaf(0x0011_0000));
            alias::clear(&mut mock, KERNEL_ROOT, USER_ALIAS_BASE, PAGE);
            assert_eq!(mock.page_flushes, [USER_ALIAS_BASE, USER_ALIAS_BASE]);
        }

        let mut mock = Mock::new();
        mock.install_user_leaf(USER_ROOT, 0x0040_0000, leaf(0x0011_0000));
        alias::map(&mut mock, KERNEL_ROOT, USER_ROOT, 0x0040_0000, 0x0040_1000, USER_ALIAS_BASE).unwrap();
        alias::clear(&mut mock, KERNEL_ROOT, USER_ALIAS_BASE, PAGE);
        assert!(mock.alias_tables().is_some(), "warm cache");
        for page in 1..=64u64 {
            mock.install_user_leaf(USER_ROOT, 0x0040_0000 + page * PAGE, leaf(0x0011_0000 + page * PAGE));
        }
        let before = mock.tables.len();
        mock.fail_after = Some(0);
        let error = alias::map(
            &mut mock,
            KERNEL_ROOT,
            USER_ROOT,
            0x0040_0000,
            0x0040_0000 + 65 * PAGE,
            USER_ALIAS_BASE,
        )
        .unwrap_err();
        assert_eq!(error, Error::NoMemory);
        assert!(mock.alias_tables().is_none(), "failed mapping removes warm tables too");
        assert_eq!(mock.global_flushes, 1);
        assert_eq!(mock.page_flushes, [USER_ALIAS_BASE, USER_ALIAS_BASE],
                   "only the earlier successful call page-flushed; rollback is global");
        assert_eq!(mock.free_calls, 2);
        assert_eq!(mock.tables.len(), before - 2, "only user and kernel root tables remain");
    }

    #[test]
    fn nested_or_interrupt_reentry_is_busy_and_lock_is_released() {
        let _serial = serial();
        let mut first = Mock::new();
        first.install_user_leaf(USER_ROOT, 0x0040_0000, leaf(0x0011_0000));
        let mut second = Mock::new();
        second.install_user_leaf(USER_ROOT, 0x0040_0000, leaf(0x0012_0000));
        let events = first.events.clone();
        let mut second_error = None;
        let result = alias::with_alias(&mut first, KERNEL_ROOT, USER_ROOT, 0x0040_0000, 0x0040_0000, 8, |pointer| {
            events.borrow_mut().push(format!("callback:{:#x}", pointer as usize));
            second_error = Some(alias::with_alias(
                &mut second,
                KERNEL_ROOT,
                USER_ROOT,
                0x0040_0000,
                0x0040_0000,
                8,
                |_| (),
            ));
            pointer as usize
        })
        .unwrap();
        assert_eq!(result, USER_ALIAS_BASE as usize);
        assert_eq!(second_error.unwrap().unwrap_err(), Error::Busy);
        assert_eq!((second.alloc_calls, second.page_flushes.len(), second.global_flushes), (0, 0, 0));
        let events = first.events.borrow();
        assert_eq!(&events[events.len() - 3..], ["pflush:0x80000000", "callback:0x80000000", "pflush:0x80000000"]);
        drop(events);
        assert_eq!(first.alias_leaf_at_offset(0), 0);
        assert_eq!(first.alloc_calls, 2);

        alias::with_alias(&mut second, KERNEL_ROOT, USER_ROOT, 0x0040_0000, 0x0040_0000, 8, |_| ()).unwrap();
        assert_eq!(second.page_flushes, [USER_ALIAS_BASE, USER_ALIAS_BASE]);
    }

    #[test]
    fn steady_state_syscall_like_calls_allocate_no_frames() {
        let _serial = serial();
        let mut mock = Mock::new();
        mock.install_user_leaf(USER_ROOT, 0x0040_0000, leaf(0x0011_0000));
        mock.install_user_leaf(USER_ROOT, 0x0bff_e000, leaf(0x0012_0000));
        mock.install_user_leaf(USER_ROOT, 0x0bff_f000, leaf(0x0013_0000));
        for call in 0..256u64 {
            // Odd-byte pointers and both page-crossing and ordinary stack argument locations.
            let (va, len) = if call % 2 == 0 {
                (0x0040_0000 + (call % 16) * 0x100, 8 + (call % 64))
            } else {
                (0x0bff_eff8, 16)
            };
            let first = va & !(PAGE - 1);
            alias::with_alias(&mut mock, KERNEL_ROOT, USER_ROOT, first, va, len, |p| p as usize).unwrap();
        }
        assert_eq!(mock.alloc_calls, 2, "only the first alias l2/l1 allocation");
        assert_eq!(mock.free_calls, 0);
        assert_eq!(mock.global_flushes, 0);
        assert_eq!(mock.page_flushes.len(), 768, "one-page calls flush twice; two-page calls flush both pages twice");
        assert!(mock.page_flushes.iter().all(|&va| va == USER_ALIAS_BASE || va == USER_ALIAS_BASE + PAGE));
        assert_eq!(mock.alias_leaf_at_offset(0), 0);
    }

    #[test]
    fn supervisor_page_flush_preserves_user_translations_and_other_pages() {
        let _serial = serial();
        let mut mock = Mock::new();
        let va = 0x0040_0000;
        mock.install_user_leaf(USER_ROOT, va, leaf(0x0011_0000));
        // A stale supervisor translation of the alias page and unrelated user/supervisor entries.
        mock.atc = vec![
            (true, USER_ALIAS_BASE), (true, USER_ALIAS_BASE + PAGE),
            (false, USER_ALIAS_BASE), (false, USER_ALIAS_BASE + PAGE), (false, va),
            (true, 0x0001_0000), (false, 0x0040_0000),
        ];
        alias::map(&mut mock, KERNEL_ROOT, USER_ROOT, va, va + PAGE, USER_ALIAS_BASE).unwrap();
        assert!(!mock.atc.contains(&(true, USER_ALIAS_BASE)), "stale supervisor alias translation is gone");
        assert!(mock.atc.contains(&(false, USER_ALIAS_BASE)), "a user entry at the same VA survives hardware PFLUSH");
        assert!(mock.atc.contains(&(true, 0x0001_0000)), "other supervisor entries survive");
        assert!(mock.atc.contains(&(false, 0x0040_0000)));
        assert_eq!(mock.global_flushes, 0);

        // The callback would have installed a supervisor translation; clearing the leaf invalidates it
        // while still preserving user and unrelated entries.
        mock.atc.push((true, USER_ALIAS_BASE));
        alias::clear(&mut mock, KERNEL_ROOT, USER_ALIAS_BASE, PAGE);
        assert!(!mock.atc.contains(&(true, USER_ALIAS_BASE)));
        assert!(mock.atc.contains(&(false, USER_ALIAS_BASE)));
        assert!(mock.atc.contains(&(true, 0x0001_0000)));
        assert!(mock.atc.contains(&(false, USER_ALIAS_BASE + PAGE)), "the second alias page was not flushed for a one-page clear");
        assert_eq!(mock.page_flushes, [USER_ALIAS_BASE, USER_ALIAS_BASE]);
        assert_eq!(mock.global_flushes, 0);
    }

    #[test]
    fn rollback_global_flush_drops_every_mode_before_free() {
        let _serial = serial();
        let mut mock = Mock::new();
        mock.install_user_leaf(USER_ROOT, 0x0040_0000, leaf(0x0011_0000));
        alias::map(&mut mock, KERNEL_ROOT, USER_ROOT, 0x0040_0000, 0x0040_1000, USER_ALIAS_BASE).unwrap();
        mock.atc = vec![(true, USER_ALIAS_BASE), (false, USER_ALIAS_BASE), (false, 0x0040_0000)];
        alias::reset(&mut mock, KERNEL_ROOT);
        assert!(mock.atc.is_empty(), "global flush clears all modes before alias tables are freed");
        assert_eq!(mock.global_flushes, 1);
        assert_eq!(mock.page_flushes, [USER_ALIAS_BASE]);
    }

    #[test]
    fn zero_length_never_touches_alias_tables() {
        let _serial = serial();
        let mut mock = Mock::new();
        let result = alias::with_alias(&mut mock, KERNEL_ROOT, USER_ROOT, 0x0040_0000, 0x0040_1234, 0, |p| p as usize)
            .unwrap();
        assert_eq!(result, 0x0040_1234);
        assert_eq!((mock.alloc_calls, mock.free_calls, mock.page_flushes.len(), mock.global_flushes), (0, 0, 0, 0));
    }
}
