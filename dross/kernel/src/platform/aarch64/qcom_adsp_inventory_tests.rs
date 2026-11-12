//! Actual shared lock/capture path with CPU memory and instrumented lock MMIO.
//! No ADSP, RSC, physical mapping, live mailbox, or hardware lock is accessed.
extern crate std;
use super::*;
use spin::Mutex;
use std::{cell::Cell, collections::BTreeSet};
#[derive(Default)]
struct Hardware { token: u32, ignore_release: bool, reads: usize, writes: Vec<u32> }
static HARDWARE: Mutex<Hardware> = Mutex::new(Hardware { token: 0, ignore_release: false, reads: 0, writes: Vec::new() });
static READS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
pub(super) fn lock_read() -> u32 { let mut h = HARDWARE.lock(); h.reads += 1; h.token }
pub(super) fn lock_write(v: u32) {
    let mut h = HARDWARE.lock(); h.writes.push(v);
    // Hardware arbitration ignores a claim while another remote token holds
    // the register. An existing APPS1 token is never adopted by actual code.
    if v == 1 && h.token == 0 { h.token = 1; }
    if v == 0 && h.token == 1 && !h.ignore_release { h.token = 0; }
}
pub(super) fn record_read(at: usize) { READS.lock().push(at); }
fn reset(token: u32, ignore_release: bool) {
    LOCAL_LOCK.store(false, Ordering::Release);
    *HARDWARE.lock() = Hardware { token, ignore_release, ..Hardware::default() };
    READS.lock().clear();
}
struct Fixture {
    words: Vec<u32>,
    headers: Vec<usize>,
    low: usize,
    partition: usize,
}
impl Fixture {
    fn new(cached_rx: bool) -> Self {
        let mut f = Self { words: vec![0xa5a5a5a5; 0x200000 / 4], headers: Vec::new(), low: 32, partition: 0x40000 };
        f.bytes()[..208].fill(0);
        f.word(92, 12 << 16); f.word(192, 1);
        let footer = 0x1ff000; f.bytes()[footer..].fill(0); f.bytes()[footer..footer + 4].copy_from_slice(b"$TOC");
        f.word(footer + 4, 1); f.word(footer + 8, 2);
        // A real-looking modem partition must not be captured by the ADSP path.
        f.partition_entry(footer + 32, 0xb9000, 0x7c000, 1);
        f.partition_entry(footer + 80, f.partition, 0x70000, 2);
        let p = f.partition; f.bytes()[p..p + 32].fill(0); f.bytes()[p..p + 4].copy_from_slice(b"$PRT");
        f.half(p + 6, 2); f.word(p + 8, 0x70000);
        for (id, bytes) in [(429, 340), (443, 340), (478, 32), (479, 16384)] { f.uncached(id, bytes); }
        if cached_rx {
            let at = p + 0x70000 - 32; let bytes = 16384;
            f.header(at, 480, bytes, 0); f.word(p + 16, (at - bytes - p) as u32);
        } else { f.uncached(480, 16384); f.word(p + 16, 0x70000); }
        f.word(p + 12, f.low as u32); f
    }
    fn bytes(&mut self) -> &mut [u8] { unsafe { core::slice::from_raw_parts_mut(self.words.as_mut_ptr().cast(), 0x200000) } }
    fn word(&mut self, at: usize, value: u32) { self.bytes()[at..at + 4].copy_from_slice(&value.to_le_bytes()); }
    fn half(&mut self, at: usize, value: u16) { self.bytes()[at..at + 2].copy_from_slice(&value.to_le_bytes()); }
    fn partition_entry(&mut self, at: usize, offset: usize, bytes: usize, remote: u16) {
        self.word(at, offset as u32); self.word(at + 4, bytes as u32); self.half(at + 14, remote); self.word(at + 16, 32);
    }
    fn header(&mut self, at: usize, id: u16, bytes: usize, pad: usize) {
        self.bytes()[at..at + 16].fill(0); self.half(at, 0xa5a5); self.half(at + 2, id);
        self.word(at + 4, bytes as u32); self.half(at + 8, pad as u16); self.headers.push(at);
    }
    fn uncached(&mut self, id: u16, bytes: usize) {
        let padded = (bytes + 7) & !7; let at = self.partition + self.low;
        self.header(at, id, padded, padded - bytes); self.low += 16 + padded;
    }
    fn mapping(&mut self) -> crate::paging::smem_readonly::Mapping {
        unsafe { crate::paging::smem_readonly::Mapping::fixture(self.words.as_mut_ptr() as u64) }
    }
    fn allowed(&self) -> BTreeSet<usize> {
        (0..208).step_by(4).chain((0x1ff000..0x200000).step_by(4))
            .chain((self.partition..self.partition + 32).step_by(4))
            .chain(self.headers.iter().flat_map(|&at| (at..at + 16).step_by(4))).collect()
    }
}
#[test]
fn actual_singleton_headers_only_release_receipt_and_failures() {
    for cached in [false, true] {
        reset(0, false); let mut f = Fixture::new(cached); let allowed = f.allowed(); let map = f.mapping();
        let s = adsp_inventory(&map, || Ok(())).unwrap();
        assert_eq!((s.host0, s.host1, s.partition_offset, s.headers), (0,2,0x40000,5));
        assert!(s.items.iter().all(|i| i.present)); assert_eq!(s.items[4].cached, cached);
        assert_eq!(s.captured_bytes, 4368 + 16 * 5);
        assert!(READS.lock().iter().all(|at| allowed.contains(at)), "payload/modem scope was read");
        assert_eq!(HARDWARE.lock().writes, vec![1,0]); assert!(!LOCAL_LOCK.load(Ordering::Acquire));
    }
    // Existing singleton contention rejects a second operation without even
    // touching the hardware register or unrelated partition.
    reset(0, false); let mut f = Fixture::new(false); let map = f.mapping();
    let owner = Lock::take(Arc::new(Mapping { base: map.base() })).unwrap();
    let n = HARDWARE.lock().reads;
    assert!(matches!(adsp_inventory(&map, || Ok(())), Err(dross_abi::Error::Busy)));
    assert_eq!(HARDWARE.lock().reads, n); assert!(READS.lock().is_empty()); drop(owner);
    for token in [1, 2] {
        reset(token, false);
        assert!(matches!(adsp_inventory(&map, || Ok(())), Err(dross_abi::Error::Busy)));
        assert!(READS.lock().is_empty()); assert_eq!(HARDWARE.lock().token, token);
        if token == 1 { assert!(HARDWARE.lock().writes.is_empty()); }
    }
    // A release that does not take effect cannot publish a successful report
    // and leaves the actual existing singleton occupied until reset.
    reset(0, true);
    assert!(matches!(adsp_inventory(&map, || Ok(())), Err(dross_abi::Error::Busy)));
    assert!(LOCAL_LOCK.load(Ordering::Acquire)); assert_eq!(HARDWARE.lock().token, 1);
    let reads = HARDWARE.lock().reads;
    assert!(adsp_inventory(&map, || Ok(())).is_err()); assert_eq!(HARDWARE.lock().reads, reads);
    // Lost actual token is noticed by verify before the next metadata word;
    // never write0 to an unrelated remote owner or invent a release receipt.
    reset(0, false); let count = Cell::new(0);
    assert!(adsp_inventory(&map, || { count.set(count.get() + 1); if count.get() == 10 { HARDWARE.lock().token = 2; } Ok(()) }).is_err());
    assert_eq!(HARDWARE.lock().writes, vec![1]); assert!(LOCAL_LOCK.load(Ordering::Acquire));
    reset(0, false);
    assert!(adsp_inventory(&map, || Err(dross_abi::Error::TimedOut)).is_err());
    assert_eq!(HARDWARE.lock().reads, 0); assert!(READS.lock().is_empty());
    // Wrong host/global fallback, malformed frontiers and overflowing headers
    // refuse without following any out-of-bounds/payload extent.
    for variant in 0..8 {
        reset(0, false); let mut f = Fixture::new(false); let p = f.partition;
        match variant { 0 => f.half(0x1ff000 + 80 + 14, 3),
            1 => f.word(p + 12, 31), 2 => f.word(f.headers[0] + 4, u32::MAX),
            3 => f.half(f.headers[0], 0),
            4 => { f.half(0x1ff000 + 80 + 12, 0xfffe); f.half(0x1ff000 + 80 + 14, 0xfffe); },
            5 => f.half(0x1ff000 + 32 + 14, 2),
            6 => f.word(0x1ff000 + 32, (p + 128) as u32),
            _ => f.word(0x1ff000 + 32 + 4, u32::MAX) }
        let allowed = f.allowed(); let map = f.mapping();
        assert!(adsp_inventory(&map, || Ok(())).is_err());
        assert!(READS.lock().iter().all(|at| allowed.contains(at)));
        assert!(!LOCAL_LOCK.load(Ordering::Acquire));
        if variant >= 4 { assert!(READS.lock().iter().all(|&at| at < 208 || at >= 0x1ff000)); }
    }
    reset(0, false); let mut f = Fixture::new(false); let allowed = f.allowed(); let map = f.mapping();
    let count = Cell::new(0);
    assert!(adsp_inventory(&map, || { count.set(count.get() + 1); if count.get() == 50 { Err(dross_abi::Error::TimedOut) } else { Ok(()) } }).is_err());
    assert!(READS.lock().iter().all(|at| allowed.contains(at))); assert!(!LOCAL_LOCK.load(Ordering::Acquire));
    reset(0, false); let mut f = Fixture::new(false); let base = f.words.as_mut_ptr() as u64; let p = f.partition; let low = f.low;
    let map = f.mapping(); let count = Cell::new(0);
    assert!(adsp_inventory(&map, || {
        count.set(count.get() + 1);
        if count.get() == 1107 { unsafe { ((base + p as u64 + 12) as *mut u32).write_volatile((low + 8) as u32); } }
        Ok(())
    }).is_err());
    assert!(!LOCAL_LOCK.load(Ordering::Acquire));
    reset(0, false); let mut f = Fixture::new(false); let p = f.partition;
    f.headers.clear(); f.low = 32;
    for n in 0..513 { f.uncached(600 + n, 8); }
    f.word(p + 12, f.low as u32); let allowed = f.allowed(); let map = f.mapping();
    assert!(adsp_inventory(&map, || Ok(())).is_err());
    assert!(READS.lock().iter().all(|at| allowed.contains(at)));
    assert!(!READS.lock().contains(&f.headers[512])); assert!(!LOCAL_LOCK.load(Ordering::Acquire));
    reset(0, false);
}

