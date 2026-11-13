//! Read-only actual-source inventory tests; physical NS/XPU access is not proved.
#[path = "../../../dross/kernel/src/platform/aarch64/smmu_inventory.rs"]
mod inventory;
use inventory::{Counts, Error, ReadRegisters, Row};
use std::collections::BTreeMap;
struct Io {
    words: BTreeMap<u64, u32>,
    reads: Vec<u64>,
}
impl Io {
    fn capture() -> Self {
        let mut io = Self { words: BTreeMap::new(), reads: vec![] };
        for (at, value) in [
            (0, 0x002b0406),
            (0x20, 0x4c017e4c),
            (0x24, 0x5000002d),
            (0x28, 0x5555),
            (0x800, 0x80000880),
            (0xc00, 0),
            (0x1000, 0x10003),
            (0x1800, 1),
            (0x40000, 1),
        ] {
            io.words.insert(at, value);
        }
        io
    }
    fn observe(&mut self) -> inventory::Snapshot {
        // NS visibility/power/master/sole-writer ownership are test fixtures.
        // Remaining disabled bank contents are modeled, not physical capture.
        unsafe { inventory::observe(self).unwrap() }
    }
}
impl ReadRegisters for Io {
    fn read32(&mut self, at: u64) -> Result<u32, Error> {
        self.reads.push(at);
        Ok(*self.words.get(&at).unwrap_or(&0))
    }
}
#[test]
fn exact_two_pass_scope_has_no_foreign_payload_fault_or_secure_alias_reads() {
    let mut io = Io::capture();
    let a = io.observe();
    let b = io.observe();
    assert_eq!(a, b);
    let mut pass = vec![0, 0x20, 0x24, 0x28];
    for i in 0..76 {
        pass.extend([0x800 + 4 * i, 0xc00 + 4 * i]);
    }
    for i in 0..45 {
        pass.extend([0x1000 + 4 * i, 0x1800 + 4 * i, 0x40000 + 4096 * i]);
    }
    assert_eq!(pass.len(), 291);
    let mut both = pass.clone();
    both.extend(pass);
    assert_eq!(io.reads, both);
}
#[test]
fn lossless_ranges_cover_every_raw_slot_and_bank_in_at_most123rows() {
    let mut io = Io::capture();
    // Fill every entry with a distinct valid/model value; invalid SMR S2CR raw
    // fields must still survive reporting, rather than silently disappear.
    for i in 1..76 {
        io.words.insert(0x800 + 4 * i, i as u32);
        io.words.insert(0xc00 + 4 * i, 0x20000 + i as u32);
    }
    for i in 1..45 {
        io.words.insert(0x1000 + 4 * i, 0x10000 + i as u32);
        io.words.insert(0x1800 + 4 * i, (i & 1) as u32);
        io.words.insert(0x40000 + 4096 * i, (i << 4) as u32);
    }
    let snapshot = io.observe();
    let read_count = io.reads.len();
    let mut rows = vec![];
    snapshot.report(|r| rows.push(r));
    assert_eq!(rows.len(), 123);
    let mut streams = [false; 76];
    let mut banks = [false; 45];
    for row in rows {
        match row {
            Row::Streams { first, last, smr, s2cr } => {
                for i in first..=last {
                    assert!(!streams[i]);
                    streams[i] = true;
                    assert_eq!(smr, *io.words.get(&(0x800 + 4 * i as u64)).unwrap());
                    assert_eq!(s2cr, *io.words.get(&(0xc00 + 4 * i as u64)).unwrap());
                }
            }
            Row::Banks { first, last, cbar, cba2r, sctlr } => {
                for i in first..=last {
                    assert!(!banks[i]);
                    banks[i] = true;
                    assert_eq!(cbar, *io.words.get(&(0x1000 + 4 * i as u64)).unwrap());
                    assert_eq!(cba2r, *io.words.get(&(0x1800 + 4 * i as u64)).unwrap());
                    assert_eq!(sctlr, *io.words.get(&(0x40000 + 4096 * i as u64)).unwrap());
                }
            }
            _ => {}
        }
    }
    assert!(streams.into_iter().all(|v| v));
    assert!(banks.into_iter().all(|v| v));
    assert_eq!(io.reads.len(), read_count); // reporting never performs MMIO
}
#[test]
fn repeated_disabled_words_compress_without_inventing_eligible_bank_proof() {
    let mut io = Io::capture();
    let snapshot = io.observe();
    let mut rows = vec![];
    snapshot.report(|r| rows.push(r));
    assert_eq!(rows.len(), 6);
    assert!(rows.contains(&Row::Streams { first: 1, last: 75, smr: 0, s2cr: 0 }));
    assert!(rows.contains(&Row::Banks { first: 1, last: 44, cbar: 0, cba2r: 0, sctlr: 0 }));
    // Zeroed/unconfigured TYPE0 is not a qualified oldVMID0/S1 bank for TLBI.
    assert_eq!(snapshot.counts(), Counts::default());
}
#[test]
fn counts_include_enabled_unreferenced_and_referenced_disabled_vmid0_banks() {
    let mut io = Io::capture();
    // Bank44 is enabled but has no referencing stream: prefetch risk counted.
    io.words.insert(0x10b0, 0x10000);
    io.words.insert(0x18b0, 1);
    io.words.insert(0x6c000, 1);
    // Bank2 is disabled but referenced by a valid foreign stream.
    io.words.insert(0x804, 0x80000c80);
    io.words.insert(0xc04, 2);
    io.words.insert(0x1008, 0x10000);
    io.words.insert(0x1808, 1);
    // Bank3 is disabled, unreferenced and already S1/VMID0: candidate count only.
    io.words.insert(0x100c, 0x1f300);
    io.words.insert(0x180c, 1);
    assert_eq!(
        io.observe().counts(),
        Counts { vmid0_enabled: 1, vmid0_referenced: 1, disabled_unreferenced_vmid0_s1: 1 }
    );
}
#[test]
fn unknown_geometry_or_vmid_mode_refuses_before_expanded_readscope() {
    for (at, value) in [(0x24, 0x5000002c), (0x28, 0xd555), (0, 0x802b0406), (0, 0x402b0406)] {
        let mut io = Io::capture();
        io.words.insert(at, value);
        assert!(matches!(unsafe { inventory::observe(&mut io) }, Err(Error::Unsupported)));
        assert_eq!(io.reads, vec![0, 0x20, 0x24, 0x28]);
    }
}
#[test]
fn stability_includes_invalid_stream_preparation_and_unreferenced_bank_state() {
    for (at, value) in [(0xc04, 7), (0x18b0, 1), (0x6c000, 1), (0, 0x270406)] {
        let mut io = Io::capture();
        let before = io.observe();
        io.words.insert(at, value);
        let after = io.observe();
        assert_ne!(before, after);
    }
}

