// SPDX-License-Identifier: GPL-2.0-only
use super::*;
use alloc::{vec, vec::Vec};
use read::{Fault, ReadIo, Register};
pub struct Ram {
    pub pages: Vec<[u8; 4096]>,
    pub calls: Vec<Register>,
    pub now: u64,
    pub fail: Option<usize>,
    pub change: Option<usize>,
}
impl Ram {
    pub fn new() -> Self {
        let mut r = Self {
            pages: vec![[0; 4096]; 20],
            calls: Vec::new(),
            now: 1,
            fail: None,
            change: None,
        };
        for p in inventory::POWER[..12].iter() {
            r.put(0, p.1 as u16, 255)
        }
        r.put(1, 352, 0x76a02);
        for p in 8..11 {
            r.put(p, 0, 1 << 31)
        }
        r.put(6, 12, 256);
        r
    }
    pub fn put(&mut self, p: usize, o: u16, v: u32) {
        self.pages[p][o as usize..o as usize + 4].copy_from_slice(&v.to_le_bytes())
    }
}
impl ReadIo for Ram {
    fn now(&mut self) -> u64 {
        let n = self.now;
        self.now += 1;
        n
    }
    fn load(&mut self, r: Register) -> Result<u64, Fault> {
        assert!(r.allowed());
        if self.fail == Some(self.calls.len()) {
            return Err(Fault::Io);
        }
        if self.change == Some(self.calls.len()) {
            self.put(0, 0x218, 0)
        }
        self.calls.push(r);
        let s =
            &self.pages[r.page as usize][r.offset as usize..r.offset as usize + r.width as usize];
        Ok(if r.width == 4 {
            u32::from_le_bytes(s.try_into().unwrap()) as u64
        } else {
            u64::from_le_bytes(s.try_into().unwrap())
        })
    }
}
#[test]
fn complete_plan_reads_only_whitelist_no_fifo_or_sensitive_words() {
    let mut ram = Ram::new();
    let c = read::capture(&mut ram, 1, true);
    assert_eq!(c.fault, None);
    assert_eq!(c.samples.len(), 1009);
    assert_eq!(ram.calls.len(), 32009);
    assert!(c.groups.iter().all(|g| g.status == 1));
    assert!(ram.calls.iter().all(|r| r.allowed()));
    assert!(
        !ram.calls
            .iter()
            .any(|r| (11..=13).contains(&r.page) && [0x700, 0x704].contains(&r.offset))
    );
    let bytes = snapshot::encode(&c).unwrap();
    assert_eq!(snapshot::inspect(&bytes), Some((1009, true, 0)));
}
#[test]
fn every_unpowered_audio_parent_skips_admac_mca_without_read() {
    for domain in [1, 2, 3, 5, 8] {
        let mut ram = Ram::new();
        ram.put(0, inventory::POWER[domain].1 as u16, 0);
        let c = read::capture(&mut ram, 1, true);
        assert_eq!(c.fault, None);
        assert_ne!(c.groups[2].status, 1);
        assert!(
            !ram.calls
                .iter()
                .any(|r| (2..=5).contains(&r.page) || (11..=19).contains(&r.page))
        );
    }
}
#[test]
fn sio_cpu_parent_off_skips_both_dart_pages() {
    for domain in [4, 6, 7] {
        let mut ram = Ram::new();
        ram.put(0, inventory::POWER[domain].1 as u16, 0);
        let c = read::capture(&mut ram, 1, true);
        assert_eq!(c.fault, None);
        assert_ne!(c.groups[3].status, 1);
        assert!(!ram.calls.iter().any(|r| [6, 7].contains(&r.page)));
    }
}
#[test]
fn gpio_off_never_reads_pin_or_transport() {
    let mut ram = Ram::new();
    ram.put(0, 0x120, 0);
    let c = read::capture(&mut ram, 1, true);
    assert_eq!(c.fault, None);
    assert_eq!(c.samples.len(), 12);
    assert!(ram.calls.iter().all(|r| r.page == 0));
}
#[test]
fn shutdown_high_or_locked_skips_all_transport() {
    for pin in [0x76a03, 0x76a02 | (1 << 21), 0x76a02 | (1 << 5), 0] {
        let mut ram = Ram::new();
        ram.put(1, 352, pin);
        let c = read::capture(&mut ram, 1, true);
        assert_eq!(c.fault, None);
        assert_eq!(c.samples.len(), 12);
        assert!(!ram.calls.iter().any(|r| r.page > 1));
    }
}
#[test]
fn disabled_nco_skips_only_corresponding_mca_and_switch() {
    for cl in 0..3 {
        let mut ram = Ram::new();
        ram.put(8 + cl, 0, 0);
        let c = read::capture(&mut ram, 1, true);
        assert_eq!(c.fault, None);
        assert_ne!(c.groups[7 + cl].status, 1);
        assert_ne!(c.groups[10 + cl].status, 1);
        assert!(!ram.calls.iter().any(|r| r.page == 11 + cl as u16
            || r.page == 14 + cl as u16 * 2
            || r.page == 15 + cl as u16 * 2));
    }
}
#[test]
fn invalid_sid_count_never_accesses_translation_page() {
    for count in [0, 1, 2, 257, 511] {
        let mut ram = Ram::new();
        ram.put(6, 12, count);
        let c = read::capture(&mut ram, 1, true);
        assert_eq!(c.fault, Some(Fault::SidCount));
        assert!(!ram.calls.iter().any(|r| r.page == 7));
    }
}
#[test]
fn io_failure_stops_after_exact_failed_boundary_without_retries() {
    for fail in [0, 11, 12, 40, 100, 1000] {
        let mut ram = Ram::new();
        ram.fail = Some(fail);
        let c = read::capture(&mut ram, 1, true);
        assert_eq!(c.fault, Some(Fault::Io));
        assert_eq!(ram.calls.len(), fail);
        assert!(snapshot::inspect(&snapshot::encode(&c).unwrap()).is_some());
    }
}
#[test]
fn power_change_after_precheck_keeps_prefix_and_stops() {
    let mut ram = Ram::new();
    let baseline = read::capture(&mut ram, 1, true);
    let first = ram.calls.iter().position(|r| r.page == 2).unwrap();
    let mut ram = Ram::new();
    ram.change = Some(first);
    let c = read::capture(&mut ram, 1, true);
    assert_eq!(c.fault, Some(Fault::Changed));
    assert!(c.samples.len() < baseline.samples.len());
    assert!(c.samples.iter().any(|s| s.register.page == 2));
}
#[test]
fn clock_reversal_or_deadline_makes_partial_capture_unavailable() {
    struct Bad {
        calls: usize,
        reverse: bool,
    }
    impl ReadIo for Bad {
        fn now(&mut self) -> u64 {
            self.calls += 1;
            if self.calls == 1 {
                100
            } else if self.reverse {
                99
            } else {
                100 + read::LIMIT_NS
            }
        }
        fn load(&mut self, _: Register) -> Result<u64, Fault> {
            panic!("no load after clock failure")
        }
    }
    for reverse in [false, true] {
        let c = read::capture(&mut Bad { calls: 0, reverse }, 1, true);
        assert_eq!(
            c.fault,
            Some(if reverse {
                Fault::Clock
            } else {
                Fault::Deadline
            })
        );
        assert!(c.samples.is_empty());
    }
}
#[test]
fn prohibited_offsets_and_bad_widths_are_rejected() {
    for r in [
        Register::word(11, 0x700),
        Register::word(12, 0x704),
        Register::word(3, 0x100),
        Register::word(2, 0x100),
        Register::word(20, 0),
        Register::word(7, 0x800),
        Register {
            page: 2,
            offset: 0x70,
            width: 4,
        },
        Register {
            page: 2,
            offset: 0x74,
            width: 8,
        },
        Register::word(0, 0x340),
    ] {
        assert!(!r.allowed(), "{r:?}");
    }
}
#[test]
fn corruption_truncation_excess_and_bad_offsets_fail_frame_inspection() {
    let mut ram = Ram::new();
    let frame = snapshot::encode(&read::capture(&mut ram, 1, true)).unwrap();
    for end in 0..frame.len() {
        assert!(snapshot::inspect(&frame[..end]).is_none())
    }
    let mut bad = frame.clone();
    bad[100] ^= 1;
    assert!(snapshot::inspect(&bad).is_none());
    let mut bad = frame.clone();
    let start = 64 + read::GROUPS * 8;
    bad[start..start + 2].copy_from_slice(&20u16.to_le_bytes());
    let n = bad.len();
    let crc = snapshot::crc32(&bad[..n - 4]);
    bad[n - 4..].copy_from_slice(&crc.to_le_bytes());
    assert!(snapshot::inspect(&bad).is_none());
}
#[test]
fn exact_file_readback_is_required_before_saved_ack() {
    struct S {
        bytes: Vec<u8>,
        mode: u8,
        calls: u8,
    }
    impl snapshot::Sink for S {
        fn write(&mut self, b: &[u8]) -> Result<(), snapshot::SaveError> {
            self.calls += 1;
            self.bytes = b.to_vec();
            if self.mode == 1 {
                Err(snapshot::SaveError::Write)
            } else {
                Ok(())
            }
        }
        fn readback(&mut self) -> Result<Vec<u8>, snapshot::SaveError> {
            self.calls += 1;
            if self.mode == 2 {
                return Err(snapshot::SaveError::Readback);
            }
            let mut b = self.bytes.clone();
            if self.mode == 3 {
                b[0] ^= 1
            }
            Ok(b)
        }
    }
    for mode in 0..4 {
        let mut s = S {
            bytes: vec![],
            mode,
            calls: 0,
        };
        let got = snapshot::save(&mut s, b"raw diagnostic partial");
        assert_eq!(got.is_ok(), mode == 0);
        assert_eq!(s.calls, if mode == 1 { 1 } else { 2 });
    }
}
#[test]
fn actual_retained_boot_dtb_admits_only_exact_fixed_pages() {
    let path = std::env::var("AUDIO_TRANSPORT_DTB").expect("qualifier must supply frozen DTB");
    let bytes = std::fs::read(path).unwrap();
    let tree = fdt::Fdt::new(&bytes).unwrap();
    assert_eq!(
        inventory::inspect(&tree, |_, _| false),
        Ok(inventory::WINDOWS)
    );
    for window in inventory::WINDOWS {
        assert!(inventory::inspect(&tree, |p, _| p == window.base).is_err());
    }
}