#[test]
fn cached_diagnostics_preserve_exact_reads_and_locate_refusal() {
    use super::super::qcom_adsp_inventory_model::{Diagnostic, Phase};
    reset(0, false); let mut fixture = Fixture::new(false); let map = fixture.mapping();
    let original = adsp_inventory(&map, || Ok(())).unwrap();
    let expected = READS.lock().clone(); let lock_writes = HARDWARE.lock().writes.clone();
    reset(0, false); let mut diagnostic = Diagnostic::default();
    assert_eq!(adsp_inventory_diagnosed(&map, || Ok(()), &mut diagnostic).unwrap(), original);
    assert_eq!(*READS.lock(), expected); assert_eq!(HARDWARE.lock().writes, lock_writes);
    assert_eq!(diagnostic.phase, Phase::Complete); assert!(diagnostic.released);
    assert_eq!(diagnostic.words * 4, original.captured_bytes);

    // The strict existing unrelated-entry bound remains unchanged. Cached
    // diagnostics identify it without reading any selected partition header.
    reset(0, false); fixture.word(0x1ff000 + 32 + 4, u32::MAX);
    let mut diagnostic = Diagnostic::default();
    assert!(matches!(adsp_inventory_diagnosed(&map, || Ok(()), &mut diagnostic), Err(dross_abi::Error::OutOfRange)));
    assert_eq!(diagnostic.phase, Phase::Isolation);
    assert_eq!((diagnostic.toc_count, diagnostic.toc_index), (2, 0));
    assert_eq!((diagnostic.entry_offset, diagnostic.entry_size, diagnostic.entry_hosts), (0xb9000, u32::MAX as usize, (0,1)));
    assert_eq!((diagnostic.partition, diagnostic.size), (0x40000, 0x70000));
    assert_eq!((diagnostic.words, diagnostic.headers, diagnostic.captured), (1076,0,4304));
    assert!(diagnostic.released);
    assert_eq!(*READS.lock(), (0..208).step_by(4).chain((0x1ff000..0x200000).step_by(4)).collect::<Vec<_>>());

    reset(0, true); let mut fixture = Fixture::new(false); let map = fixture.mapping();
    let mut diagnostic = Diagnostic::default();
    assert!(matches!(adsp_inventory_diagnosed(&map, || Ok(()), &mut diagnostic), Err(dross_abi::Error::Busy)));
    assert_eq!(diagnostic.phase, Phase::LockRelease); assert!(!diagnostic.released);
    assert!(LOCAL_LOCK.load(Ordering::Acquire)); reset(0, false);
}

