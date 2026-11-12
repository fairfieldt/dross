use super::*;
use crate::ans::guard;
use std::vec::Vec;
fn infos() -> [[u64; 6]; 4] {
    WINDOWS.map(|w| [8, 0x31, PAGE, 2, 0, w.base])
}
struct Host {
    clock: u64,
    reads: Vec<Register>,
    fail: Option<usize>,
    change: bool,
    backwards: bool,
    tick: bool,
    gone: bool,
    guard_fail: Option<u64>,
}
impl ReadHost for Host {
    fn now(&mut self) -> u64 {
        if self.backwards && !self.reads.is_empty() {
            0
        } else {
            self.clock
                + if self.tick {
                    self.reads.len() as u64
                } else {
                    0
                }
        }
    }
    fn read32(&mut self, r: Register) -> Result<u32, Error> {
        self.reads.push(r);
        if self.fail == Some(self.reads.len()) {
            return Err(Error::Read);
        }
        if self.gone {
            return Ok(u32::MAX);
        }
        Ok(if self.change && self.reads.len() > 65 {
            1
        } else {
            0
        })
    }
}
fn host() -> Host {
    Host {
        clock: 1,
        reads: Vec::new(),
        fail: None,
        change: false,
        backwards: false,
        tick: false,
        gone: false,
        guard_fail: None,
    }
}
#[test]
fn capabilities_all_qualified_before_reads() {
    assert!(ProbeAdmission::new(PROFILE, &infos()).is_ok());
    assert!(ProbeAdmission::new(0, &infos()).is_err());
    for i in 0..4 {
        for word in [0, 1, 2, 3, 5] {
            let mut bad = infos();
            bad[i][word] ^= 1;
            assert!(ProbeAdmission::new(PROFILE, &bad).is_err());
        }
    }
    assert!(readonly_memory(&[1, 9, PAGE, 0, 0, 0]));
    for rights in [1, 3, 11, 13, 15] {
        assert!(!readonly_memory(&[1, rights, PAGE, 0, 0, 0]));
    }
}
#[test]
fn bounded_readset_has_no_mailbox_doorbell_or_invalidation() {
    let mut h = host();
    let o = observe(
        &mut h,
        ProbeAdmission::new(PROFILE, &infos()).unwrap(),
        gate(),
        100,
    )
    .unwrap();
    assert_eq!(o.retention, Retention::InheritedUnknown);
    assert_eq!(h.reads.len(), 106);
    for r in h.reads {
        assert!(r.page < 4);
        let address = WINDOWS[r.page].base + r.offset as u64;
        assert!(!(0x277408000..0x27740c000).contains(&address));
        assert!(
            ![
                0x27bcc1004,
                0x27bcc100c,
                0x27bce490c,
                0x27bce4910,
                0x27bce8118,
                0x27bce8120,
                0x27bce9120
            ]
            .contains(&address)
        );
    }
    assert_eq!(T8112_NVMMU_STATUS, 0x28120);
}
#[test]
fn uncertainty_fails_without_retry() {
    for at in 1..=106 {
        let mut h = host();
        h.fail = Some(at);
        assert_eq!(
            observe(
                &mut h,
                ProbeAdmission::new(PROFILE, &infos()).unwrap(),
                gate(),
                100
            )
            .unwrap_err(),
            Error::Read
        );
        assert_eq!(h.reads.len(), at);
    }
    let mut h = host();
    h.change = true;
    assert_eq!(
        observe(
            &mut h,
            ProbeAdmission::new(PROFILE, &infos()).unwrap(),
            gate(),
            100
        )
        .unwrap_err(),
        Error::Changed
    );
    let mut h = host();
    h.backwards = true;
    assert_eq!(
        observe(
            &mut h,
            ProbeAdmission::new(PROFILE, &infos()).unwrap(),
            gate(),
            100
        )
        .unwrap_err(),
        Error::Clock
    );
    for budget in [0, 101, u64::MAX] {
        let mut h = host();
        assert!(
            observe(
                &mut h,
                ProbeAdmission::new(PROFILE, &infos()).unwrap(),
                gate(),
                budget
            )
            .is_err()
        );
        assert!(h.reads.is_empty());
    }
}
#[test]
fn sart_v3_decode_preserves_unknown_flags_and_invalid_sizes() {
    let e = SartEntry {
        flags: 0xff,
        page: 0x800000,
        pages: 2,
    };
    assert_eq!(e.base(), 0x800000000);
    assert_eq!(e.bytes(), Some(8192));
    assert_eq!(
        SartEntry {
            pages: 1 << 30,
            ..e
        }
        .bytes(),
        None
    );
}

#[test]
fn deadline_and_all_ones_stop_without_fallback() {
    let mut h = host();
    h.tick = true;
    assert_eq!(
        observe(
            &mut h,
            ProbeAdmission::new(PROFILE, &infos()).unwrap(),
            gate(),
            2
        )
        .unwrap_err(),
        Error::Deadline
    );
    assert_eq!(h.reads.len(), 2);
    let mut h = host();
    h.gone = true;
    assert_eq!(
        observe(
            &mut h,
            ProbeAdmission::new(PROFILE, &infos()).unwrap(),
            gate(),
            100
        )
        .unwrap_err(),
        Error::Gone
    );
    assert_eq!(h.reads.len(), 1);
    let mut h = host();
    h.clock = u64::MAX;
    assert_eq!(
        observe(
            &mut h,
            ProbeAdmission::new(PROFILE, &infos()).unwrap(),
            gate(),
            100
        )
        .unwrap_err(),
        Error::Deadline
    );
    assert!(h.reads.is_empty());
}

fn binding() -> guard::Binding {
    guard::Binding {
        boot: 1,
        custody: 2,
        fdt: [3; 4],
        adt: [4; 4],
    }
}
impl guard::Source for Host {
    fn snapshot(
        &mut self,
        b: guard::Binding,
        sequence: u64,
        deadline_ms: u64,
    ) -> Result<guard::Snapshot, guard::Error> {
        if self.guard_fail == Some(sequence) {
            return Err(guard::Error::Custody);
        }
        Ok(guard::Snapshot {
            binding: b,
            sequence,
            observed_ms: self.now(),
            expires_ms: deadline_ms,
            clock_scope: guard::CLOCK_SCOPE,
            owner_epoch: b.custody,
            power: [255; 5],
        })
    }
}

#[test]
fn guard_failure_stops_before_each_source_read() {
    for sequence in 1..=107 {
        let mut h = host();
        h.guard_fail = Some(sequence);
        assert_eq!(
            observe(
                &mut h,
                ProbeAdmission::new(PROFILE, &infos()).unwrap(),
                gate(),
                100
            )
            .unwrap_err(),
            Error::Guard(guard::Error::Custody)
        );
        assert_eq!(h.reads.len(), (sequence as usize - 1).min(106));
    }
}
#[test]
fn only_source_read_offsets_are_allowed() {
    let mut count = 0;
    for page in 0..5 {
        for offset in (0..4096u16).step_by(4) {
            let r = Register { page, offset };
            if allowed(r) {
                count += 1;
                assert!(CONTROL.contains(&r) || page == 3 && offset < 0xc0);
            }
        }
    }
    assert_eq!(count, 53);
    for offset in [0x100, 0x108, 0x110, 0x118, 0x120] {
        assert!(!allowed(Register { page: 2, offset }));
    }
}

fn gate() -> guard::Gate {
    guard::Gate::new(binding(), 1, 100).unwrap()
}
