//! Actual fixed-UFS handoff source against a bounded MMU500 model. Power,
//! finite recovery, sole NS writer and no-lockdown are explicit test-boundary
//! assumptions; these host tests do not qualify physical firmware behavior.
#[path = "../../../dross/kernel/src/platform/aarch64/smmu_handoff.rs"]
mod handoff;
#[path = "../../../dross/kernel/src/platform/aarch64/smmu_inventory.rs"]
mod inventory;
use handoff::{Error, Namespace, ReadRegisters, Registers, Snapshot};
use std::collections::BTreeMap;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Entry {
    vmid: u8,
    asid: u16,
    global: bool,
    locked: bool,
}
struct Io {
    words: BTreeMap<u64, u32>,
    reads: Vec<u64>,
    writes: Vec<(u64, u32)>,
    entries: Vec<Entry>,
    ticks: u64,
    step: u64,
    stalled: bool,
    fail: Option<u64>,
}
impl Io {
    fn capture() -> Self {
        let mut io = Self {
            words: BTreeMap::new(),
            reads: vec![],
            writes: vec![],
            entries: vec![],
            ticks: 0,
            step: 1000,
            stalled: false,
            fail: None,
        };
        // Exact UFS5 source-critical observed fields. Remaining M0 reset bits
        // are explicitly modeled zeros, not claimed physical camera values.
        for (at, value) in [(0, 0x2b0406), (0x20, 0x4c017e4c), (0x24, 0x5000002d), (0x28, 0x5555)] {
            io.words.insert(at, value);
        }
        for (i, (smr, s2cr)) in
            [(0x80000880, 0), (0x80000c80, 0), (0x800f00a0, 1), (0x800f00c0, 1), (0x800f00e0, 2), (0x800f0100, 2)]
                .into_iter()
                .enumerate()
        {
            io.words.insert(0x800 + i as u64 * 4, smr);
            io.words.insert(0xc00 + i as u64 * 4, s2cr);
        }
        for i in 8..76 {
            io.words.insert(0xc00 + i * 4, 0x200ff);
        }
        for i in 0..4 {
            io.words.insert(0x1000 + i * 4, if i == 0 { 0x10003 } else { 0x10000 });
            io.words.insert(0x1800 + i * 4, 1);
            io.words.insert(0x40000 + i * 4096, 0xe0);
        }
        io
    }
    fn snapshot(&mut self) -> Snapshot {
        unsafe { handoff::observe(self).unwrap() }
    }
    fn reserve(&mut self, ns: &mut Namespace) -> handoff::Reservation {
        let a = self.snapshot();
        let b = self.snapshot();
        ns.reserve(&a, &b).unwrap()
    }
}
fn owner() -> Namespace {
    unsafe { Namespace::new_owner() }
}
impl ReadRegisters for Io {
    fn read32(&mut self, at: u64) -> Result<u32, Error> {
        self.reads.push(at);
        if self.fail == Some(at) {
            return Err(Error::Transport);
        }
        if at == 0x437f4 && self.stalled {
            return Ok(1);
        }
        Ok(*self.words.get(&at).unwrap_or(&0))
    }
}
impl Registers for Io {
    fn write32(&mut self, at: u64, value: u32) -> Result<(), Error> {
        self.writes.push((at, value));
        if self.fail == Some(at) {
            return Err(Error::Transport);
        }
        self.words.insert(at, value);
        if at == 0x43618 {
            self.entries.retain(|e| e.locked || e.vmid != 0);
        }
        Ok(())
    }
    fn barrier(&mut self) -> Result<(), Error> {
        Ok(())
    }
    fn ticks(&mut self) -> u64 {
        self.ticks = self.ticks.wrapping_add(self.step);
        self.ticks
    }
}
#[test]
fn actual_ufs5_reserves_exact_existing_stream5_and_private_old_namespace_bank3() {
    let mut io = Io::capture();
    let before = io.words.clone();
    let mut ns = owner();
    let r = io.reserve(&mut ns);
    assert_eq!((r.bank(), r.stream()), (3, 5));
    let clean = unsafe { handoff::initial_invalidate(r, &mut io, 1_000_000).unwrap() };
    assert_eq!((clean.bank(), clean.stream(), clean.vmid(), clean.asid()), (3, 5, 0, 4));
    assert_eq!((clean.expected_smr(), clean.expected_s2cr()), (0x800f0100, 2));
    assert_eq!((clean.cbar(), clean.cba2r()), (0x1f300, 1));
    assert_eq!(io.writes, [(0x43618, 0), (0x437f0, 0)]);
    for (at, value) in before {
        assert_eq!(io.words.get(&at), Some(&value));
    }
    let now = io.snapshot();
    assert!(matches!(ns.reserve(&now, &now), Err(Error::Busy)));
}
#[test]
fn initial_maintenance_removes_global_and_other_asid_vmid0_without_touching_display_tag_model() {
    let mut io = Io::capture();
    let r = io.reserve(&mut owner());
    let foreign = Entry { vmid: 3, asid: 4, global: true, locked: false };
    io.entries = vec![
        Entry { vmid: 0, asid: 4, global: true, locked: false },
        Entry { vmid: 0, asid: 77, global: false, locked: false },
        foreign,
    ];
    unsafe {
        handoff::initial_invalidate(r, &mut io, 1_000_000).unwrap();
    }
    assert_eq!(io.entries, vec![foreign]);
    assert!(!io.writes.iter().any(|(at, _)| *at < 0x40000));
}
#[test]
fn exact_master_route_is_required_and_every_other_overlap_refuses_before_claim() {
    for (at, value) in [(0x814, 0), (0x814, 0x801f0100), (0xc14, 3), (0x818, 0x800f0100), (0x814, 0x800f0110)] {
        let mut io = Io::capture();
        io.words.insert(at, value);
        let a = io.snapshot();
        let b = io.snapshot();
        assert!(matches!(owner().reserve(&a, &b), Err(Error::Busy)));
        assert!(io.writes.is_empty());
    }
}
#[test]
fn referenced_disabled_banks_keep_bank_custody_but_do_not_allocate_tlb_namespace() {
    let mut io = Io::capture();
    let r = io.reserve(&mut owner());
    unsafe {
        handoff::initial_invalidate(r, &mut io, 1_000_000).unwrap();
    }
    for bank in [1, 2] {
        assert_eq!(io.words.get(&(0x40000 + bank * 4096)), Some(&0xe0));
        assert_eq!(io.words.get(&(0x1000 + bank * 4)), Some(&0x10000));
    }
    assert_eq!(io.words.get(&0xc10), Some(&2));
    assert_eq!(io.words.get(&0xc14), Some(&2));
}
#[test]
fn any_enabled_vmid0_including_unreferenced_bank_refuses() {
    for bank in [1, 2, 3, 44] {
        let mut io = Io::capture();
        io.words.insert(0x1000 + bank * 4, 0x10000);
        io.words.insert(0x1800 + bank * 4, 1);
        io.words.insert(0x40000 + bank * 4096, 0xe1);
        let a = io.snapshot();
        let b = io.snapshot();
        assert!(matches!(owner().reserve(&a, &b), Err(Error::Busy)));
    }
}
#[test]
fn candidate_old_namespace_must_be_s1_vmid0_and_cannot_be_reconfigured_before_clean() {
    for old in [0, 0x10003, 0x10400] {
        let mut io = Io::capture();
        io.words.insert(0x100c, old);
        let a = io.snapshot();
        let b = io.snapshot();
        assert!(matches!(owner().reserve(&a, &b), Err(Error::Busy)));
    }
    let mut io = Io::capture();
    let r = io.reserve(&mut owner());
    io.words.insert(0x100c, 0x1f300);
    assert!(matches!(unsafe { handoff::initial_invalidate(r, &mut io, 1_000_000) }, Err(Error::Busy)));
    assert!(io.writes.is_empty());
}
#[test]
fn rebind_proof_requires_private_bank_configured_and_every_foreign_word_unchanged() {
    let mut io = Io::capture();
    let r = io.reserve(&mut owner());
    let clean = unsafe { handoff::initial_invalidate(r, &mut io, 1_000_000).unwrap() };
    assert!(matches!(unsafe { clean.verify_before_rebind(&mut io) }, Err(Error::Busy)));
    io.words.insert(0x100c, clean.cbar());
    io.words.insert(0x180c, clean.cba2r());
    io.words.insert(0x43000, handoff::SCTLR);
    unsafe {
        clean.verify_before_rebind(&mut io).unwrap();
    }
    for (at, value) in [(0x1008, 0x10003), (0xc10, 3), (0xc14, 3), (0x814, 0), (0x6c000, 2)] {
        let old = io.words.insert(at, value);
        assert!(matches!(unsafe { clean.verify_before_rebind(&mut io) }, Err(Error::Busy)));
        if let Some(old) = old {
            io.words.insert(at, old);
        } else {
            io.words.remove(&at);
        }
    }
}
#[test]
fn fault_stall_or_expired_sync_never_issues_new_table_or_stream_control_writes() {
    let mut io = Io::capture();
    let r = io.reserve(&mut owner());
    io.words.insert(0x43058, 1 << 30);
    assert!(matches!(unsafe { handoff::initial_invalidate(r, &mut io, 1_000_000) }, Err(Error::Fault)));
    assert!(io.writes.is_empty());
    let mut io = Io::capture();
    let mut ns = owner();
    let r = io.reserve(&mut ns);
    io.stalled = true;
    assert!(matches!(unsafe { handoff::initial_invalidate(r, &mut io, 1_000_000) }, Err(Error::TimedOut)));
    assert_eq!(io.writes, [(0x43618, 0), (0x437f0, 0)]);
    let now = io.snapshot();
    assert!(matches!(ns.reserve(&now, &now), Err(Error::Busy)));
}
#[test]
fn locked_entries_remain_explicit_external_model_contract_not_proved_by_sync() {
    let mut io = Io::capture();
    let r = io.reserve(&mut owner());
    let locked = Entry { vmid: 0, asid: 4, global: true, locked: true };
    io.entries.push(locked);
    // Deliberately violate unsafe admission: architecture cannot clear locked
    // entries. Host sync success is not evidence that firmware has no locks.
    unsafe {
        handoff::initial_invalidate(r, &mut io, 1_000_000).unwrap();
    }
    assert_eq!(io.entries, vec![locked]);
}

#[test]
fn explicit_apps_sctlr_zero_hint_requires_every_control_bit_and_refuses_unexpected_hint() {
    assert_eq!(handoff::SCTLR, 0xe7);
    let mut io = Io::capture();
    let r = io.reserve(&mut owner());
    let clean = unsafe { handoff::initial_invalidate(r, &mut io, 1_000_000).unwrap() };
    io.words.insert(0x100c, clean.cbar());
    io.words.insert(0x180c, clean.cba2r());
    for invalid in [0xe6, 0xe5, 0xe3, 0xc7, 0xa7, 0x67, 0x10e7] {
        io.words.insert(0x43000, invalid);
        assert!(matches!(unsafe { clean.verify_before_rebind(&mut io) }, Err(Error::Busy)));
    }
    io.words.insert(0x43000, handoff::SCTLR);
    unsafe { clean.verify_before_rebind(&mut io).unwrap() };
}
