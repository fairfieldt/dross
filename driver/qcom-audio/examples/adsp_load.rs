//! Actual OEM LOAD bundle/staging CPU oracle. No hardware ownership is created.
use qcom_audio::{
    adsp::{Firmware, REGION},
    adsp_load::{self as stage, bundle},
};
use std::{path::PathBuf, sync::Arc};
struct Ram {
    bytes: Vec<u8>,
    checks: usize,
    writes: usize,
    reads: usize,
    pending: bool,
    mode: u8,
}
impl Ram {
    fn new(mode: u8) -> Self {
        Self { bytes: vec![0xa5; REGION.size as usize + 8192], checks: 0, writes: 0, reads: 0, pending: false, mode }
    }
    fn range(&self, pa: u64, bytes: usize) -> std::ops::Range<usize> {
        assert!(pa >= REGION.base && pa + bytes as u64 <= REGION.base + REGION.size);
        assert!((1..=4096).contains(&bytes));
        let at = (pa - REGION.base) as usize + 4096;
        at..at + bytes
    }
}
// Explicit CPU array/owner decisions only, not a native qualified mapping.
unsafe impl stage::Operations for Ram {
    fn verify_owner_and_original_deadline(&mut self) -> stage::Result<()> {
        self.checks += 1;
        if self.mode == 1 || (self.mode == 3 && self.checks == 2) { Err(stage::Error::Deadline) } else { Ok(()) }
    }
    fn write(&mut self, pa: u64, bytes: &[u8]) -> stage::Result<()> {
        let range = self.range(pa, bytes.len());
        assert!(!self.pending);
        self.writes += 1;
        self.pending = true;
        if self.mode == 2 {
            self.bytes[range.start..range.start + 3].copy_from_slice(&bytes[..3]);
            return Err(stage::Error::Write);
        }
        self.bytes[range].copy_from_slice(bytes);
        Ok(())
    }
    fn barrier(&mut self) -> stage::Result<()> {
        assert!(self.pending);
        self.pending = false;
        Ok(())
    }
    fn readback_matches(&mut self, pa: u64, bytes: &[u8]) -> stage::Result<bool> {
        assert!(!self.pending);
        self.reads += 1;
        Ok(self.mode != 4 && self.bytes[self.range(pa, bytes.len())] == *bytes)
    }
}
fn main() {
    let args: Vec<_> = std::env::args().collect();
    assert_eq!(args.len(), 3);
    let dir = PathBuf::from(&args[1]);
    let out = PathBuf::from(&args[2]);
    let parts: Vec<Vec<u8>> = (2..=13).map(|n| std::fs::read(dir.join(format!("adsp.b{n:02}"))).unwrap()).collect();
    let metadata = std::fs::read(dir.join("adsp.mdt")).unwrap();
    // The directory is one handset's image: its metadata names the variant, and the other variant refuses its parts.
    let variant = qcom_audio::adsp::validate_metadata(&metadata).unwrap();
    let other = if variant == bundle::Variant::Enchilada { bundle::Variant::Fajita } else { bundle::Variant::Enchilada };
    assert!(bundle::encode(other, |n| parts.get((n - 2) as usize).map(Vec::as_slice)).is_err());
    let bytes = bundle::encode(variant, |n| parts.get((n - 2) as usize).map(Vec::as_slice)).unwrap();
    assert_eq!(bytes.len(), bundle::LOGICAL_BYTES);
    std::fs::write(out.join("adsp-loads.bin"), &bytes).unwrap();
    let parsed = bundle::Bundle::parse(&bytes).unwrap();
    assert_eq!(parsed.variant(), variant);
    assert!(parsed.segment(0).is_none() && parsed.segment(1).is_none() && parsed.segment(14).is_none());
    assert!(bundle::encode(variant, |_| None).is_err());
    assert!(bundle::validate_part(variant, 14, &[]).is_err());
    let mut padded = bytes.clone();
    padded.resize(bundle::PADDED_BYTES, 0);
    bundle::Bundle::parse(&padded).unwrap();
    for at in [0, 8, 12, 16, 24, 32, 34, 40, 48, 1024, 4096, 4096 + 8408, bundle::PADDED_BYTES - 1] {
        let mut bad = padded.clone();
        bad[at] ^= 1;
        assert!(bundle::Bundle::parse(&bad).is_err(), "mutated byte {at}");
    }
    for length in [0, 4096, bundle::LOGICAL_BYTES - 1, bundle::PADDED_BYTES + 1] {
        let mut bad = bytes.clone();
        bad.resize(length, 0);
        assert!(bundle::Bundle::parse(&bad).is_err());
    }
    let image = Arc::new(Firmware::parse(&metadata, |n| parsed.segment(n)).unwrap());
    assert_eq!(image.variant(), variant);
    let mut ram = Ram::new(0);
    let mut stager = stage::Stager::new(image.clone());
    let mut steps = 0;
    loop {
        steps += 1;
        assert!(steps < 7000);
        if stager.step(&mut ram).unwrap() == stage::Progress::Complete {
            break;
        }
    }
    assert_eq!(stager.state(), stage::State::Complete);
    // Every LOAD's memory size, zero fill included: the same for both variants.
    assert_eq!(stager.written(), 27_159_252);
    assert!(stager.step(&mut ram).is_err());
    assert_eq!(ram.writes, ram.reads);
    assert!(ram.bytes[..4096].iter().all(|&b| b == 0xa5));
    assert!(ram.bytes[4096 + REGION.size as usize..].iter().all(|&b| b == 0xa5));
    let mut end = REGION.base;
    let mut gaps = 0;
    for segment in &image.plan().segments {
        let a = (end - REGION.base) as usize + 4096;
        let b = (segment.destination - REGION.base) as usize + 4096;
        assert!(ram.bytes[a..b].iter().all(|&v| v == 0xa5));
        gaps += b - a;
        end = segment.destination + segment.memory_size;
    }
    assert_eq!(gaps, 103_724);
    std::fs::write(out.join("rust-staged.bin"), &ram.bytes[4096..4096 + REGION.size as usize]).unwrap();
    for (mode, error) in [
        (1, stage::Error::Deadline),
        (2, stage::Error::Write),
        (3, stage::Error::Deadline),
        (4, stage::Error::Readback),
    ] {
        let mut r = Ram::new(mode);
        let mut s = stage::Stager::new(image.clone());
        assert_eq!(s.step(&mut r), Err(error));
        assert_eq!(s.state(), stage::State::Quarantined);
        let writes = r.writes;
        assert_eq!(s.step(&mut r), Err(stage::Error::State));
        assert_eq!(r.writes, writes);
        if mode == 1 {
            assert_eq!(r.writes, 0);
        }
        if mode == 3 {
            assert_eq!(r.reads, 0);
        }
    }
    println!(
        "{{\"pass\":true,\"LOADs\":13,\"files\":12,\"written\":{},\"steps\":{steps},\"preserved_gap_bytes\":{gaps},\"bundle_negatives\":19,\"failure_modes\":4,\"physical_calls\":0}}",
        stager.written()
    );
}