#[test]
fn observed_disjoint_footer_declaration_preserves_selected_partition_bounds() {
    use super::super::qcom_adsp_inventory_model::{Diagnostic, Phase};
    // Hardware inventory3 verified TOC15, index0 footer1ff000+1000,
    // hostsffff/ffff flags1, and host0/2 geometry1af000+30000 line32.
    // Item/header contents here remain synthetic; no live payload is retained.
    fn observed() -> Fixture {
        let mut f = Fixture::new(false); let previous = f.partition;
        let low = f.low; let used = f.bytes()[previous..previous + low].to_vec();
        f.partition = 0x1af000;
        let new = f.partition; f.bytes()[new..new + used.len()].copy_from_slice(&used);
        for at in &mut f.headers { *at = *at - previous + new; }
        f.word(new + 8, 0x30000); f.word(new + 16, 0x30000);
        f.bytes()[0x1ff000 + 32..].fill(0); f.word(0x1ff000 + 8, 15);
        f.partition_entry(0x1ff000 + 32, 0x1ff000, 0x1000, 0xffff);
        f.half(0x1ff000 + 32 + 12, 0xffff); f.word(0x1ff000 + 32 + 8, 1);
        f.partition_entry(0x1ff000 + 80, 0xb9000, 0x7c000, 1);
        f.partition_entry(0x1ff000 + 32 + 14 * 48, new, 0x30000, 2);
        f
    }
    // Actual inventory3 also observed an empty selected allocator: low20,
    // high30000, no headers or items. Old synthetic payload bytes must remain
    // unread when this actual frontier excludes them.
    reset(0, false); let mut empty = observed(); let p = empty.partition;
    empty.word(p + 12, 32); empty.headers.clear(); empty.low = 32;
    let allowed = empty.allowed(); let map = empty.mapping(); let mut diagnostic = Diagnostic::default();
    let snapshot = adsp_inventory_diagnosed(&map, || Ok(()), &mut diagnostic).unwrap();
    assert_eq!((snapshot.partition_offset, snapshot.partition_bytes, snapshot.low, snapshot.high), (0x1af000,0x30000,32,0x30000));
    assert_eq!((snapshot.headers,snapshot.captured_bytes), (0,4368));
    assert!(snapshot.items.iter().all(|item| !item.present));
    assert!(READS.lock().iter().all(|at| allowed.contains(at)));
    assert!(diagnostic.released);
    for hosts in [(0xffff,0xffff),(7,8)] {
        reset(0, false); let mut f = observed();
        f.half(0x1ff000 + 32 + 12, hosts.0); f.half(0x1ff000 + 32 + 14, hosts.1);
        let allowed = f.allowed(); let map = f.mapping(); let mut diagnostic = Diagnostic::default();
        let snapshot = adsp_inventory_diagnosed(&map, || Ok(()), &mut diagnostic).unwrap();
        assert_eq!((snapshot.partition_offset, snapshot.partition_bytes, snapshot.cacheline), (0x1af000,0x30000,32));
        assert_eq!(diagnostic.phase, Phase::Complete); assert!(diagnostic.released);
        assert!(READS.lock().iter().all(|at| allowed.contains(at)));
        assert_eq!(snapshot.captured_bytes, 4448);
    }
    for variant in 0..3 {
        reset(0, false); let mut f = observed();
        match variant {
            // Nonselected range extending beyond the actual SMEM reservation.
            0 => f.word(0x1ff000 + 32 + 4, 0x1001),
            // In-bounds nonselected declaration overlapping the selected pair.
            1 => f.word(0x1ff000 + 32, 0x1af100),
            // Selected pair itself crossing into the footer is still refused.
            _ => f.word(0x1ff000 + 32 + 14 * 48 + 4, 0x51000),
        }
        let map = f.mapping(); let mut diagnostic = Diagnostic::default();
        let error = adsp_inventory_diagnosed(&map, || Ok(()), &mut diagnostic).unwrap_err();
        assert_eq!(error, match variant {0=>dross_abi::Error::OutOfRange,1=>dross_abi::Error::AccessDenied,_=>dross_abi::Error::InvalidArgs});
        assert_eq!(*READS.lock(), (0..208).step_by(4).chain((0x1ff000..0x200000).step_by(4)).collect::<Vec<_>>());
        assert!(diagnostic.released); assert!(!LOCAL_LOCK.load(Ordering::Acquire));
    }
    reset(0, false);
}
