//! Host-only exact-OEM admission/negative tests and staging comparison output.
use qcom_audio::adsp::{Firmware, METADATA_BYTES, REGION, aop_on_packet};
use std::{fs, path::PathBuf};
fn main() {
    let mut args = std::env::args_os().skip(1);
    let source = PathBuf::from(args.next().expect("firmware directory"));
    let out = PathBuf::from(args.next().expect("task output directory"));
    assert!(args.next().is_none());
    fs::create_dir_all(&out).unwrap();
    let metadata = fs::read(source.join("adsp.mdt")).unwrap();
    let blobs: Vec<_> = (2..14).map(|n| fs::read(source.join(format!("adsp.b{n:02}"))).unwrap()).collect();
    let mut requested = Vec::new();
    let firmware = Firmware::parse(&metadata, |i| {
        requested.push(i);
        assert!((2..14).contains(&i), "non-LOAD metadata or zero-file BSS requested a blob");
        Some(blobs[usize::from(i - 2)].as_slice())
    })
    .unwrap();
    assert_eq!(requested, (2..14).collect::<Vec<_>>());
    let plan = firmware.plan();
    assert_eq!(plan.metadata, metadata);
    assert_eq!(plan.metadata.len(), METADATA_BYTES);
    assert_eq!(plan.segments.last().unwrap().index, 14);
    assert!(plan.segments.last().unwrap().data.is_empty());
    assert_eq!(
        plan.segments.last().unwrap().destination + plan.segments.last().unwrap().memory_size,
        REGION.base + REGION.size
    );
    // Hash PHDR starts at the adjacent WLAN boundary; it is metadata only.
    assert!(plan.segments.iter().all(|s| s.destination < 0x8df00000));
    let staged = plan.staged_bytes().unwrap();
    for s in &plan.segments {
        let at = (s.destination - REGION.base) as usize;
        assert_eq!(&staged[at..at + s.data.len()], s.data);
        assert!(staged[at + s.data.len()..at + s.memory_size as usize].iter().all(|&b| b == 0));
    }
    let resolve = |i: u16| blobs.get(usize::from(i.wrapping_sub(2))).map(Vec::as_slice);
    assert!(Firmware::parse(&metadata[..METADATA_BYTES - 1], resolve).is_err());
    let mut changed = metadata.clone();
    changed[18] = 183; // AArch64 executable is not this Hexagon payload.
    assert!(Firmware::parse(&changed, resolve).is_err());
    changed = metadata.clone();
    changed[52 + 32 + 12..52 + 32 + 16].copy_from_slice(&0x8c500000u32.to_le_bytes());
    assert!(Firmware::parse(&changed, resolve).is_err());
    changed = metadata.clone();
    changed[52 + 2 * 32 + 12..52 + 2 * 32 + 16].copy_from_slice(&0x8df00000u32.to_le_bytes());
    assert!(Firmware::parse(&changed, resolve).is_err());
    assert!(Firmware::parse(&metadata, |i| if i == 9 { None } else { resolve(i) }).is_err());
    assert!(Firmware::parse(&metadata, |i| resolve(i).map(|b| if i == 13 { &b[..b.len() - 1] } else { b })).is_err());
    // Same-size signed data corruption is not detectable by a structural
    // planner: actual secure authentication remains a separate prerequisite.
    let mut altered = blobs[0].clone();
    altered[0] ^= 1;
    assert!(Firmware::parse(&metadata, |i| if i == 2 { Some(altered.as_slice()) } else { resolve(i) }).is_ok());
    fs::write(out.join("rust-metadata.bin"), &plan.metadata).unwrap();
    fs::write(out.join("rust-staged.bin"), staged).unwrap();
    fs::write(out.join("rust-aop.bin"), aop_on_packet()).unwrap();
    println!(
        "{{\"pass\":true,\"metadata_bytes\":{},\"segments\":{},\"footprint\":{},\"negative_cases\":6,\"BSS_only_b14_requires_no_file\":true,\"authentication_claimed\":false,\"hardware_operations\":0}}",
        plan.metadata.len(),
        plan.segments.len(),
        plan.footprint
    );
}
