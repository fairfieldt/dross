use qcom_mdt::{Image, Region};
use std::{collections::BTreeMap, fs, path::PathBuf};
fn main() {
    let mut args = std::env::args().skip(1);
    let firmware = PathBuf::from(args.next().expect("firmware directory"));
    let out = PathBuf::from(args.next().expect("task output directory"));
    let elf = fs::read(firmware.join("a630_zap.elf")).unwrap();
    let mdt = fs::read(firmware.join("a630_zap.mdt")).unwrap();
    let mut parts = BTreeMap::new();
    for n in 0u16..128 {
        if let Ok(b) = fs::read(firmware.join(format!("a630_zap.b{n:02}"))) {
            parts.insert(n, b);
        }
    }
    let a = Image::parse(&elf).unwrap();
    let b = Image::parse(&mdt).unwrap();
    assert!(!a.is_split());
    assert!(b.is_split());
    let full = a.plan(Region::GPU_ZAP, |_| None).unwrap();
    let split = b.plan(Region::GPU_ZAP, |n| parts.get(&n).map(Vec::as_slice)).unwrap();
    assert_eq!(full, split);
    full.validate_gpu_zap().unwrap();
    assert_eq!(full.metadata, mdt);
    assert_eq!(full.segments.len(), 1);
    assert_eq!(full.segments[0].destination, 0x8c415000);
    assert_eq!(full.segments[0].memory_size, 0x7b0);
    assert_eq!(full.segments[0].data, parts[&2]);
    assert_eq!(full.footprint, 4096);
    let staged = full.staged_bytes().unwrap();
    assert_eq!(staged.len(), 8192);
    assert!(staged[0x7b0..].iter().all(|b| *b == 0));
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("zap-metadata.bin"), &full.metadata).unwrap();
    fs::write(out.join("zap-staged.bin"), &staged).unwrap();
    println!(
        "OEM monolithic ELF and split MDT plans match: metadata={} bytes, code={} bytes, footprint={} bytes, exact GPU reserved range",
        full.metadata.len(),
        full.segments[0].data.len(),
        full.footprint
    );
}