#[test]
fn stable_report_is_not_duplicated_and_changed_rows_preserve_new_raw_values() {
    let mut io = Io::capture();
    let before = io.observe();
    let mut rows = vec![];
    before.report_changes(&before, |r| rows.push(r));
    assert!(rows.is_empty());
    io.words.insert(0xc04, 7);
    io.words.insert(0x18b0, 1);
    let after = io.observe();
    let read_count = io.reads.len();
    after.report_changes(&before, |r| rows.push(r));
    assert_eq!(
        rows,
        vec![
            Row::Streams { first: 1, last: 1, smr: 0, s2cr: 7 },
            Row::Banks { first: 44, last: 44, cbar: 0, cba2r: 1, sctlr: 0 },
            Row::Counts(Counts::default())
        ]
    );
    assert_eq!(io.reads.len(), read_count);
}

#[test]
fn camera_pages_preserve_every_cached_row_and_pause_only_between25row_pages() {
    for count in [0usize, 1, 24, 25, 26, 50, 123, 246] {
        let mut observed = vec![];
        let mut pauses = 0;
        {
            let mut camera = inventory::CameraPages::new(|r| observed.push(r), || pauses += 1);
            for i in 0..count {
                camera.row(Row::Control(i as u32));
            }
        }
        assert_eq!(observed, (0..count).map(|i| Row::Control(i as u32)).collect::<Vec<_>>());
        assert_eq!(pauses, count.saturating_sub(1) / 25);
    }
}
#[test]
fn snapshot_camera_paging_does_not_read_hardware_or_duplicate_stable_snapshot() {
    let mut io = Io::capture();
    for i in 1..76 {
        io.words.insert(0x800 + 4 * i, i as u32);
        io.words.insert(0xc00 + 4 * i, 0x20000 + i as u32);
    }
    for i in 1..45 {
        io.words.insert(0x1000 + 4 * i, 0x10000 + i as u32);
    }
    let first = io.observe();
    let second = io.observe();
    assert_eq!(first, second);
    let reads = io.reads.len();
    let mut rows = vec![];
    let mut pauses = 0;
    {
        let mut camera = inventory::CameraPages::new(|r| rows.push(r), || pauses += 1);
        first.report(|row| camera.row(row));
        if first != second {
            second.report_changes(&first, |row| camera.row(row));
        }
    }
    assert_eq!(rows.len(), 123);
    assert_eq!(pauses, 4);
    assert_eq!(io.reads.len(), reads);
}
